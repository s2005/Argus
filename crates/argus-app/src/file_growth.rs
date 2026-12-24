//! Opt-in configuration and bounded, local reports for the file growth monitor.

#[cfg(any(windows, test))]
use std::collections::VecDeque;
use std::path::PathBuf;

use argus_core::file_growth::Limits;
use serde::{Deserialize, Serialize};

pub const MAX_FOLDERS: usize = 8;
pub const MAX_ALERTS: usize = 128;
const MIB: u64 = 1024 * 1024;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Config {
    pub enabled: bool,
    pub folders: Vec<PathBuf>,
    pub max_size_mib: u64,
    pub max_growth_mib: u64,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            enabled: false,
            folders: Vec::new(),
            max_size_mib: 100,
            max_growth_mib: 500,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConfigError {
    TooManyFolders,
    RelativeFolder,
    DuplicateFolder,
    ThresholdTooLarge,
    ThresholdRequired,
}

impl Config {
    /// An enabled monitor without folders is waiting for configuration.
    pub fn should_watch(&self) -> bool {
        self.enabled && !self.folders.is_empty()
    }

    pub fn limits(&self) -> Result<Limits, ConfigError> {
        if self.folders.len() > MAX_FOLDERS {
            return Err(ConfigError::TooManyFolders);
        }
        for (i, path) in self.folders.iter().enumerate() {
            if !path.is_absolute() {
                return Err(ConfigError::RelativeFolder);
            }
            if self.folders[..i].contains(path) {
                return Err(ConfigError::DuplicateFolder);
            }
        }
        if self.enabled && self.max_size_mib == 0 && self.max_growth_mib == 0 {
            return Err(ConfigError::ThresholdRequired);
        }
        Ok(Limits {
            max_size_bytes: self
                .max_size_mib
                .checked_mul(MIB)
                .ok_or(ConfigError::ThresholdTooLarge)?,
            max_growth_bytes: self
                .max_growth_mib
                .checked_mul(MIB)
                .ok_or(ConfigError::ThresholdTooLarge)?,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Alert {
    pub sequence: u64,
    pub path: String,
    pub size_bytes: u64,
    pub growth_bytes: u64,
    pub size_alert: bool,
    pub growth_alert: bool,
    pub observed_at_ms: u64,
}

#[cfg(any(windows, test))]
#[derive(Debug, Default, Clone)]
struct History {
    sequence: u64,
    alerts: VecDeque<Alert>,
}

#[cfg(any(windows, test))]
impl History {
    fn add(&mut self, mut alert: Alert) {
        self.sequence = self.sequence.saturating_add(1);
        alert.sequence = self.sequence;
        if self.alerts.len() == MAX_ALERTS {
            self.alerts.pop_front();
        }
        self.alerts.push_back(alert);
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum RootStatus {
    Disabled,
    Starting,
    Watching,
    Incomplete,
    Unavailable,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RootReport {
    pub path: String,
    pub status: RootStatus,
    pub error_code: Option<i32>,
}

#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Report {
    pub enabled: bool,
    pub roots: Vec<RootReport>,
    pub alerts: Vec<Alert>,
    pub notifications_lost: u64,
    pub alerts_dropped: u64,
}

#[cfg(windows)]
mod worker;
#[cfg(windows)]
pub use worker::Service;

#[cfg(test)]
mod tests {
    use super::*;

    fn root() -> PathBuf {
        if cfg!(windows) {
            PathBuf::from(r"C:\watch-test")
        } else {
            PathBuf::from("/watch-test")
        }
    }

    #[test]
    fn default_is_off_with_real_thresholds() {
        let c = Config::default();
        assert!(!c.enabled);
        assert!(c.folders.is_empty());
        assert!(!c.should_watch());
        assert_eq!(
            c.limits().unwrap(),
            Limits {
                max_size_bytes: 100 * MIB,
                max_growth_bytes: 500 * MIB
            }
        );
    }

    #[test]
    fn enabled_config_can_wait_for_folder() {
        let mut c = Config {
            enabled: true,
            ..Default::default()
        };
        assert!(c.limits().is_ok());
        assert!(!c.should_watch());
        c.folders.push(root());
        assert!(c.limits().is_ok());
        assert!(c.should_watch());
        c.folders.clear();
        assert!(c.enabled);
        assert!(c.limits().is_ok());
        assert!(!c.should_watch());
        // The waiting state must also survive an application restart.
        let saved = serde_json::to_string(&c).unwrap();
        assert_eq!(serde_json::from_str::<Config>(&saved).unwrap(), c);
        c.folders.push(root());
        c.enabled = false;
        assert!(!c.should_watch());
    }

    #[test]
    fn enabled_config_requires_at_least_one_threshold() {
        let mut c = Config {
            enabled: true,
            ..Default::default()
        };
        c.folders.push(root());
        c.max_size_mib = 0;
        c.max_growth_mib = 0;
        assert_eq!(c.limits(), Err(ConfigError::ThresholdRequired));
    }

    #[test]
    fn invalid_paths_and_overflow_are_rejected() {
        let mut c = Config {
            enabled: true,
            folders: vec![PathBuf::from("relative")],
            ..Default::default()
        };
        assert_eq!(c.limits(), Err(ConfigError::RelativeFolder));
        c.folders = vec![root(), root()];
        assert_eq!(c.limits(), Err(ConfigError::DuplicateFolder));
        c.folders = (0..=MAX_FOLDERS)
            .map(|i| root().join(i.to_string()))
            .collect();
        assert_eq!(c.limits(), Err(ConfigError::TooManyFolders));
        c.folders = vec![root()];
        c.max_size_mib = u64::MAX;
        assert_eq!(c.limits(), Err(ConfigError::ThresholdTooLarge));
    }

    #[test]
    fn bounded_history_keeps_latest_alerts() {
        let mut h = History::default();
        for i in 0..MAX_ALERTS + 4 {
            h.add(Alert {
                sequence: 0,
                path: format!("log-{i}"),
                size_bytes: 200,
                growth_bytes: 100,
                size_alert: true,
                growth_alert: false,
                observed_at_ms: 0,
            });
        }
        assert_eq!(h.alerts.len(), MAX_ALERTS);
        assert_eq!(h.alerts.front().unwrap().sequence, 5);
        assert_eq!(h.alerts.back().unwrap().sequence, (MAX_ALERTS + 4) as u64);
    }
}
