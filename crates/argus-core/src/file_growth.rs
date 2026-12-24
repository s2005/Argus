//! Bounded, metadata-only tracking of the size of one observed file.

use std::collections::VecDeque;
use std::time::Duration;

pub const GROWTH_WINDOW: Duration = Duration::from_secs(60);

#[cfg(any(windows, test))]
mod changes;
#[cfg(any(windows, test))]
mod folder;
#[cfg(windows)]
pub use folder::FileAlert;
#[cfg(windows)]
mod monitor;
#[cfg(windows)]
mod native;
#[cfg(windows)]
pub use changes::{Change, ChangeKind};
#[cfg(windows)]
pub use monitor::{FolderMonitor, Update};
#[cfg(windows)]
pub use native::{ChangeBatch, DirectoryWatch};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    /// A zero limit disables this check.
    pub max_size_bytes: u64,
    /// Net growth within the last minute. Zero disables this check.
    pub max_growth_bytes: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Observation {
    pub size_bytes: u64,
    pub growth_bytes: u64,
    /// True only when the size threshold is newly reached.
    pub size_alert: bool,
    /// True only when the rolling growth threshold is newly reached.
    pub growth_alert: bool,
}

#[derive(Clone, Copy)]
struct Sample {
    at: Duration,
    size: u64,
}

/// Tracks one file identity. The caller must reset on deletion or replacement,
/// and release this detector when the file is no longer watched.
pub struct Detector {
    limits: Limits,
    // Retain the first observation per one-second bucket, at most 61 samples.
    // Resampling within a bucket still evaluates thresholds against its baseline.
    samples: VecDeque<Sample>,
    last: Option<Sample>,
    size_active: bool,
    growth_active: bool,
}

impl Detector {
    pub fn new(limits: Limits) -> Self {
        Self {
            limits,
            samples: VecDeque::new(),
            last: None,
            size_active: false,
            growth_active: false,
        }
    }

    pub fn reset(&mut self) {
        self.samples.clear();
        self.last = None;
        self.size_active = false;
        self.growth_active = false;
    }

    /// Observes file length at a monotonic time. Does not read file contents.
    /// A gap longer than the window starts a new growth baseline; a shrinking
    /// file starts a new growth interval, as with log truncation or rotation.
    pub fn observe(&mut self, now: Duration, size_bytes: u64) -> Observation {
        if let Some(last) = self.last {
            if now < last.at {
                self.reset();
            } else if size_bytes < last.size {
                self.samples.clear();
                self.growth_active = false;
            }
        }

        while self
            .samples
            .front()
            .is_some_and(|sample| now - sample.at > GROWTH_WINDOW)
        {
            self.samples.pop_front();
        }
        if self
            .samples
            .back()
            .is_none_or(|sample| sample.at.as_secs() != now.as_secs())
        {
            self.samples.push_back(Sample {
                at: now,
                size: size_bytes,
            });
        }
        let growth_bytes = self
            .samples
            .front()
            .map_or(0, |sample| size_bytes.saturating_sub(sample.size));
        let size_active =
            self.limits.max_size_bytes != 0 && size_bytes >= self.limits.max_size_bytes;
        let growth_active =
            self.limits.max_growth_bytes != 0 && growth_bytes >= self.limits.max_growth_bytes;
        let result = Observation {
            size_bytes,
            growth_bytes,
            size_alert: size_active && !self.size_active,
            growth_alert: growth_active && !self.growth_active,
        };
        self.size_active = size_active;
        self.growth_active = growth_active;
        self.last = Some(Sample {
            at: now,
            size: size_bytes,
        });
        result
    }
}

#[cfg(test)]
mod tests;
