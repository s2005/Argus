//! File identities and limited state for a selected watch root.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use super::{Detector, Limits, Observation};

#[cfg(windows)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileAlert {
    pub path: PathBuf,
    pub observation: Observation,
}

struct Tracked {
    created: Option<SystemTime>,
    detector: Detector,
}

pub(super) struct Files {
    limits: Limits,
    capacity: usize,
    tracked: HashMap<PathBuf, Tracked>,
}

impl Files {
    pub(super) fn new(limits: Limits, capacity: usize) -> Self {
        Self {
            limits,
            capacity,
            tracked: HashMap::new(),
        }
    }

    /// None means capacity was exhausted. A caller must surface incomplete coverage.
    pub(super) fn observe(
        &mut self,
        path: PathBuf,
        created: Option<SystemTime>,
        at: Duration,
        size: u64,
    ) -> Option<Observation> {
        if self.tracked.len() >= self.capacity && !self.tracked.contains_key(&path) {
            return None;
        }
        let entry = self.tracked.entry(path).or_insert_with(|| Tracked {
            created,
            detector: Detector::new(self.limits),
        });
        if created != entry.created {
            entry.created = created;
            entry.detector.reset();
        }
        Some(entry.detector.observe(at, size))
    }

    pub(super) fn remove(&mut self, path: &Path) {
        self.tracked.remove(path);
    }

    pub(super) fn remove_tree(&mut self, path: &Path) {
        self.tracked
            .retain(|candidate, _| !candidate.starts_with(path));
    }

    pub(super) fn retain_paths(&mut self, seen: &std::collections::HashSet<PathBuf>) {
        self.tracked.retain(|path, _| seen.contains(path));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn files(capacity: usize) -> Files {
        Files::new(
            Limits {
                max_size_bytes: 1000,
                max_growth_bytes: 50,
            },
            capacity,
        )
    }
    fn at(s: u64) -> Duration {
        Duration::from_secs(s)
    }

    #[test]
    fn independent_paths_and_new_identity() {
        let mut f = files(3);
        let a = PathBuf::from("a.log");
        let b = PathBuf::from("b.log");
        let old = Some(SystemTime::UNIX_EPOCH);
        let new = Some(SystemTime::UNIX_EPOCH + at(10));
        f.observe(a.clone(), old, at(0), 0).unwrap();
        f.observe(b.clone(), old, at(0), 0).unwrap();
        assert!(f.observe(a.clone(), old, at(1), 60).unwrap().growth_alert);
        assert!(!f.observe(b, old, at(1), 10).unwrap().growth_alert);
        assert!(!f.observe(a, new, at(2), 500).unwrap().growth_alert);
    }

    #[test]
    fn capacity_is_visible_and_removing_a_file_frees_a_slot() {
        let mut f = files(1);
        let a = PathBuf::from("a.log");
        let b = PathBuf::from("b.log");
        assert!(f.observe(a.clone(), None, at(0), 0).is_some());
        assert!(f.observe(b.clone(), None, at(0), 0).is_none());
        f.remove(&a);
        assert!(f.observe(b, None, at(1), 0).is_some());
    }

    #[test]
    fn removing_a_subtree_does_not_remove_other_paths() {
        let mut f = files(2);
        f.observe(PathBuf::from("a/one.log"), None, at(0), 0)
            .unwrap();
        f.observe(PathBuf::from("b/two.log"), None, at(0), 0)
            .unwrap();
        f.remove_tree(Path::new("a"));
        assert!(
            f.observe(PathBuf::from("c/three.log"), None, at(1), 0)
                .is_some()
        );
        assert!(
            f.observe(PathBuf::from("b/two.log"), None, at(1), 60)
                .unwrap()
                .growth_alert
        );
    }

    #[test]
    fn complete_rescan_removes_missing_paths() {
        let mut f = files(1);
        f.observe(PathBuf::from("gone.log"), None, at(0), 0)
            .unwrap();
        f.retain_paths(&std::collections::HashSet::new());
        assert!(
            f.observe(PathBuf::from("new.log"), None, at(1), 0)
                .is_some()
        );
    }
}
