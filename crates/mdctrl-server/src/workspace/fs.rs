//! File system access used by the workspace.
//!
//! [`Fs`] is the only place where tests replace the file system. Locking and directory scans need
//! the real one and do not go through it.

use std::ffi::OsString;
use std::fs::{self, File};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use crate::util::{Fallback, create_file, rename_file, replace_file};

/// How often a file is looked up that another program is just replacing.
const REPLACED_ATTEMPTS: usize = 3;

/// Operations the workspace needs from a file system.
///
/// Operations that change something do not check where a path leads. While the lock is held, use
/// [`Changes`](super::changes::Changes).
pub(crate) trait Fs: Send + Sync {
    fn open(&self, path: &Path) -> io::Result<Box<dyn FsFile>>;
    /// Reads metadata of the target (`follow`) or of the entry itself.
    fn metadata(&self, path: &Path, follow: bool) -> io::Result<FsMetadata>;
    fn read_dir(&self, path: &Path) -> io::Result<Vec<FsEntry>>;
    fn canonicalize(&self, path: &Path) -> io::Result<PathBuf>;
    fn create_dir(&self, path: &Path) -> io::Result<()>;
    /// Creates a complete file and never overwrites an existing entry.
    fn create_exclusive(&self, path: &Path, bytes: &[u8], fallback: Fallback) -> io::Result<()>;
    /// Replaces a file atomically.
    fn replace(&self, path: &Path, bytes: &[u8]) -> io::Result<()>;
    /// Adds bytes to the end of the file that `expected` describes. Fails and changes nothing when
    /// the path leads to another file, or when the file has changed.
    fn append(&self, path: &Path, expected: &FsMetadata, bytes: &[u8]) -> io::Result<()>;
    /// Opens a file for adding to its end. `found` describes the file that is there, or tells that
    /// there is none. Fails when that is no longer true.
    fn open_append(&self, path: &Path, found: Option<&FsMetadata>) -> io::Result<Appending>;
    fn remove_file(&self, path: &Path) -> io::Result<()>;
    /// Renames a file within its directory. Never overwrites an existing entry.
    fn rename(&self, from: &Path, to: &Path) -> io::Result<()>;
}

/// Open file.
pub(crate) trait FsFile: Read + Send {
    fn metadata(&self) -> io::Result<FsMetadata>;
}

/// File that is only written at its end.
pub(crate) trait AppendFile: Write + Send {
    /// Makes everything durable that was written.
    fn sync(&self) -> io::Result<()>;
}

/// Result of [`Fs::open_append`].
pub(crate) struct Appending {
    pub file: Box<dyn AppendFile>,
    pub identity: Option<(u64, u64)>,
    pub size: u64,
    /// The file does not end with a line break.
    pub is_torn: bool,
}

/// Kind of a directory entry.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum FsKind {
    File,
    Directory,
    /// Symbolic link, or on Windows also a junction.
    Link,
    /// Device, socket, pipe or anything else that must not be read.
    Other,
}

impl From<fs::FileType> for FsKind {
    fn from(kind: fs::FileType) -> Self {
        if kind.is_symlink() {
            Self::Link
        } else if kind.is_dir() {
            Self::Directory
        } else if kind.is_file() {
            Self::File
        } else {
            Self::Other
        }
    }
}

/// Facts about a file.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct FsMetadata {
    pub kind: FsKind,
    pub size: u64,
    pub modified: Option<SystemTime>,
    /// Device and inode. Not available through std on Windows.
    pub identity: Option<(u64, u64)>,
    /// Number of hard links. Zero for a file that was deleted or replaced after it was found. Not
    /// available through std on Windows.
    pub links: Option<u64>,
}

impl From<fs::Metadata> for FsMetadata {
    fn from(metadata: fs::Metadata) -> Self {
        #[cfg(unix)]
        let (identity, links) = {
            use std::os::unix::fs::MetadataExt;
            (
                Some((metadata.dev(), metadata.ino())),
                Some(metadata.nlink()),
            )
        };
        #[cfg(not(unix))]
        let (identity, links) = (None, None);
        Self {
            kind: metadata.file_type().into(),
            size: metadata.len(),
            modified: metadata.modified().ok(),
            identity,
            links,
        }
    }
}

/// Directory entry. The kind describes the entry itself, not the target of a link.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct FsEntry {
    pub name: OsString,
    pub kind: FsKind,
}

/// File system of the operating system.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct RealFs;

impl FsFile for File {
    fn metadata(&self) -> io::Result<FsMetadata> {
        File::metadata(self).map(Into::into)
    }
}

impl AppendFile for File {
    fn sync(&self) -> io::Result<()> {
        self.sync_all()
    }
}

impl Fs for RealFs {
    fn open(&self, path: &Path) -> io::Result<Box<dyn FsFile>> {
        Ok(Box::new(File::open(path)?))
    }

