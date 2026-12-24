//! Asynchronous Windows directory notifications, owned by a background worker.

use std::os::windows::ffi::OsStrExt;
use std::path::Path;
use std::slice;
use std::time::Duration;

use windows::Win32::Foundation::{
    ERROR_IO_INCOMPLETE, ERROR_IO_PENDING, ERROR_NOTIFY_ENUM_DIR, WAIT_OBJECT_0, WAIT_TIMEOUT,
};
use windows::Win32::Storage::FileSystem::{
    CreateFileW, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OVERLAPPED, FILE_LIST_DIRECTORY,
    FILE_NOTIFY_CHANGE_DIR_NAME, FILE_NOTIFY_CHANGE_FILE_NAME, FILE_NOTIFY_CHANGE_LAST_WRITE,
    FILE_NOTIFY_CHANGE_SIZE, FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING,
    ReadDirectoryChangesW,
};
use windows::Win32::System::IO::{CancelIoEx, GetOverlappedResult, OVERLAPPED};
use windows::Win32::System::Threading::{CreateEventW, ResetEvent, WaitForSingleObject};
use windows::core::{Error, PCWSTR, Result};

use super::changes::{Change, decode_changes};
use crate::util::OwnedHandle;

const BUFFER_BYTES: usize = 64 * 1024;

#[derive(Debug)]
pub enum ChangeBatch {
    Changes(Vec<Change>),
    Timeout,
    /// A lost or malformed buffer. The caller must reconcile actual metadata.
    RescanRequired,
}

/// One directory including its subtree, receiving only metadata/name changes.
/// Construct and use on the same worker; a wait timeout leaves I/O pending.
/// The owned buffer and OVERLAPPED remain stable until completion or cancellation.
pub struct DirectoryWatch {
    directory: OwnedHandle,
    event: OwnedHandle,
    buffer: Box<[u32]>,
    request: Box<OVERLAPPED>,
    pending: bool,
}

impl DirectoryWatch {
    pub fn open(path: &Path) -> Result<Self> {
        let name: Vec<_> = path.as_os_str().encode_wide().chain([0]).collect();
        let directory = OwnedHandle(unsafe {
            CreateFileW(
                PCWSTR(name.as_ptr()),
                FILE_LIST_DIRECTORY.0,
                FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
                None,
                OPEN_EXISTING,
                FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OVERLAPPED,
                None,
            )?
        });
        let event = OwnedHandle(unsafe { CreateEventW(None, true, false, None)? });
        Ok(Self {
            directory,
            event,
            buffer: vec![0; BUFFER_BYTES / 4].into_boxed_slice(),
            request: Box::default(),
            pending: false,
        })
    }

    /// Queue the first request before an initial directory scan to avoid a gap.
    /// Repeated calls while the same request is pending are harmless.
    pub fn arm(&mut self) -> Result<()> {
        if self.pending {
            return Ok(());
        }
        unsafe { ResetEvent(self.event.0)? };
        *self.request = OVERLAPPED {
            hEvent: self.event.0,
            ..Default::default()
        };
        let result = unsafe {
            ReadDirectoryChangesW(
                self.directory.0,
                self.buffer.as_mut_ptr().cast(),
                BUFFER_BYTES as u32,
                true,
                FILE_NOTIFY_CHANGE_FILE_NAME
                    | FILE_NOTIFY_CHANGE_DIR_NAME
                    | FILE_NOTIFY_CHANGE_SIZE
                    | FILE_NOTIFY_CHANGE_LAST_WRITE,
                None,
                Some(self.request.as_mut()),
                None,
            )
        };
        if let Err(error) = result {
            if error.code() != ERROR_IO_PENDING.to_hresult() {
                return Err(error);
            }
        }
        self.pending = true;
        Ok(())
    }

