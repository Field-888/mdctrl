//! Temporary names that an interrupted write left behind.
//!
//! Neither a name nor a content proves who wrote a file, and the root belongs to the user. So the
//! only thing that is removed is a second name of an installed file, which stays when the process
//! ends between the two steps of a creation. Its content remains under the regular name, whoever
//! made the second one. Every other file stays and does no harm.

use std::io;
use std::path::Path;

use mdctrl_core::ErrorReport;

use super::changes::{ChangeError, Changes};
use super::fs::{Fs, FsKind, FsMetadata, probe};
use super::init::{GIT_IGNORE, LOCAL_CONFIG};
use super::meta::META_FILE;
use super::root::SHARED_CONFIG;
use crate::logging::Log;

/// How often the names of a file are counted again while they change.
const COUNT_ATTEMPTS: usize = 3;

/// Removes the temporary names of files that an interrupted initialization has installed.
///
/// Fails only when the workspace was replaced.
pub(super) fn remove(changes: Changes<'_>, log: &Log) -> Result<(), ErrorReport> {
    for name in [SHARED_CONFIG, GIT_IGNORE, META_FILE, LOCAL_CONFIG] {
        match remove_of(changes, name) {
            Ok(()) => {}
            Err(error @ ChangeError::Lost) => return Err(error.into_report(name)),
            // The name does no harm, so the start goes on.
            Err(ChangeError::Failed(_)) => {
                log.warn("cannot remove a temporary name of an interrupted write");
            }
        }
    }
    Ok(())
}

fn remove_of(changes: Changes<'_>, name: &str) -> Result<(), ChangeError> {
    let path = changes.root().join(name);
    let Some(installed) = probe(changes.fs(), &path, false)? else {
        return Ok(());
    };
    if installed.kind != FsKind::File || installed.links.is_none_or(|links| links < 2) {
        return Ok(());
    }
    let others = second_names(changes.fs(), &path, &installed)?;
    // With a name elsewhere, somebody made links on purpose.
    if !is_only_name(&installed, others.len()) {
        return Ok(());
    }
    let directory = name.rsplit_once('/').map(|(directory, _)| directory);
    for other in others {
        let other = directory.map_or_else(|| other.clone(), |parent| format!("{parent}/{other}"));
        changes.remove_second_name(&installed, name, &other)?;
    }
    Ok(())
}

/// Returns whether nothing but temporary names of an interrupted creation share the content of a
/// file. Always true where the platform does not count names.
///
/// Another process may be in the middle of such a creation. If it removes its temporary name after
/// the names were counted, the listing finds fewer, so the names are counted again then.
pub(super) fn has_one_name(fs: &dyn Fs, path: &Path, opened: &FsMetadata) -> io::Result<bool> {
    let mut file = *opened;
    for _ in 0..COUNT_ATTEMPTS {
        if matches!(file.links, None | Some(1))
            || is_only_name(&file, second_names(fs, path, &file)?.len())
        {
            return Ok(true);
        }
        let now = fs.metadata(path, false)?;
        if now.identity != opened.identity {
            // Nothing is known about the names of the file that was opened.
            return Err(io::ErrorKind::InvalidInput.into());
        }
        if now.links == file.links {
            return Ok(false);
        }
        file = now;
    }
    Ok(false)
}

fn is_only_name(file: &FsMetadata, temporary: usize) -> bool {
    let names = u64::try_from(temporary).map(|count| count + 1).ok();
    file.links == names
}

/// Lists the names `<name>.tmp-<digits>-<digits>` next to `path` that lead to the same file.
fn second_names(fs: &dyn Fs, path: &Path, file: &FsMetadata) -> io::Result<Vec<String>> {
    let (Some(directory), Some(name)) = (path.parent(), path.file_name()) else {
        return Ok(Vec::new());
    };
    let name = name.to_string_lossy();
    let mut found = Vec::new();
    for entry in fs.read_dir(directory)? {
        let Ok(entry) = entry.name.into_string() else {
            continue;
        };
        if is_temporary(&entry, &name)
            && file.identity.is_some()
            && probe(fs, &directory.join(&entry), false)?
                .is_some_and(|other| other.identity == file.identity)
        {
            found.push(entry);
        }
    }
    Ok(found)
}

/// Recognizes the names that a creation of `name` uses.
fn is_temporary(entry: &str, name: &str) -> bool {
    let is_number = |text: &str| !text.is_empty() && text.bytes().all(|byte| byte.is_ascii_digit());
    entry
        .strip_prefix(name)
        .and_then(|rest| rest.strip_prefix(".tmp-"))
        .and_then(|rest| rest.split_once('-'))
        .is_some_and(|(pid, number)| is_number(pid) && is_number(number))
}
