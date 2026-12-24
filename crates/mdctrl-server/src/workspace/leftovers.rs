//! Temporary names that an interrupted write left behind.
//!
//! Neither a name nor a content proves who wrote a file, and the root belongs to the user. So the
//! only thing that is removed is a second name of an installed file, which stays when the process
//! ends between the two steps of a creation. Its content remains under the regular name, whoever
//! made the second one. Every other file stays and does no harm.

use std::io;
use std::path::Path;

use super::anchor::Anchor;
use super::fs::{Fs, FsKind, FsMetadata, probe};
use super::init::{GIT_IGNORE, LOCAL_CONFIG};
use super::meta::META_FILE;
use super::root::SHARED_CONFIG;
use crate::logging::Log;

/// Removes the temporary names of files that an interrupted initialization has installed.
///
/// Call this only while the lock is held, and after the directories of the state were checked.
pub(super) fn remove(fs: &dyn Fs, anchor: &Anchor, log: &Log) {
    for name in [SHARED_CONFIG, GIT_IGNORE, META_FILE, LOCAL_CONFIG] {
        // The name does no harm, so failures are only reported.
        if remove_of(fs, anchor, name).is_err() {
            log.warn("cannot remove a temporary name of an interrupted write");
        }
    }
}

fn remove_of(fs: &dyn Fs, anchor: &Anchor, name: &str) -> io::Result<()> {
    let path = anchor.root().join(name);
    let Some(installed) = probe(fs, &path, false)? else {
        return Ok(());
    };
    if installed.kind != FsKind::File || installed.links.is_none_or(|links| links < 2) {
        return Ok(());
    }
    let others = second_names(fs, &path, &installed)?;
    // With a name elsewhere, somebody made links on purpose.
    if !is_only_name(&installed, others.len()) {
        return Ok(());
    }
    for other in others {
        let other = path.with_file_name(other);
        anchor.check_state(fs)?;
        let kept = fs.metadata(&path, false)?;
        let removed = fs.metadata(&other, false)?;
        // The number of names comes from the last look, so the content has another name even if
        // the first one was exchanged since.
        if kept.identity == installed.identity
            && removed.identity == installed.identity
            && removed.links.is_some_and(|links| links > 1)
        {
            fs.remove_file(&other)?;
        }
    }
    Ok(())
}

/// Returns whether nothing but temporary names of an interrupted creation share the content of a
/// file. Always true where the platform does not count names.
pub(super) fn has_one_name(fs: &dyn Fs, path: &Path, opened: &FsMetadata) -> io::Result<bool> {
    match opened.links {
        None | Some(1) => Ok(true),
        Some(_) => Ok(is_only_name(opened, second_names(fs, path, opened)?.len())),
    }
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
