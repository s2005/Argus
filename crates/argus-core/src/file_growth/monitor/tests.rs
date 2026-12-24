use super::*;
use std::io::Write;
use std::sync::atomic::{AtomicU64, Ordering};

struct TempDir(PathBuf);
impl TempDir {
    fn new() -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let path = std::env::temp_dir().join(format!(
            "argus-folder-watch-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&path).unwrap();
        Self(path)
    }
}
impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn rejects_unsafe_change_names() {
    for name in [
        "C:\\outside.log",
        "..\\outside.log",
        "\\outside.log",
        "inside.log:stream",
    ] {
        let change = Change {
            kind: ChangeKind::Modified,
            relative_name: name.encode_utf16().collect(),
        };
        assert!(relative_path(&change).is_none());
    }
    let change = Change {
        kind: ChangeKind::Modified,
        relative_name: "sub\\error.log".encode_utf16().collect(),
    };
    assert!(relative_path(&change).is_some());
}

#[test]
fn detects_repeated_log_writes_from_real_directory_notifications() {
    let root = TempDir::new();
    let path = root.0.join("error.log");
    fs::write(&path, b"").unwrap();
    let (mut monitor, initial) = FolderMonitor::open(
        &root.0,
        Limits {
            max_size_bytes: 128,
            max_growth_bytes: 32,
        },
    )
    .unwrap();
    assert!(initial.alerts.is_empty());
    let mut file = fs::OpenOptions::new().append(true).open(&path).unwrap();
    for _ in 0..16 {
        file.write_all(b"RuntimeError: repeated\n").unwrap();
    }
    file.sync_all().unwrap();
    drop(file);
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut size = false;
    let mut growth = false;
    while Instant::now() < deadline && !(size && growth) {
        for alert in monitor.poll(Duration::from_millis(100)).unwrap().alerts {
            if alert.path.file_name() == path.file_name() {
                size |= alert.observation.size_alert;
                growth |= alert.observation.growth_alert;
            }
        }
    }
    assert!(size && growth);
}
