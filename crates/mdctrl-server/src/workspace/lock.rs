//! Exclusive lock that allows one server per workspace.
//!
//! Only the lock of the operating system decides whether a workspace is in use. The lock file
//! stays on disk when it is free, and `server.json` is a hint about the holder and nothing more.

use std::fs::{File, OpenOptions, TryLockError};
use std::io;
use std::path::Path;

/// Name of the lock file inside the local state directory.
const LOCK_FILE: &str = "lock";

/// Held lock. Dropping it releases the workspace.
#[derive(Debug)]
pub(crate) struct WorkspaceLock {
    #[cfg_attr(
        not(test),
        expect(dead_code, reason = "read when a thread does not stop, SV-03")
    )]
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

    #[cfg_attr(
        not(test),
        expect(
            dead_code,
            reason = "called by the startup and shutdown sequence, SV-03"
        )
    )]
    /// Keeps the workspace locked until the process ends.
    ///
    /// Used when a thread that may still write did not stop in time.
    pub(crate) fn leak_until_exit(self) {
        std::mem::forget(self.file);
    }
}
