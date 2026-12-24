//! A bounded watch of a selected local directory, without reading file contents.

use std::collections::HashSet;
use std::ffi::OsString;
use std::fs::{self, Metadata};
use std::io;
use std::os::windows::ffi::OsStringExt;
use std::os::windows::fs::MetadataExt;
use std::path::{Component, Path, PathBuf};
use std::time::{Duration, Instant};

use super::changes::{Change, ChangeKind};
use super::folder::{FileAlert, Files};
use super::{ChangeBatch, DirectoryWatch, Limits};

const MAX_ENTRIES: usize = 20_000;
const MAX_ALERTS: usize = 256;
const SCAN_BUDGET: Duration = Duration::from_secs(2);
const RESCAN_INTERVAL: Duration = Duration::from_secs(2);
const REPARSE_POINT: u32 = 0x400;

#[derive(Debug, Default)]
pub struct Update {
    pub alerts: Vec<FileAlert>,
    /// A scan or event could not cover every file (permissions, budget, or capacity).
    pub incomplete: bool,
    /// Directory notifications were lost; changes between scans may have been missed.
    pub notifications_lost: bool,
    /// Limits were reached for returned alerts, without retaining unbounded history.
    pub alerts_dropped: usize,
}

/// The owner drives this on a worker, with a short timeout to support shutdown.
/// No privileged service is required. Only directories explicitly selected by
/// the user should be passed in; reparse points beneath them are not traversed.
pub struct FolderMonitor {
    root: PathBuf,
    directory: DirectoryWatch,
    files: Files,
    folders: HashSet<PathBuf>,
    start: Instant,
    last_scan: Option<Instant>,
    pending_rescan: bool,
    incomplete: bool,
}

fn reparse(metadata: &Metadata) -> bool {
    metadata.file_attributes() & REPARSE_POINT != 0
}

fn relative_path(change: &Change) -> Option<PathBuf> {
    // Never join an absolute path, parent component, or alternate data stream.
    // Keep original UTF-16 (including non-Unicode names) intact.
    if change
        .relative_name
        .iter()
        .any(|unit| *unit == u16::from(b':'))
    {
        return None;
    }
    let path = PathBuf::from(OsString::from_wide(&change.relative_name));
    if path.as_os_str().is_empty() || !path.components().all(|c| matches!(c, Component::Normal(_)))
    {
        return None;
    }
    Some(path)
}

fn metadata_beneath(root: &Path, relative: &Path) -> io::Result<Metadata> {
    let mut path = root.to_path_buf();
    let mut metadata = fs::symlink_metadata(root)?;
    if reparse(&metadata) {
        return Err(io::Error::other("watch root became a reparse point"));
    }
    for component in relative.components() {
        path.push(component.as_os_str());
        metadata = fs::symlink_metadata(&path)?;
        if reparse(&metadata) {
            return Err(io::Error::other("reparse point is outside watch scope"));
        }
    }
    Ok(metadata)
}

