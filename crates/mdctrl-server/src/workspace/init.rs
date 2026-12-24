//! Creation and completion of the files of a workspace.
//!
//! Every step can be repeated. `meta.toml` is written last, so its presence means that an earlier
//! initialization was complete. Existing files are never rewritten.

use std::io;
use std::path::Path;

use ignore::gitignore::GitignoreBuilder;
use mdctrl_core::{ErrorReport, WorkspaceError};

use super::fs::{Fs, FsKind, FsMetadata, probe, read_direct};
use super::meta::{META_FILE, WorkspaceMeta};
use super::root::{LOCAL_DIR, SHARED_CONFIG};
use crate::assembly::InitItem;

/// Path of the local configuration relative to the workspace root.
pub(crate) const LOCAL_CONFIG: &str = ".mdctrl/config/local.toml";
pub(super) const GIT_IGNORE: &str = ".gitignore";
/// Content of a new `.gitignore`.
pub(super) const IGNORE_LINE: &str = ".mdctrl/\n";
/// Largest `.gitignore` that gains a line.
const GIT_IGNORE_LIMIT: u64 = 1024 * 1024;
/// Largest rule file that is read: the limit and the longest line that can be added to it, so that
/// an initialized workspace can be initialized again.
pub(super) const MAX_RULE_BYTES: u64 = GIT_IGNORE_LIMIT + "\r\n.mdctrl/\r\n".len() as u64;

/// Parents come before their children.
const LOCAL_DIRS: [&str; 6] = [
    ".mdctrl/history",
    ".mdctrl/cache",
    ".mdctrl/cache/tmp",
    ".mdctrl/sessions",
    ".mdctrl/config",
    ".mdctrl/logs",
];

pub(super) const LOCAL_TEMPLATE: &str = "\
# Local mdctrl settings for this machine. This file is not shared.
# Values here override mdctrl.toml where a key may be set locally.
";

pub(super) const SHARED_TEMPLATE: &str = "\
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
    let path = root.join(META_FILE);
    let is_reserved = |found: FsMetadata| {
        found.kind == FsKind::File && found.size == 0 && found.links.is_none_or(|links| links == 1)
    };
    // Where hard links do not exist, an interruption leaves an empty file, see `create_file`.
    if fs.metadata(&path, false).is_ok_and(is_reserved) {
        return fs
            .replace(&path, meta.to_toml().as_bytes())
            .map_err(|_| not_writable(META_FILE));
    }
    if ensure_file(fs, root, META_FILE, &meta.to_toml())? {
        return Ok(());
    }
    // Only another program can have created it, because this process holds the lock.
    Err(super::meta::state_invalid(
        "`.mdctrl/meta.toml` appeared during the initialization",
    ))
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
        // The directory was checked before, but it may have been exchanged for a link.
        if let Some(parent) = path.parent()
            && !fs
                .metadata(parent, false)
                .is_ok_and(|found| found.kind == FsKind::Directory)
        {
            return Err(super::root::unchecked(name));
        }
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
    if probe(fs, &path, false)?.is_none() {
        match fs.create_exclusive(&path, IGNORE_LINE.as_bytes()) {
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
            created => return created.map(|()| true),
        }
    }
    // Git does not follow a symbolic link here, so its target proves nothing.
    let (content, opened) = read_direct(fs, &path, MAX_RULE_BYTES)?;
    if covers_local_state(&content) {
        return Ok(false);
    }
    if opened.size > GIT_IGNORE_LIMIT {
        return Err(io::ErrorKind::FileTooLarge.into());
    }
    // The other name may be a file outside the workspace.
    if opened.links.is_some_and(|links| links != 1) {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    let newline = if content.windows(2).any(|pair| pair == b"\r\n") {
        "\r\n"
    } else {
        "\n"
    };
    let is_open_line = content.last().is_some_and(|last| *last != b'\n');
    let separator = if is_open_line { newline } else { "" };
    let line = format!("{separator}{LOCAL_DIR}/{newline}");
    fs.append(&path, &opened, line.as_bytes())?;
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
