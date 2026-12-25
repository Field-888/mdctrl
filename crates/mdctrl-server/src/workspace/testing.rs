//! File system stand-in for the tests of this crate.

use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use mdctrl_core::EffectiveConfig;
use mdctrl_protocol::{ByteSize, DocumentFingerprint};

pub(crate) use super::fs::{Fs, FsEntry, FsFile, FsMetadata, RealFs};
use super::read::SourceBytes;
use super::rules::ScanRules;
use super::scan::FileStamp;
use super::{Anchor, WorkspaceHandle};
use crate::util::{Fallback, fingerprint};

/// Access to the files of a directory with the default rules.
pub(crate) fn workspace_of(root: &Path, fs: Arc<dyn Fs>) -> Arc<WorkspaceHandle> {
    let rules = ScanRules::new(root, &EffectiveConfig::default()).unwrap();
    let anchor = Anchor::without_lock(fs.as_ref(), root).unwrap();
    Arc::new(WorkspaceHandle::new(fs, anchor, rules))
}

/// Content of a file with this text.
pub(crate) fn source(text: &str) -> SourceBytes {
    let size = u64::try_from(text.len()).unwrap();
    SourceBytes {
        text: text.into(),
        fingerprint: DocumentFingerprint::new(fingerprint(text.as_bytes())).unwrap(),
        size: ByteSize(size),
        modified_at: None,
        stamp: FileStamp {
            size,
            modified: None,
            identity: None,
        },
    }
}

/// Kind of a file system operation.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Access {
    Open,
    Metadata,
    ReadDir,
    Canonicalize,
    /// Any change.
    Change,
}

/// Real file system with a hook before every operation. An error of the hook becomes the result.
pub(crate) struct HookedFs<F>(F);

impl<F: Fn(Access, &Path) -> io::Result<()> + Send + Sync + 'static> HookedFs<F> {
    pub(crate) fn shared(hook: F) -> Arc<dyn Fs> {
        Arc::new(Self(hook))
    }
}

/// Hides everything outside of `directory`, so that a workspace marker in the system temporary
/// directory does not change a test.
pub(crate) fn isolated(directory: &Path) -> Arc<dyn Fs> {
    let directory = directory.to_path_buf();
    HookedFs::shared(move |access, path| {
        if access == Access::Metadata && !path.starts_with(&directory) {
            return Err(io::ErrorKind::NotFound.into());
        }
        Ok(())
    })
}

impl<F: Fn(Access, &Path) -> io::Result<()> + Send + Sync> Fs for HookedFs<F> {
    fn open(&self, path: &Path) -> io::Result<Box<dyn FsFile>> {
        self.0(Access::Open, path)?;
        RealFs.open(path)
    }
    fn metadata(&self, path: &Path, follow: bool) -> io::Result<FsMetadata> {
        self.0(Access::Metadata, path)?;
        RealFs.metadata(path, follow)
    }
    fn read_dir(&self, path: &Path) -> io::Result<Vec<FsEntry>> {
        self.0(Access::ReadDir, path)?;
        RealFs.read_dir(path)
    }
    fn canonicalize(&self, path: &Path) -> io::Result<PathBuf> {
        self.0(Access::Canonicalize, path)?;
        RealFs.canonicalize(path)
    }
    fn create_dir(&self, path: &Path) -> io::Result<()> {
        self.0(Access::Change, path)?;
        RealFs.create_dir(path)
    }
    fn create_exclusive(&self, path: &Path, bytes: &[u8], fallback: Fallback) -> io::Result<()> {
        self.0(Access::Change, path)?;
        RealFs.create_exclusive(path, bytes, fallback)
    }
    fn replace(&self, path: &Path, bytes: &[u8]) -> io::Result<()> {
        self.0(Access::Change, path)?;
        RealFs.replace(path, bytes)
    }
    fn append(&self, path: &Path, expected: &FsMetadata, bytes: &[u8]) -> io::Result<()> {
        self.0(Access::Change, path)?;
        RealFs.append(path, expected, bytes)
    }
    fn remove_file(&self, path: &Path) -> io::Result<()> {
        self.0(Access::Change, path)?;
        RealFs.remove_file(path)
    }
    /// The hook sees the new name.
    fn rename(&self, from: &Path, to: &Path) -> io::Result<()> {
        self.0(Access::Change, to)?;
        RealFs.rename(from, to)
    }
}
