//! Files below `.mdctrl/logs/`: the current one, older ones, and what is removed.

use std::io;
use std::time::Duration;

use mdctrl_core::workspace::LogFormat;
use mdctrl_protocol::Timestamp;

use super::writer::{Line, LogPlace};
use crate::util::to_timestamp;
use crate::workspace::{Appending, ChangeError, Changes, FsKind, probe};

const DIRECTORY: &str = ".mdctrl/logs";
/// Older files of each format.
const KEPT: u32 = 5;
const MAX_AGE: Duration = Duration::from_secs(30 * 24 * 60 * 60);

/// Why nothing was written.
#[derive(Debug, thiserror::Error)]
pub(super) enum FileError {
    #[error("the directory for logs does not exist")]
    NoDirectory,
    #[error(transparent)]
    Change(#[from] ChangeError),
}

impl From<io::Error> for FileError {
    fn from(error: io::Error) -> Self {
        Self::Change(ChangeError::Failed(error))
    }
}

struct Current {
    format: LogFormat,
    file: Appending,
}

/// The files of one workspace. Only the owner of the lock may have one.
pub(super) struct LogFile {
    place: LogPlace,
    max_bytes: u64,
    current: Option<Current>,
}

fn current_name(format: LogFormat) -> &'static str {
    match format {
        LogFormat::Text => "server.log",
        LogFormat::Json => "server.jsonl",
    }
}

fn file(name: &str) -> String {
    format!("{DIRECTORY}/{name}")
}

fn older(format: LogFormat, number: u32) -> String {
    file(&format!("{}.{number}", current_name(format)))
}

/// Which of our files a name belongs to.
#[derive(Debug, Eq, PartialEq)]
enum Kind {
    Current,
    Older,
    /// Looks like one of ours, but no server uses this name.
    Leftover,
    Foreign,
}

fn kind_of(name: &str) -> Kind {
    for format in [LogFormat::Text, LogFormat::Json] {
        let current = current_name(format);
        if name == current {
            return Kind::Current;
        }
        if (1..=KEPT).any(|number| name == format!("{current}.{number}")) {
            return Kind::Older;
        }
    }
    if name.starts_with("server.") {
        Kind::Leftover
    } else {
        Kind::Foreign
    }
}

impl LogFile {
    pub(super) fn new(place: LogPlace, max_bytes: u64) -> Self {
        Self {
            place,
            max_bytes,
            current: None,
        }
    }

    fn changes(&self) -> Changes<'_> {
        Changes::new(self.place.fs.as_ref(), &self.place.anchor)
    }

    /// Removes files that are older than 30 days or that no server uses. What cannot be removed
    /// stays and does no harm.
    pub(super) fn remove_old(&self, now: &Timestamp) {
        let changes = self.changes();
        let directory = changes.root().join(DIRECTORY);
        // A link in place of the directory leads to files of somebody else.
        if !matches!(probe(changes.fs(), &directory, false), Ok(Some(found)) if found.kind == FsKind::Directory)
        {
            return;
        }
        let limit = i64::try_from(MAX_AGE.as_millis()).unwrap_or(i64::MAX);
        let Ok(oldest) = now.unix_millis().map(|now| now.saturating_sub(limit)) else {
            return;
        };
        for entry in changes.fs().read_dir(&directory).unwrap_or_default() {
            let Some(name) = entry.name.to_str().filter(|_| entry.kind == FsKind::File) else {
                continue;
            };
            let is_old = || {
                let found = changes.fs().metadata(&directory.join(name), false).ok()?;
                to_timestamp(found.modified?).unix_millis().ok()
            };
            let is_removed = match kind_of(name) {
                Kind::Leftover => true,
                Kind::Older => is_old().is_some_and(|modified| modified < oldest),
                Kind::Current | Kind::Foreign => false,
            };
            if is_removed {
                let _ = changes.remove_file(&file(name));
            }
        }
    }

    /// Adds lines to the file of their format. `written` counts those that are complete, also
    /// after an error.
    pub(super) fn append(&mut self, lines: &[Line], written: &mut usize) -> Result<(), FileError> {
        let mut rest = lines;
        while let Some(first) = rest.first() {
            let format = first.format;
            let size = self.ready(format)?;
            let mut bytes = Vec::new();
            let mut count = 0;
            for line in rest.iter().take_while(|line| line.format == format) {
                let total = size + length(&bytes) + length(line.text.as_bytes());
                // A line that is larger than a whole file gets one of its own.
                if total > self.max_bytes && size + length(&bytes) > 0 {
                    break;
                }
                bytes.extend_from_slice(line.text.as_bytes());
                count += 1;
            }
            if count == 0 {
                self.rotate(format)?;
                continue;
            }
            self.write(&bytes)?;
            *written += count;
            rest = &rest[count..];
        }
        Ok(())
    }

    /// Opens the file of a format, unless it is open and still in its place. Returns its size.
    fn ready(&mut self, format: LogFormat) -> Result<u64, FileError> {
        let directory = self.place.anchor.root().join(DIRECTORY);
        if probe(self.place.fs.as_ref(), &directory, false)?.is_none() {
            self.current = None;
            return Err(FileError::NoDirectory);
        }
        let path = self.changes().place(&file(current_name(format)))?;
        let found = probe(self.place.fs.as_ref(), &path, false)?;
        if let Some(found) = &found
            && (found.kind != FsKind::File || found.links.is_some_and(|links| links != 1))
        {
            // Writing would change a file that is somewhere else.
            return Err(io::Error::from(io::ErrorKind::InvalidInput).into());
        }
        if let Some(current) = &self.current
            && current.format == format
            && found.is_some_and(|found| found.identity == current.file.identity)
        {
            return Ok(current.file.size);
        }
        self.current = None;
        let opened = self.place.fs.open_append(&path, found.as_ref())?;
        let (size, is_torn) = (opened.size, opened.is_torn);
        self.current = Some(Current {
            format,
            file: opened,
        });
        if is_torn {
            // The last line of an earlier server is not complete.
            self.write(b"\n")?;
            return Ok(size + 1);
        }
        Ok(size)
    }

    fn write(&mut self, bytes: &[u8]) -> Result<(), FileError> {
        let Some(current) = &mut self.current else {
            return Ok(());
        };
        if let Err(error) = current.file.file.write_all(bytes) {
            // Nobody knows how much arrived. Opening the file again finds out.
            self.current = None;
            return Err(error.into());
        }
        current.file.size += length(bytes);
        Ok(())
    }

    /// Moves every file to the next number, up to the first free one. The last one is removed.
    fn rotate(&mut self, format: LogFormat) -> Result<(), FileError> {
        // A failure here would come again with the next write.
        let _ = self.sync();
        self.current = None;
        let changes = self.changes();
        let mut free = KEPT;
        for number in 1..=KEPT {
            if probe(
                changes.fs(),
                &changes.root().join(older(format, number)),
                false,
            )?
            .is_none()
            {
                free = number;
                break;
            }
            if number == KEPT {
                changes.remove_file(&older(format, KEPT))?;
            }
        }
        for number in (1..free).rev() {
            changes.rename(&older(format, number), &older(format, number + 1))?;
        }
        changes.rename(&file(current_name(format)), &older(format, 1))?;
        Ok(())
    }

    /// Makes the current file durable.
    pub(super) fn sync(&mut self) -> io::Result<()> {
        let file = self.current.as_mut();
        file.map_or(Ok(()), |current| current.file.file.sync())
    }
}

fn length(bytes: &[u8]) -> u64 {
    u64::try_from(bytes.len()).unwrap_or(u64::MAX)
}
