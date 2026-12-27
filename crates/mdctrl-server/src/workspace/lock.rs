//! Exclusive lock that allows one server per workspace.
//!
//! Only the lock of the operating system decides whether a workspace is in use. The lock file
//! stays on disk when it is free, and `server.json` is a hint about the holder and nothing more.

use std::fs::{File, OpenOptions, TryLockError};
use std::io;
use std::path::Path;

use super::fs::FsMetadata;

/// Name of the lock file inside the local state directory.
pub(super) const LOCK_FILE: &str = "lock";

/// Held lock. Dropping it releases the workspace.
#[derive(Debug)]
pub(crate) struct WorkspaceLock {
    file: File,
}

/// Why the lock was not taken.
#[derive(Debug, thiserror::Error)]
pub(crate) enum LockError {
    /// Another server, possibly in this process, holds the lock.
    #[error("the workspace is in use")]
    Held,
    /// The lock file cannot be opened or locked.
    #[error("the workspace lock is not available")]
    Unavailable(#[source] io::Error),
    /// The volume grants the same lock twice.
    #[error("the volume has no reliable file locks")]
    Unreliable,
}

impl WorkspaceLock {
    /// Takes the lock without waiting.
    pub(crate) fn acquire(local_dir: &Path) -> Result<Self, LockError> {
        let path = local_dir.join(LOCK_FILE);
        // A link would lock, and possibly create, a file outside the workspace.
        match std::fs::symlink_metadata(&path) {
            Ok(metadata) if !metadata.is_file() => {
                return Err(LockError::Unavailable(io::ErrorKind::InvalidInput.into()));
            }
            Err(error) if error.kind() != io::ErrorKind::NotFound => {
                return Err(LockError::Unavailable(error));
            }
            _ => {}
        }
        let open = || {
            OpenOptions::new()
                .read(true)
                .write(true)
                .create(true)
                .truncate(false)
                .open(&path)
                .map_err(LockError::Unavailable)
        };
        let file = open()?;
        // With a second name the lock may belong to another workspace as well.
        let opened: FsMetadata = file.metadata().map_err(LockError::Unavailable)?.into();
        if opened.links.is_some_and(|links| links != 1) {
            return Err(LockError::Unavailable(io::ErrorKind::InvalidInput.into()));
        }
        match file.try_lock() {
            Ok(()) => {}
            Err(TryLockError::WouldBlock) => return Err(LockError::Held),
            Err(TryLockError::Error(error)) => return Err(LockError::Unavailable(error)),
        }
        match open()?.try_lock() {
            Err(TryLockError::WouldBlock) => Ok(Self { file }),
            _ => Err(LockError::Unreliable),
        }
    }

    /// Facts about the open file, whatever its path leads to by now.
    pub(super) fn metadata(&self) -> io::Result<FsMetadata> {
        self.file.metadata().map(Into::into)
    }

    /// Keeps the workspace locked until the process ends.
    ///
    /// Used when a thread that may still write did not stop in time.
    pub(crate) fn leak_until_exit(self) {
        std::mem::forget(self);
    }
}

impl Drop for WorkspaceLock {
    fn drop(&mut self) {
        // Closing alone is not enough. A child process that is being started by another thread
        // shares the open file for a moment and would keep the workspace locked.
        let _ = self.file.unlock();
    }
}
