//! Temporary files that an interrupted write left behind.
//!
//! The name alone proves nothing, because the root belongs to the user. A file is deleted only if
//! its content is a beginning of what this program writes under that name. Anything else stays,
//! also an empty file, and does no harm.

use std::io;
use std::path::Path;

use super::anchor::Anchor;
use super::fs::{Fs, FsKind, FsMetadata, read_direct};
use super::init::{GIT_IGNORE, IGNORE_LINE, LOCAL_CONFIG, LOCAL_TEMPLATE, SHARED_TEMPLATE};
use super::meta::{META_FILE, WorkspaceMeta};
use super::root::SHARED_CONFIG;
use super::server_file::{self, SERVER_FILE};
use crate::logging::Log;

/// Larger than every file that is written this way.
const MAX_BYTES: u64 = 64 * 1024;

/// Decides whether bytes are a beginning of what is written to a file.
type IsBeginning = fn(&[u8]) -> bool;

/// Removes what an interrupted initialization left behind.
///
/// Call this only while the lock is held, and after the directories of the state were checked.
pub(super) fn remove(fs: &dyn Fs, anchor: &Anchor, log: &Log) {
    let files: [(&str, IsBeginning); 4] = [
        (SHARED_CONFIG, |bytes| {
            SHARED_TEMPLATE.as_bytes().starts_with(bytes)
        }),
        (GIT_IGNORE, |bytes| {
            IGNORE_LINE.as_bytes().starts_with(bytes)
        }),
        (META_FILE, WorkspaceMeta::is_beginning),
        (LOCAL_CONFIG, |bytes| {
            LOCAL_TEMPLATE.as_bytes().starts_with(bytes)
        }),
    ];
    for (name, is_beginning) in files {
        remove_of(fs, anchor, name, is_beginning, log);
    }
}

/// Removes unfinished versions of `server.json`. Call this only while the lock is held.
pub(super) fn remove_of_server_file(fs: &dyn Fs, anchor: &Anchor, log: &Log) {
    remove_of(fs, anchor, SERVER_FILE, server_file::is_beginning, log);
}

/// Removes the unfinished versions of the file `name`, which is relative to the root.
fn remove_of(fs: &dyn Fs, anchor: &Anchor, name: &str, is_beginning: IsBeginning, log: &Log) {
    let path = anchor.root().join(name);
    let Some(directory) = path.parent() else {
        return;
    };
    // A leftover does no harm, so failures are only reported.
    let Ok(names) = temporary_names(fs, &path) else {
        return;
    };
    for name in names {
        let leftover = directory.join(name);
        let Ok((bytes, opened)) = read_direct(fs, &leftover, MAX_BYTES) else {
            continue;
        };
        if bytes.is_empty() || !is_beginning(&bytes) {
            continue;
        }
        // Directly before the deletion, so that the path still leads to the file that was read.
        let is_in_place = anchor.check_state(fs).is_ok()
            && is_directory(fs, directory)
            && fs
                .metadata(&leftover, false)
                .is_ok_and(|found| found == opened);
        if !is_in_place || fs.remove_file(&leftover).is_err() {
            log.warn("cannot remove a temporary file of an interrupted write");
        }
    }
}

/// Counts the temporary names of `path` that lead to the file that `opened` describes.
pub(super) fn count_names(fs: &dyn Fs, path: &Path, opened: &FsMetadata) -> io::Result<u64> {
    let mut count = 0;
    for name in temporary_names(fs, path)? {
        let found = fs.metadata(&path.with_file_name(name), false)?;
        if opened.identity.is_some() && found.identity == opened.identity {
            count += 1;
        }
    }
    Ok(count)
}

/// Lists the regular files `<name>.tmp-<digits>-<digits>` next to a file.
fn temporary_names(fs: &dyn Fs, path: &Path) -> io::Result<Vec<String>> {
    let (Some(directory), Some(name)) = (path.parent(), path.file_name()) else {
        return Ok(Vec::new());
    };
    if !is_directory(fs, directory) {
        return Err(io::ErrorKind::NotADirectory.into());
    }
    let name = name.to_string_lossy();
    let is_number = |text: &str| !text.is_empty() && text.bytes().all(|byte| byte.is_ascii_digit());
    let is_temporary = |entry: &str| {
        entry
            .strip_prefix(&*name)
            .and_then(|rest| rest.strip_prefix(".tmp-"))
            .and_then(|rest| rest.split_once('-'))
            .is_some_and(|(pid, number)| is_number(pid) && is_number(number))
    };
    let entries = fs.read_dir(directory)?.into_iter();
    let names = entries
        .filter(|entry| entry.kind == FsKind::File)
        .filter_map(|entry| entry.name.into_string().ok())
        .filter(|name| is_temporary(name));
    Ok(names.collect())
}

fn is_directory(fs: &dyn Fs, path: &Path) -> bool {
    fs.metadata(path, false)
        .is_ok_and(|found| found.kind == FsKind::Directory)
}