    fn metadata(&self, path: &Path, follow: bool) -> io::Result<FsMetadata> {
        let metadata = if follow {
            fs::metadata(path)
        } else {
            fs::symlink_metadata(path)
        };
        metadata.map(Into::into)
    }

    fn read_dir(&self, path: &Path) -> io::Result<Vec<FsEntry>> {
        fs::read_dir(path)?
            .map(|entry| {
                let entry = entry?;
                Ok(FsEntry {
                    name: entry.file_name(),
                    kind: entry.file_type()?.into(),
                })
            })
            .collect()
    }

    fn canonicalize(&self, path: &Path) -> io::Result<PathBuf> {
        fs::canonicalize(path)
    }

    fn create_dir(&self, path: &Path) -> io::Result<()> {
        fs::create_dir(path)
    }

    fn create_exclusive(&self, path: &Path, bytes: &[u8], fallback: Fallback) -> io::Result<()> {
        create_file(path, bytes, fallback)
    }

    fn replace(&self, path: &Path, bytes: &[u8]) -> io::Result<()> {
        replace_file(path, bytes)
    }

    fn append(&self, path: &Path, expected: &FsMetadata, bytes: &[u8]) -> io::Result<()> {
        let mut file = File::options().append(true).open(path)?;
        if FsMetadata::from(file.metadata()?) != *expected {
            return Err(io::Error::other("the file was replaced or changed"));
        }
        file.write_all(bytes)?;
        file.sync_all()
    }

    fn open_append(&self, path: &Path, found: Option<&FsMetadata>) -> io::Result<Appending> {
        let mut options = File::options();
        options.read(true).append(true).create_new(found.is_none());
        let mut file = options.open(path)?;
        let opened = FsMetadata::from(file.metadata()?);
        if found.is_some_and(|found| found.identity != opened.identity) {
            return Err(io::Error::other("the file was replaced"));
        }
        let mut last = *b"\n";
        if opened.size > 0 {
            file.seek(SeekFrom::End(-1))?;
            file.read_exact(&mut last)?;
        }
        Ok(Appending {
            file: Box::new(file),
            identity: opened.identity,
            size: opened.size,
            is_torn: last != *b"\n",
        })
    }

    fn remove_file(&self, path: &Path) -> io::Result<()> {
        fs::remove_file(path)
    }

    fn rename(&self, from: &Path, to: &Path) -> io::Result<()> {
        rename_file(from, to)
    }
}

/// Returns metadata, or `None` when nothing exists there.
///
/// Every other failure is an error, because an entry that cannot be checked is not missing.
pub(crate) fn probe(fs: &dyn Fs, path: &Path, follow: bool) -> io::Result<Option<FsMetadata>> {
    match fs.metadata(path, follow) {
        Ok(metadata) => Ok(Some(metadata)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

/// Returns the metadata of the file that a path leads to at this moment.
///
/// While another program renames a new file over the path, a lookup can still end at the old file,
/// which has no name any more. That says nothing about the file that is there now, so the lookup is
/// repeated. The result has zero links only if this goes on.
pub(crate) fn current_metadata(fs: &dyn Fs, path: &Path, follow: bool) -> io::Result<FsMetadata> {
    let mut found = fs.metadata(path, follow)?;
    for _ in 1..REPLACED_ATTEMPTS {
        if found.links != Some(0) {
            break;
        }
        found = fs.metadata(path, follow)?;
    }
    Ok(found)
}

/// Reads a small regular file. Fails with [`io::ErrorKind::FileTooLarge`] above `limit` bytes.
///
/// Links are followed. Use [`read_direct`] for files that belong to one workspace only.
pub(crate) fn read_limited(fs: &dyn Fs, path: &Path, limit: u64) -> io::Result<Vec<u8>> {
    read_checked(fs, path, true, limit).map(|(bytes, _)| bytes)
}

/// Reads a small regular file that is not reached through a symbolic link, and returns the facts
/// of the open file. The caller decides whether it may have further names.
pub(crate) fn read_direct(
    fs: &dyn Fs,
    path: &Path,
    limit: u64,
) -> io::Result<(Vec<u8>, FsMetadata)> {
    read_checked(fs, path, false, limit)
}

fn read_checked(
    fs: &dyn Fs,
    path: &Path,
    follow: bool,
    limit: u64,
) -> io::Result<(Vec<u8>, FsMetadata)> {
    // Opening a pipe would block, so the kind is checked first.
    let found = fs.metadata(path, follow)?;
    if found.kind != FsKind::File {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    let mut file = fs.open(path)?;
    // The path may lead to another file by now.
    let opened = file.metadata()?;
    if opened.kind != FsKind::File || opened.identity != found.identity {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    let mut bytes = Vec::new();
    (&mut file).take(limit + 1).read_to_end(&mut bytes)?;
    if u64::try_from(bytes.len()).is_ok_and(|length| length <= limit) {
        Ok((bytes, opened))
    } else {
        Err(io::ErrorKind::FileTooLarge.into())
    }
}
