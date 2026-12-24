//! Creation and completion of the files of a workspace.
//!
//! Every step can be repeated. `meta.toml` is written last, so its presence means that an earlier
//! initialization was complete. Existing files are never rewritten.

use std::io;
use std::path::Path;

use ignore::gitignore::GitignoreBuilder;
use mdctrl_core::{ErrorReport, WorkspaceError};

use super::fs::{Fs, FsKind, probe, read_limited};
use super::meta::{META_FILE, WorkspaceMeta};
use super::root::{LOCAL_DIR, SHARED_CONFIG};
use crate::assembly::InitItem;
use crate::logging::Log;

/// Path of the local configuration relative to the workspace root.
pub(crate) const LOCAL_CONFIG: &str = ".mdctrl/config/local.toml";
const GIT_IGNORE: &str = ".gitignore";
const GIT_IGNORE_LIMIT: u64 = 1024 * 1024;

/// Parents come before their children.
const LOCAL_DIRS: [&str; 6] = [
    ".mdctrl/history",
    ".mdctrl/cache",
    ".mdctrl/cache/tmp",
    ".mdctrl/sessions",
    ".mdctrl/config",
    ".mdctrl/logs",
];

const LOCAL_TEMPLATE: &str = "\
# Local mdctrl settings for this machine. This file is not shared.
# Values here override mdctrl.toml where a key may be set locally.
";

const SHARED_TEMPLATE: &str = "\
# Shared mdctrl settings. Commit this file.
#
# Example:
#   include = [\"**/*.md\", \"**/*.markdown\"]
#   exclude = [\"drafts/**\"]

[workspace]
";

/// What was created and what existed before.
#[derive(Debug, Default)]
pub(crate) struct Completed {
    pub created: Vec<InitItem>,
    pub skipped: Vec<InitItem>,
}

impl Completed {
    fn record(&mut self, item: InitItem, created: bool) {
        if created {
            self.created.push(item);
        } else {
            self.skipped.push(item);
        }
    }
}

/// Creates the local state directory. Returns whether it is new.
///
/// The lock file lives inside, so this is the only step that runs before the lock is held.
pub(crate) fn ensure_local_dir(fs: &dyn Fs, root: &Path) -> Result<bool, ErrorReport> {
    ensure_dir(fs, root, LOCAL_DIR)
}

/// Creates the missing directories of the local state.
pub(crate) fn ensure_local_layout(fs: &dyn Fs, root: &Path) -> Result<(), ErrorReport> {
    for name in LOCAL_DIRS {
        ensure_dir(fs, root, name)?;
    }
    Ok(())
}

/// Creates the local configuration if it is missing.
pub(crate) fn ensure_local_config(
    fs: &dyn Fs,
    root: &Path,
    report: &mut Completed,
) -> Result<(), ErrorReport> {
    let created = ensure_file(fs, root, LOCAL_CONFIG, LOCAL_TEMPLATE)?;
    report.record(InitItem::LocalConfig, created);
    Ok(())
}

/// Creates the files that a user commits.
pub(crate) fn ensure_shared_files(
    fs: &dyn Fs,
    root: &Path,
    report: &mut Completed,
) -> Result<(), ErrorReport> {
    let ignored = ensure_ignored(fs, root).map_err(|_| not_writable(GIT_IGNORE))?;
    report.record(InitItem::GitIgnore, ignored);
    let created = ensure_file(fs, root, SHARED_CONFIG, SHARED_TEMPLATE)?;
    report.record(InitItem::SharedConfig, created);
    Ok(())
}

/// Writes the identity of a new workspace, which completes the initialization.
pub(crate) fn create_meta(
    fs: &dyn Fs,
    root: &Path,
    meta: &WorkspaceMeta,
) -> Result<(), ErrorReport> {
    if ensure_file(fs, root, META_FILE, &meta.to_toml())? {
        return Ok(());
    }
    // Only another program can have created it, because this process holds the lock.
    Err(super::meta::state_invalid(
        "`.mdctrl/meta.toml` appeared during the initialization",
    ))
}

/// Removes temporary files that an interrupted write left behind. Call this only while the lock
/// is held.
pub(crate) fn remove_leftovers(fs: &dyn Fs, root: &Path, log: &Log) {
    remove_temporary_files(fs, root, &[SHARED_CONFIG, GIT_IGNORE], log);
    for name in [META_FILE, LOCAL_CONFIG] {
        let path = root.join(name);
        if let (Some(directory), Some(name)) = (path.parent(), path.file_name()) {
            remove_temporary_files(fs, directory, &[&name.to_string_lossy()], log);
        }
    }
}

