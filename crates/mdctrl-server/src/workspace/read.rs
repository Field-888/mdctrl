//! Controlled reading of a document.

use std::io::{self, Read};
use std::sync::Arc;
use std::time::Duration;

use mdctrl_protocol::{ByteSize, CoverageReason, DocumentFingerprint, DocumentPath, Timestamp};

use super::fs::{FsFile, FsKind, FsMetadata};
use super::path::{Listings, Presence, Refusal, WorkspaceHandle, refusal};
use super::scan::FileStamp;
use crate::model::MAX_DOCUMENT_BYTES;
use crate::util::{Clock, fingerprint, to_timestamp};

/// How often a file that changes while it is read is tried again.
const ATTEMPTS: usize = 3;
/// How often a file that another program holds is tried again.
const CONFLICT_ATTEMPTS: usize = 5;
const CONFLICT_PAUSE: Duration = Duration::from_millis(50);

/// Content of a document at one moment.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct SourceBytes {
    pub text: Arc<str>,
    /// Computed from the raw bytes, including a byte order mark and the original line ends.
    pub fingerprint: DocumentFingerprint,
    pub size: ByteSize,
    pub modified_at: Option<Timestamp>,
    pub stamp: FileStamp,
}

/// Why an existing document has no content.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum UnreadableReason {
    InvalidUtf8,
    SizeLimit,
    /// Not allowed, or held by another program for a long time.
    PermissionDenied,
}

impl UnreadableReason {
    /// Name in the details of an error.
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::InvalidUtf8 => "invalid_utf8",
            Self::SizeLimit => "size_limit",
            Self::PermissionDenied => "permission_denied",
        }
    }
}

/// Result of reading one document.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) enum ReadOutcome {
    Readable(SourceBytes),
    Unreadable(UnreadableReason),
    Missing,
    Unknown(CoverageReason),
    /// The file must not be accessed under this path.
    Rejected,
    /// The rules leave the file out, so it is no document.
    Excluded,
    /// The file kept changing. Try again later.
    Unstable,
    /// Another program holds the file. Try again later.
    Busy,
    /// The file is larger than the caller had space for.
    Larger,
}

/// Result of one attempt that did not produce an outcome.
struct Retry;

impl WorkspaceHandle {
    /// Reads a document. Never changes anything.
    ///
    /// `space` limits the memory for the content. A file that has grown since the caller looked at
    /// its size is not read then. Nothing that was found counts unless the root is the opened
    /// directory before and after.
    pub(crate) fn read(
        &self,
        path: &DocumentPath,
        space: u64,
        clock: &dyn Clock,
    ) -> (ReadOutcome, Timestamp) {
        if self.is_root_available() {
            let found = self.read_here(path, space, clock);
            if self.is_root_available() {
                return found;
            }
        }
        let outcome = ReadOutcome::Unknown(CoverageReason::ReadFailed);
        (outcome, clock.now())
    }

    fn read_here(
        &self,
        path: &DocumentPath,
        space: u64,
        clock: &dyn Clock,
    ) -> (ReadOutcome, Timestamp) {
        let mut read_at = clock.now();
        for _ in 0..ATTEMPTS {
            // Taken before the read, so a later change is never older than the observation.
            read_at = clock.now();
            if let Ok(outcome) = self.try_read(path, space) {
                return (outcome, read_at);
            }
        }
        (ReadOutcome::Unstable, read_at)
    }