impl FolderMonitor {
    pub fn open(root: &Path, limits: Limits) -> io::Result<(Self, Update)> {
        let metadata = fs::symlink_metadata(root)?;
        if !metadata.is_dir() || reparse(&metadata) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "watch root must be a real directory",
            ));
        }
        let root = root.canonicalize()?;
        // Bound scans to a chosen directory, not an entire drive root.
        if root.parent().is_none() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "select a directory instead of a drive root",
            ));
        }
        let mut directory = DirectoryWatch::open(&root).map_err(io::Error::other)?;
        directory.arm().map_err(io::Error::other)?;
        let mut monitor = Self {
            root,
            directory,
            files: Files::new(limits, MAX_ENTRIES),
            folders: HashSet::new(),
            start: Instant::now(),
            last_scan: None,
            pending_rescan: false,
            incomplete: false,
        };
        let mut update = Update::default();
        monitor.scan(&mut update);
        Ok((monitor, update))
    }

    fn observe(&mut self, path: PathBuf, metadata: &Metadata, update: &mut Update) {
        let Some(observation) = self.files.observe(
            path.clone(),
            metadata.created().ok(),
            self.start.elapsed(),
            metadata.len(),
        ) else {
            self.incomplete = true;
            return;
        };
        if observation.size_alert || observation.growth_alert {
            if update.alerts.len() == MAX_ALERTS {
                update.alerts_dropped += 1;
            } else {
                update.alerts.push(FileAlert { path, observation });
            }
        }
    }

    fn scan(&mut self, update: &mut Update) {
        self.last_scan = Some(Instant::now());
        self.pending_rescan = false;
        self.incomplete = false;
        let deadline = Instant::now() + SCAN_BUDGET;
        let mut directories = vec![self.root.clone()];
        let mut known_dirs = HashSet::new();
        let mut found = Vec::new();
        let mut entries = 0;
        'scan: while let Some(dir) = directories.pop() {
            if Instant::now() >= deadline || entries >= MAX_ENTRIES {
                self.incomplete = true;
                break;
            }
            // Revalidate the directory before descending; never follow junctions.
            let Ok(relative) = dir.strip_prefix(&self.root) else {
                self.incomplete = true;
                continue;
            };
            let Ok(info) = metadata_beneath(&self.root, relative) else {
                self.incomplete = true;
                continue;
            };
            if !info.is_dir() {
                self.incomplete = true;
                continue;
            }
            let Ok(children) = fs::read_dir(&dir) else {
                self.incomplete = true;
                continue;
            };
            known_dirs.insert(dir);
            for child in children {
                if Instant::now() >= deadline || entries >= MAX_ENTRIES {
                    self.incomplete = true;
                    break 'scan;
                }
                entries += 1;
                let Ok(child) = child else {
                    self.incomplete = true;
                    continue;
                };
                let path = child.path();
                let Ok(metadata) = fs::symlink_metadata(&path) else {
                    self.incomplete = true;
                    continue;
                };
                if reparse(&metadata) {
                    continue;
                }
                if metadata.is_dir() {
                    directories.push(path);
                } else if metadata.is_file() {
                    found.push((path, metadata));
                }
            }
        }
        if !self.incomplete {
            let seen = found.iter().map(|(path, _)| path.clone()).collect();
            self.files.retain_paths(&seen);
            self.folders = known_dirs;
        } else {
            // Do not mistake unseen files from an incomplete scan for deletions.
            // Avoid an ever-growing set while still tracking the newest scan's directories.
            self.folders = known_dirs;
        }
        for (path, metadata) in found {
            self.observe(path, &metadata, update);
        }
        update.incomplete = self.incomplete;
    }

    pub fn poll(&mut self, timeout: Duration) -> io::Result<Update> {
        let mut update = Update::default();
        match self.directory.wait(timeout).map_err(io::Error::other)? {
            ChangeBatch::Timeout => {}
            ChangeBatch::RescanRequired => {
                self.pending_rescan = true;
                update.notifications_lost = true;
            }
            ChangeBatch::Changes(changes) => {
                for change in changes {
                    let Some(relative) = relative_path(&change) else {
                        self.incomplete = true;
                        continue;
                    };
                    let path = self.root.join(&relative);
                    match change.kind {
                        ChangeKind::Removed | ChangeKind::RenamedFrom => {
                            if self.folders.remove(&path) {
                                self.files.remove_tree(&path);
                                self.folders
                                    .retain(|candidate| !candidate.starts_with(&path));
                            } else {
                                self.files.remove(&path);
                            }
                            continue;
                        }
                        ChangeKind::Added | ChangeKind::RenamedTo => self.files.remove(&path),
                        ChangeKind::Modified => {}
                    }
                    match metadata_beneath(&self.root, &relative) {
                        Ok(metadata) if metadata.is_file() => {
                            self.observe(path, &metadata, &mut update)
                        }
                        Ok(metadata)
                            if metadata.is_dir() && change.kind != ChangeKind::Modified =>
                        {
                            self.pending_rescan = true
                        }
                        Ok(_) => {}
                        Err(error) if error.kind() == io::ErrorKind::NotFound => {
                            self.files.remove(&path)
                        }
                        Err(_) => self.incomplete = true,
                    }
                }
            }
        }
        // Bursts of directory creation should not trigger successive full scans.
        // Re-arm the notification request before reconciling so changes during
        // that scan are still delivered or explicitly reported as lost.
        if self.pending_rescan
            && self
                .last_scan
                .is_none_or(|last| last.elapsed() >= RESCAN_INTERVAL)
        {
            self.directory.arm().map_err(io::Error::other)?;
            self.scan(&mut update);
        }
        update.incomplete = self.incomplete || self.pending_rescan;
        Ok(update)
    }
}

#[cfg(test)]
mod tests;