/// Removes `<name>.tmp-<digits>-<digits>` for the given names.
pub(crate) fn remove_temporary_files(fs: &dyn Fs, directory: &Path, names: &[&str], log: &Log) {
    let is_temporary = |entry: &str| {
        names.iter().any(|name| {
            entry
                .strip_prefix(name)
                .and_then(|rest| rest.strip_prefix(".tmp-"))
                .and_then(|rest| rest.split_once('-'))
                .is_some_and(|(pid, number)| {
                    let is_number = |text: &str| {
                        !text.is_empty() && text.bytes().all(|byte| byte.is_ascii_digit())
                    };
                    is_number(pid) && is_number(number)
                })
        })
    };
    // A leftover does no harm, so failures are only reported.
    let Ok(entries) = fs.read_dir(directory) else {
        return;
    };
    for entry in entries {
        let is_leftover =
            entry.kind == FsKind::File && entry.name.to_str().is_some_and(is_temporary);
        if is_leftover && fs.remove_file(&directory.join(&entry.name)).is_err() {
            log.warn("cannot remove a temporary file of an interrupted write");
        }
    }
}

fn ensure_dir(fs: &dyn Fs, root: &Path, name: &str) -> Result<bool, ErrorReport> {
    let path = root.join(name);
    if fs.create_dir(&path).is_ok() {
        return Ok(true);
    }
    match probe(fs, &path, false).map(|found| found.map(|metadata| metadata.kind)) {
        Ok(Some(FsKind::Directory)) => Ok(false),
        // A link would move the state, and later writes, to another place.
        Ok(Some(_)) => Err(super::meta::state_invalid(&format!(
            "`{name}` is not a directory"
        ))),
        Ok(None) => Err(not_writable(name)),
        Err(_) => Err(super::root::unchecked(name)),
    }
}

fn ensure_file(fs: &dyn Fs, root: &Path, name: &str, content: &str) -> Result<bool, ErrorReport> {
    let path = root.join(name);
    let is_file = || {
        probe(fs, &path, false).map(|found| {
            found.map(|_| {
                let target = fs.metadata(&path, true);
                target.is_ok_and(|metadata| metadata.kind == FsKind::File)
            })
        })
    };
    let mut existing = is_file().map_err(|_| super::root::unchecked(name))?;
    if existing.is_none() {
        match fs.create_exclusive(&path, content.as_bytes()) {
            Ok(()) => return Ok(true),
            // Created by someone else in the meantime. Their content stays.
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
                existing = is_file().map_err(|_| super::root::unchecked(name))?;
            }
            Err(_) => return Err(not_writable(name)),
        }
    }
    if existing == Some(true) {
        Ok(false)
    } else {
        Err(not_writable(name))
    }
}

/// Makes `.gitignore` cover the local state. Returns whether the file changed.
fn ensure_ignored(fs: &dyn Fs, root: &Path) -> io::Result<bool> {
    let path = root.join(GIT_IGNORE);
    let Some(metadata) = probe(fs, &path, false)? else {
        match fs.create_exclusive(&path, format!("{LOCAL_DIR}/\n").as_bytes()) {
            Ok(()) => return Ok(true),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
                return ensure_ignored_in(fs, &path);
            }
            Err(error) => return Err(error),
        }
    };
    match metadata.kind {
        FsKind::File => ensure_ignored_in(fs, &path),
        // Appending would change a file somewhere else.
        _ if covers_local_state(&read_limited(fs, &path, GIT_IGNORE_LIMIT)?) => Ok(false),
        _ => Err(io::ErrorKind::InvalidInput.into()),
    }
}

fn ensure_ignored_in(fs: &dyn Fs, path: &Path) -> io::Result<bool> {
    let content = read_limited(fs, path, GIT_IGNORE_LIMIT)?;
    if covers_local_state(&content) {
        return Ok(false);
    }
    let newline = if content.windows(2).any(|pair| pair == b"\r\n") {
        "\r\n"
    } else {
        "\n"
    };
    let is_open_line = content.last().is_some_and(|last| *last != b'\n');
    let separator = if is_open_line { newline } else { "" };
    fs.append(path, format!("{separator}{LOCAL_DIR}/{newline}").as_bytes())?;
    Ok(true)
}

fn covers_local_state(content: &[u8]) -> bool {
    let content = String::from_utf8_lossy(content);
    let mut builder = GitignoreBuilder::new("");
    for line in content.trim_start_matches('\u{feff}').lines() {
        // Git skips lines that it cannot parse.
        let _ = builder.add_line(None, line);
    }
    builder
        .build()
        .is_ok_and(|rules| rules.matched(LOCAL_DIR, true).is_ignore())
}

fn not_writable(area: &str) -> ErrorReport {
    ErrorReport::new(WorkspaceError::NotWritable {
        area: area.to_owned(),
    })
}