    fn try_read(&self, path: &DocumentPath, space: u64) -> Result<ReadOutcome, Retry> {
        let resolved = match self.check_boundary(path) {
            Ok(resolved) => resolved,
            Err(refusal) => return self.explain(path, refusal),
        };
        // The rules may have changed since the path was listed. Asked before the file is opened, so
        // that the content of an ignored file is never read.
        match self.rules.lists(&self.root, path) {
            Ok(true) => {}
            Ok(false) => return Ok(ReadOutcome::Excluded),
            Err(reason) => return Ok(ReadOutcome::Unknown(reason)),
        }
        let before_open = match self.fs.metadata(&resolved.real, false) {
            // Opening a pipe would block.
            Ok(metadata) if metadata.kind != FsKind::File => return Ok(ReadOutcome::Rejected),
            Ok(metadata) => metadata,
            Err(error) => return self.explain(path, refusal(error)),
        };
        let mut file = match self.open(&resolved.real) {
            Ok(file) => file,
            Err(error) => {
                return match error.kind() {
                    // The directory is accessible, so this concerns the file itself.
                    io::ErrorKind::PermissionDenied => {
                        Ok(ReadOutcome::Unreadable(UnreadableReason::PermissionDenied))
                    }
                    _ if is_conflict(&error) => Ok(ReadOutcome::Busy),
                    _ => self.explain(path, refusal(error)),
                };
            }
        };
        let failed = |_| Ok(ReadOutcome::Unknown(CoverageReason::ReadFailed));
        let opened = match file.metadata() {
            Ok(metadata) => metadata,
            Err(error) => return failed(error),
        };
        // Everything below is decided from the open file. The path may lead elsewhere by now.
        if opened.kind != FsKind::File {
            return Ok(ReadOutcome::Rejected);
        }
        match opened.links {
            Some(1) => {}
            // Deleted or replaced since it was opened, as by an editor that renames a new file over
            // the old one. The next attempt finds out what is there now.
            Some(0) => return Err(Retry),
            _ => return Ok(ReadOutcome::Rejected),
        }
        if !is_same(&before_open, &opened) || self.check_boundary(path).as_ref() != Ok(&resolved) {
            return Err(Retry);
        }
        if opened.size > MAX_DOCUMENT_BYTES {
            return Ok(ReadOutcome::Unreadable(UnreadableReason::SizeLimit));
        }
        if opened.size > space {
            return Ok(ReadOutcome::Larger);
        }
        // One byte more shows that the file is growing. Reserved at once, because a buffer that
        // grows step by step takes up to twice the size.
        let limit = opened.size + 1;
        let mut bytes = Vec::with_capacity(usize::try_from(limit).unwrap_or_default());
        if let Err(error) = (&mut file).take(limit).read_to_end(&mut bytes) {
            return failed(error);
        }
        let after = file.metadata().ok();
        let at_path = self.fs.metadata(&resolved.real, false).ok();
        let is_unchanged = [after, at_path]
            .iter()
            .all(|found| found.is_some_and(|found| is_same(&opened, &found)));
        let size = u64::try_from(bytes.len()).unwrap_or(u64::MAX);
        if !is_unchanged || size != opened.size {
            return Err(Retry);
        }
        let Ok(fingerprint) = DocumentFingerprint::new(fingerprint(&bytes)) else {
            return Ok(ReadOutcome::Unknown(CoverageReason::ReadFailed));
        };
        Ok(match String::from_utf8(bytes) {
            Err(_) => ReadOutcome::Unreadable(UnreadableReason::InvalidUtf8),
            Ok(text) => ReadOutcome::Readable(SourceBytes {
                text: text.into(),
                fingerprint,
                size: ByteSize(size),
                modified_at: opened.modified.map(to_timestamp),
                stamp: FileStamp::from(&opened),
            }),
        })
    }

    /// Turns a failed lookup into an outcome. Only a listing proves that the file is gone.
    fn explain(&self, path: &DocumentPath, refusal: Refusal) -> Result<ReadOutcome, Retry> {
        match refusal {
            Refusal::Rejected(_) => Ok(ReadOutcome::Rejected),
            Refusal::Unknown(reason) => Ok(ReadOutcome::Unknown(reason)),
            Refusal::NotFound => match Listings::new(self).presence(path) {
                Presence::Exists => Err(Retry),
                Presence::Missing => Ok(ReadOutcome::Missing),
                Presence::Unknown(reason) => Ok(ReadOutcome::Unknown(reason)),
            },
        }
    }

    /// Opens a file and waits a moment for programs that hold it exclusively.
    fn open(&self, path: &std::path::Path) -> io::Result<Box<dyn FsFile>> {
        let mut attempt = 0;
        loop {
            attempt += 1;
            match self.fs.open(path) {
                Err(error) if is_conflict(&error) && attempt < CONFLICT_ATTEMPTS => {
                    std::thread::sleep(CONFLICT_PAUSE);
                }
                result => return result,
            }
        }
    }
}

fn is_same(one: &FsMetadata, other: &FsMetadata) -> bool {
    FileStamp::from(one) == FileStamp::from(other)
}

/// Another program holds the file open without sharing it.
fn is_conflict(error: &io::Error) -> bool {
    const SHARING_VIOLATION: i32 = 32;
    const LOCK_VIOLATION: i32 = 33;
    let is_windows_conflict = cfg!(windows)
        && matches!(
            error.raw_os_error(),
            Some(SHARING_VIOLATION | LOCK_VIOLATION)
        );
    is_windows_conflict || error.kind() == io::ErrorKind::ResourceBusy
}
