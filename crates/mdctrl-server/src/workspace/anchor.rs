//! Identity of an opened workspace on disk.
//!
//! A path can lead to another directory later: the root is moved and a new one takes its place, or
//! a volume is unmounted. Everything that reads documents or changes state by path asks the
//! [`Anchor`] first, and readers ask again before they use what they found.
//!
//! The standard library offers no operations relative to an open directory, so a replacement
//! between the last check and the operation itself cannot be excluded. The checks therefore stand
//! directly before each change, see [`Changes`](super::changes::Changes).

use std::io;
use std::path::{Path, PathBuf};

use mdctrl_core::ErrorReport;

use super::fs::{Fs, FsKind, FsMetadata};
use super::lock::{LOCK_FILE, WorkspaceLock};
use super::meta::state_invalid;
use super::root::{LOCAL_DIR, unchecked};

/// Root, state directory and lock file that this process has opened.
///
/// Without an identity from the platform, which is the case on Windows, only the kinds are
/// compared.
#[derive(Clone, Debug)]
pub(crate) struct Anchor {
    root: PathBuf,
    root_directory: FsMetadata,
    state_directory: FsMetadata,
    /// Missing only in tests that read documents without a server.
    lock_file: Option<FsMetadata>,
}

impl Anchor {
    /// Remembers the workspace whose lock is held.
    ///
    /// Fails when the lock is not the one of this directory, because it was replaced meanwhile.
    pub(crate) fn new(fs: &dyn Fs, root: &Path, lock: &WorkspaceLock) -> Result<Self, ErrorReport> {
        let mut anchor = Self::without_lock(fs, root).map_err(|_| unchecked(LOCAL_DIR))?;
        anchor.lock_file = Some(lock.metadata().map_err(|_| unchecked(LOCAL_DIR))?);
        anchor.require_state(fs)?;
        Ok(anchor)
    }

    pub(super) fn without_lock(fs: &dyn Fs, root: &Path) -> io::Result<Self> {
        Ok(Self {
            root: root.to_path_buf(),
            root_directory: fs.metadata(root, false)?,
            state_directory: fs.metadata(&root.join(LOCAL_DIR), false)?,
            lock_file: None,
        })
    }

    /// Canonical absolute path of the workspace. Never leaves the crate.
    pub(crate) fn root(&self) -> &Path {
        &self.root
    }

    /// Checks that the path still leads to the opened root and its state directory.
    ///
    /// This is what reading needs. [`io::ErrorKind::NotFound`] means that nothing is there.
    pub(crate) fn check_root(&self, fs: &dyn Fs) -> io::Result<()> {
        let state = self.root.join(LOCAL_DIR);
        for (path, opened) in [
            (&self.root, &self.root_directory),
            (&state, &self.state_directory),
        ] {
            check(fs, path, FsKind::Directory, opened)?;
        }
        Ok(())
    }

    /// Checks also that the held lock is still the lock of this directory.
    ///
    /// Without the lock file another server can own the state already. Use
    /// [`Changes`](super::changes::Changes) to change something, which checks the place as well.
    pub(crate) fn check_state(&self, fs: &dyn Fs) -> io::Result<()> {
        self.check_root(fs)?;
        let path = self.root.join(LOCAL_DIR).join(LOCK_FILE);
        self.lock_file
            .as_ref()
            .map_or(Ok(()), |opened| check(fs, &path, FsKind::File, opened))
    }

    /// Checks that a change of `name`, which is relative to the root, stays in this workspace, and
    /// returns its path. The directories that lead there must be real ones.
    pub(super) fn check_place(&self, fs: &dyn Fs, name: &str) -> io::Result<PathBuf> {
        let place = self.root.join(name);
        let state = self.root.join(LOCAL_DIR);
        // The lock file, reached through the directory of the change.
        let mut lock = state.clone();
        if let Some(parent) = place.parent()
            && let Ok(below) = parent.strip_prefix(&state)
        {
            for directory in parent.ancestors().take(below.iter().count()) {
                if fs.metadata(directory, false)?.kind != FsKind::Directory {
                    return Err(io::ErrorKind::NotADirectory.into());
                }
            }
            lock = parent.to_path_buf();
            lock.extend(below.iter().map(|_| ".."));
        }
        self.check_root(fs)?;
        // This look comes last, because it covers the whole way at once: with any directory
        // replaced, the path leads to another lock file or to none.
        if let Some(opened) = &self.lock_file {
            check(fs, &lock.join(LOCK_FILE), FsKind::File, opened)?;
        }
        Ok(place)
    }

    /// [`check_state`](Self::check_state) as an error of the workspace.
    pub(crate) fn require_state(&self, fs: &dyn Fs) -> Result<(), ErrorReport> {
        self.check_state(fs)
            .map_err(|_| state_invalid("the workspace directory was moved or replaced"))
    }
}

fn check(fs: &dyn Fs, path: &Path, kind: FsKind, opened: &FsMetadata) -> io::Result<()> {
    let found = fs.metadata(path, false)?;
    if found.kind == kind && found.identity == opened.identity {
        Ok(())
    } else {
        Err(io::Error::other("the workspace directory was replaced"))
    }
}