    pub fn wait(&mut self, timeout: Duration) -> Result<ChangeBatch> {
        self.arm()?;
        let milliseconds = timeout.as_millis().min(u128::from(u32::MAX - 1)) as u32;
        match unsafe { WaitForSingleObject(self.event.0, milliseconds) } {
            WAIT_TIMEOUT => return Ok(ChangeBatch::Timeout),
            WAIT_OBJECT_0 => {}
            _ => return Err(Error::from_thread()),
        }
        let mut count = 0;
        let result = unsafe {
            GetOverlappedResult(self.directory.0, self.request.as_ref(), &mut count, false)
        };
        if let Err(error) = result {
            if error.code() == ERROR_IO_INCOMPLETE.to_hresult() {
                return Ok(ChangeBatch::Timeout);
            }
            self.pending = false;
            if error.code() == ERROR_NOTIFY_ENUM_DIR.to_hresult() {
                return Ok(ChangeBatch::RescanRequired);
            }
            return Err(error);
        }
        self.pending = false;
        let count = count as usize;
        if count == 0 || count > BUFFER_BYTES {
            return Ok(ChangeBatch::RescanRequired);
        }
        // Completion has been observed, so the kernel no longer writes this buffer.
        let bytes = unsafe { slice::from_raw_parts(self.buffer.as_ptr().cast::<u8>(), count) };
        Ok(match decode_changes(bytes) {
            Ok(changes) => ChangeBatch::Changes(changes),
            Err(_) => ChangeBatch::RescanRequired,
        })
    }
}

impl Drop for DirectoryWatch {
    fn drop(&mut self) {
        if self.pending {
            // CancelIoEx only initiates cancellation. Wait for completion before
            // dropping the OVERLAPPED or buffer, even if cancellation has raced
            // with a normal completion.
            let mut ignored = 0;
            unsafe {
                let _ = CancelIoEx(self.directory.0, Some(self.request.as_ref()));
                let _ = GetOverlappedResult(
                    self.directory.0,
                    self.request.as_ref(),
                    &mut ignored,
                    true,
                );
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::{fs, time::Instant};

    struct TempDir(PathBuf);
    impl TempDir {
        fn new() -> Self {
            static NEXT: AtomicU64 = AtomicU64::new(0);
            let path = std::env::temp_dir().join(format!(
                "argus-native-watch-{}-{}",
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
    fn receives_creation_and_modification_for_real_file() {
        let root = TempDir::new();
        let mut watch = DirectoryWatch::open(&root.0).unwrap();
        watch.arm().unwrap();
        let filename = "python-ć.log";
        let mut created = false;
        let mut modified = false;
        let deadline = Instant::now() + Duration::from_secs(5);
        fs::write(root.0.join(filename), b"RuntimeError\n").unwrap();
        while Instant::now() < deadline && !created {
            if let ChangeBatch::Changes(changes) = watch.wait(Duration::from_millis(100)).unwrap() {
                created |= changes.iter().any(|change| {
                    change.kind == super::super::changes::ChangeKind::Added
                        && String::from_utf16_lossy(&change.relative_name) == filename
                });
            }
        }
        assert!(created);
        watch.arm().unwrap();
        fs::write(root.0.join(filename), b"RuntimeError\nRuntimeError\n").unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline && !modified {
            if let ChangeBatch::Changes(changes) = watch.wait(Duration::from_millis(100)).unwrap() {
                modified |= changes.iter().any(|change| {
                    change.kind == super::super::changes::ChangeKind::Modified
                        && String::from_utf16_lossy(&change.relative_name) == filename
                });
            }
        }
        assert!(modified);
    }

    #[test]
    fn pending_read_can_be_cancelled_by_drop() {
        let root = TempDir::new();
        let mut watch = DirectoryWatch::open(&root.0).unwrap();
        assert!(matches!(
            watch.wait(Duration::from_millis(1)).unwrap(),
            ChangeBatch::Timeout
        ));
        drop(watch);
        fs::remove_dir(&root.0).unwrap();
    }
}
