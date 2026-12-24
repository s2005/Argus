//! Live monitoring off the sampler and UI threads.

use std::io;
use std::sync::{Arc, Condvar, Mutex};
use std::thread;
use std::time::{Duration, Instant, SystemTime};

use argus_core::file_growth::{FolderMonitor, Limits, Update};

use super::{Alert, Config, ConfigError, History, Report, RootReport, RootStatus};

const RETRY_AFTER: Duration = Duration::from_secs(10);
const WAIT: Duration = Duration::from_millis(100);
const NOTIFY_INTERVAL: Duration = Duration::from_secs(15);

type Notify = Box<dyn Fn(&Alert, usize) + Send + 'static>;

#[derive(Default)]
struct Control {
    stopped: bool,
    generation: u64,
    config: Config,
    report: Report,
    history: History,
}

#[derive(Default)]
struct Shared {
    control: Mutex<Control>,
    wake: Condvar,
}

/// The worker starts idle and only opens folders after an explicit valid config.
/// Dropping the owner requests shutdown without joining on the UI thread.
/// The worker owns all native watch handles and cancels them on exit or reconfigure.
pub struct Service {
    shared: Arc<Shared>,
}

impl Service {
    pub fn new(notify: impl Fn(&Alert, usize) + Send + 'static) -> io::Result<Self> {
        let shared = Arc::new(Shared::default());
        let worker = shared.clone();
        thread::Builder::new()
            .name("argus-file-growth".into())
            .spawn(move || run(worker, Box::new(notify)))?;
        Ok(Self { shared })
    }

    pub fn configure(&self, config: Config) -> Result<(), ConfigError> {
        config.limits()?;
        let mut state = self.shared.control.lock().unwrap();
        if state.config == config {
            return Ok(());
        }
        state.generation = state.generation.wrapping_add(1);
        state.report = Report {
            enabled: config.enabled,
            roots: config
                .folders
                .iter()
                .map(|path| RootReport {
                    path: path.to_string_lossy().into_owned(),
                    status: if config.enabled {
                        RootStatus::Starting
                    } else {
                        RootStatus::Disabled
                    },
                    error_code: None,
                })
                .collect(),
            ..Report::default()
        };
        state.history.alerts.clear();
        state.config = config;
        drop(state);
        self.shared.wake.notify_all();
        Ok(())
    }

    pub fn report(&self) -> Report {
        let state = self.shared.control.lock().unwrap();
        let mut report = state.report.clone();
        report.alerts = state.history.alerts.iter().cloned().collect();
        report
    }

    pub fn clear_alerts(&self) {
        self.shared.control.lock().unwrap().history.alerts.clear();
    }
}

impl Drop for Service {
    fn drop(&mut self) {
        self.shared.control.lock().unwrap().stopped = true;
        self.shared.wake.notify_all();
    }
}

struct Watched {
    monitor: Option<FolderMonitor>,
    retry_at: Instant,
}

fn current(shared: &Shared, generation: u64) -> bool {
    let state = shared.control.lock().unwrap();
    !state.stopped && state.generation == generation
}

fn report_error(shared: &Shared, generation: u64, index: usize, error: &io::Error) {
    let mut state = shared.control.lock().unwrap();
    if state.stopped || state.generation != generation {
        return;
    }
    let root = &mut state.report.roots[index];
    root.status = RootStatus::Unavailable;
    root.error_code = error.raw_os_error();
}

fn record(
    shared: &Shared,
    generation: u64,
    index: usize,
    update: Update,
) -> Option<(Alert, usize)> {
    let mut state = shared.control.lock().unwrap();
    if state.stopped || state.generation != generation {
        return None;
    }
    let root = &mut state.report.roots[index];
    root.status = if update.incomplete {
        RootStatus::Incomplete
    } else {
        RootStatus::Watching
    };
    root.error_code = None;
    state.report.notifications_lost = state
        .report
        .notifications_lost
        .saturating_add(u64::from(update.notifications_lost));
    state.report.alerts_dropped = state
        .report
        .alerts_dropped
        .saturating_add(update.alerts_dropped as u64);
    let count = update.alerts.len();
    let now = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis()
        .min(u128::from(u64::MAX)) as u64;
    for alert in update.alerts {
        state.history.add(Alert {
            sequence: 0,
            path: alert.path.to_string_lossy().into_owned(),
            size_bytes: alert.observation.size_bytes,
            growth_bytes: alert.observation.growth_bytes,
            size_alert: alert.observation.size_alert,
            growth_alert: alert.observation.growth_alert,
            observed_at_ms: now,
        });
    }
    if count > 0 {
        state
            .history
            .alerts
            .back()
            .cloned()
            .map(|alert| (alert, count))
    } else {
        None
    }
}

fn poll_root(
    watched: &mut Watched,
    path: &std::path::Path,
    limits: Limits,
) -> io::Result<Option<Update>> {
    if let Some(monitor) = &mut watched.monitor {
        return match monitor.poll(WAIT) {
            Ok(update) => Ok(Some(update)),
            Err(error) => {
                watched.monitor = None;
                watched.retry_at = Instant::now() + RETRY_AFTER;
                Err(error)
            }
        };
    }
    if Instant::now() < watched.retry_at {
        return Ok(None);
    }
    match FolderMonitor::open(path, limits) {
        Ok((monitor, update)) => {
            watched.monitor = Some(monitor);
            Ok(Some(update))
        }
        Err(error) => {
            watched.retry_at = Instant::now() + RETRY_AFTER;
            Err(error)
        }
    }
}

fn run(shared: Arc<Shared>, notify: Notify) {
    let mut active_generation = u64::MAX;
    let mut watched = Vec::new();
    let mut last_notification: Option<Instant> = None;
    loop {
        let state = shared.control.lock().unwrap();
        if state.stopped {
            return;
        }
        let generation = state.generation;
        let config = state.config.clone();
        drop(state);
        if generation != active_generation {
            watched.clear(); // cancel all outstanding notifications before new config
            if config.should_watch() {
                watched.extend((0..config.folders.len()).map(|_| Watched {
                    monitor: None,
                    retry_at: Instant::now(),
                }));
            }
            active_generation = generation;
            last_notification = None;
        }
        if !config.should_watch() {
            let state = shared.control.lock().unwrap();
            if !state.stopped && state.generation == generation {
                drop(shared.wake.wait(state).unwrap());
            }
            continue;
        }
        let Ok(limits) = config.limits() else {
            return;
        }; // configure validated before publishing
        for (index, root) in watched.iter_mut().enumerate() {
            if !current(&shared, generation) {
                break;
            }
            match poll_root(root, &config.folders[index], limits) {
                Ok(Some(update)) => {
                    if let Some((alert, count)) = record(&shared, generation, index, update) {
                        if last_notification.is_none_or(|last| last.elapsed() >= NOTIFY_INTERVAL)
                            && current(&shared, generation)
                        {
                            notify(&alert, count);
                            last_notification = Some(Instant::now());
                        }
                    }
                }
                Ok(None) => {}
                Err(error) => report_error(&shared, generation, index, &error),
            }
        }
        // If every root is unavailable there is no native wait. Always yield.
        let state = shared.control.lock().unwrap();
        if !state.stopped && state.generation == generation {
            drop(shared.wake.wait_timeout(state, WAIT).unwrap());
        }
    }
}
