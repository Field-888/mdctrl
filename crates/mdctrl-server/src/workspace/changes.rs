//! The way to change files of a workspace while its lock is held.
//!
//! Every method checks first that the path still leads into the workspace that this process has
//! locked, so no caller can forget it. After [`ChangeError::Lost`] nothing may be changed any more,
//! because the paths belong to somebody else.

use std::io;
use std::path::{Path, PathBuf};

use mdctrl_core::{ErrorReport, WorkspaceError};

use super::anchor::Anchor;
use super::fs::{Fs, FsMetadata};
use super::meta::state_invalid;
use crate::util::Fallback;

/// Why a file was not changed.
#[derive(Debug, thiserror::Error)]
pub(crate) enum ChangeError {
    /// The path does not lead into the locked workspace.
    #[error("the workspace directory was moved or replaced")]
    Lost,
    #[error(transparent)]
    Failed(#[from] io::Error),
}

impl ChangeError {
    /// Error of the workspace. `area` names the file that could not be written.
    pub(crate) fn into_report(self, area: &str) -> ErrorReport {
        match self {
            Self::Lost => state_invalid(&self.to_string()),
            Self::Failed(_) => not_writable(area),
        }
    }

    pub(crate) fn kind(&self) -> io::ErrorKind {
        match self {
            Self::Lost => io::ErrorKind::Other,
            Self::Failed(error) => error.kind(),
        }
    }
}

/// Changes to one locked workspace. All names are relative to its root and use `/`.
#[derive(Clone, Copy)]
pub(crate) struct Changes<'a> {
    fs: &'a dyn Fs,
    anchor: &'a Anchor,
}

impl<'a> Changes<'a> {
    pub(crate) fn new(fs: &'a dyn Fs, anchor: &'a Anchor) -> Self {
        Self { fs, anchor }
    }

    /// File system for looking at the workspace.
    pub(crate) fn fs(&self) -> &'a dyn Fs {
        self.fs
    }

    pub(crate) fn root(&self) -> &'a Path {
        self.anchor.root()
    }

    pub(crate) fn create_dir(&self, name: &str) -> Result<(), ChangeError> {
        let path = self.place(name)?;
        Ok(self.fs.create_dir(&path)?)
    }

    /// See [`Fs::create_exclusive`].
    pub(crate) fn create_exclusive(
        &self,
        name: &str,
        bytes: &[u8],
        fallback: Fallback,
    ) -> Result<(), ChangeError> {
        let path = self.place(name)?;
        Ok(self.fs.create_exclusive(&path, bytes, fallback)?)
    }

    /// See [`Fs::replace`].
    pub(crate) fn replace(&self, name: &str, bytes: &[u8]) -> Result<(), ChangeError> {
        let path = self.place(name)?;
        Ok(self.fs.replace(&path, bytes)?)
    }

    /// See [`Fs::append`].
    pub(crate) fn append(
        &self,
        name: &str,
        expected: &FsMetadata,
        bytes: &[u8],
    ) -> Result<(), ChangeError> {
        let path = self.place(name)?;
        Ok(self.fs.append(&path, expected, bytes)?)
    }

    pub(crate) fn remove_file(&self, name: &str) -> Result<(), ChangeError> {
        let path = self.place(name)?;
        Ok(self.fs.remove_file(&path)?)
    }

    /// See [`Fs::rename`].
    pub(crate) fn rename(&self, from: &str, to: &str) -> Result<(), ChangeError> {
        let (from, to) = (self.place(from)?, self.place(to)?);
        Ok(self.fs.rename(&from, &to)?)
    }

    /// Removes `second` if it is another name of `file`, which `first` leads to. So the content
    /// always stays.
    pub(crate) fn remove_second_name(
        &self,
        file: &FsMetadata,
        first: &str,
        second: &str,
    ) -> Result<(), ChangeError> {
        let is_same =
            |found: &FsMetadata| file.identity.is_some() && found.identity == file.identity;
        let kept = self.fs.metadata(&self.root().join(first), false)?;
        let path = self.place(second)?;
        // This look comes after the check of the place, because it alone tells whether the name
        // still leads to the same file. It also proves that the content has another name, even if
        // the first one was exchanged since.
        let removed = self.fs.metadata(&path, false)?;
        let has_other_name = removed.links.is_some_and(|links| links > 1);
        if is_same(&kept) && is_same(&removed) && has_other_name {
            self.fs.remove_file(&path)?;
        }
        Ok(())
    }

    /// Returns the path of a file or directory that may be changed now.
    pub(crate) fn place(&self, name: &str) -> Result<PathBuf, ChangeError> {
        self.anchor
            .check_place(self.fs, name)
            .map_err(|_| ChangeError::Lost)
    }
}

pub(crate) fn not_writable(area: &str) -> ErrorReport {
    ErrorReport::new(WorkspaceError::NotWritable {
        area: area.to_owned(),
    })
}
