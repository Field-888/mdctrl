//! Creation and completion of the files of a workspace.
//!
//! Every step can be repeated. `meta.toml` is written last, so its presence means that an earlier
//! initialization was complete. Existing files are never rewritten.

use std::io;
use std::path::Path;

use ignore::gitignore::GitignoreBuilder;
use mdctrl_core::ErrorReport;

use super::changes::{ChangeError, Changes, not_writable};
use super::fs::{Fs, FsKind, probe, read_direct};
use super::meta::{META_FILE, WorkspaceMeta};
use super::root::{LOCAL_DIR, SHARED_CONFIG};
use crate::assembly::InitItem;
use crate::util::Fallback;

/// Path of the local configuration relative to the workspace root.
pub(crate) const LOCAL_CONFIG: &str = ".mdctrl/config/local.toml";
pub(super) const GIT_IGNORE: &str = ".gitignore";
/// Content of a new `.gitignore`.
const IGNORE_LINE: &str = ".mdctrl/\n";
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
    let created = fs.create_dir(&root.join(LOCAL_DIR));
    confirm_dir(fs, root, LOCAL_DIR, created.map_err(Into::into))
}

/// Creates the missing directories of the local state.
pub(super) fn ensure_local_layout(changes: Changes<'_>) -> Result<(), ErrorReport> {
    for name in LOCAL_DIRS {
        let created = changes.create_dir(name);
        confirm_dir(changes.fs(), changes.root(), name, created)?;
    }
    Ok(())
}

/// Creates the local configuration if it is missing.
pub(super) fn ensure_local_config(
    changes: Changes<'_>,
    report: &mut Completed,
) -> Result<(), ErrorReport> {
    let created = ensure_file(changes, LOCAL_CONFIG, LOCAL_TEMPLATE, Fallback::Reserve)?;
    report.record(InitItem::LocalConfig, created);
    Ok(())
}

/// Creates the files that a user commits.
pub(super) fn ensure_shared_files(
    changes: Changes<'_>,
    report: &mut Completed,
) -> Result<(), ErrorReport> {
    let ignored = ensure_ignored(changes).map_err(|error| error.into_report(GIT_IGNORE))?;
    report.record(InitItem::GitIgnore, ignored);
    let created = ensure_file(changes, SHARED_CONFIG, SHARED_TEMPLATE, Fallback::Reserve)?;
    report.record(InitItem::SharedConfig, created);
    Ok(())
}

/// Writes the identity of a new workspace, which completes the initialization.
pub(super) fn create_meta(changes: Changes<'_>, meta: &WorkspaceMeta) -> Result<(), ErrorReport> {
    // An empty file would look like an identity that was lost.
    if ensure_file(changes, META_FILE, &meta.to_toml(), Fallback::Rename)? {
        return Ok(());
    }
    // Only another program can have created it, because this process holds the lock.
    Err(super::meta::state_invalid(
        "`.mdctrl/meta.toml` appeared during the initialization",
    ))
}

/// Turns the attempt to create a directory into whether it is new, if it exists by now.
fn confirm_dir(
    fs: &dyn Fs,
    root: &Path,
    name: &str,
    created: Result<(), ChangeError>,
) -> Result<bool, ErrorReport> {
    match created {
        Ok(()) => return Ok(true),
        Err(error @ ChangeError::Lost) => return Err(error.into_report(name)),
        Err(ChangeError::Failed(_)) => {}
    }
    match probe(fs, &root.join(name), false).map(|found| found.map(|metadata| metadata.kind)) {
        Ok(Some(FsKind::Directory)) => Ok(false),
        // A link would move the state, and later writes, to another place.
        Ok(Some(_)) => Err(super::meta::state_invalid(&format!(
            "`{name}` is not a directory"
        ))),
        Ok(None) => Err(not_writable(name)),
        Err(_) => Err(super::root::unchecked(name)),
    }
}

fn ensure_file(
    changes: Changes<'_>,
    name: &str,
    content: &str,
    fallback: Fallback,
) -> Result<bool, ErrorReport> {
    let (fs, path) = (changes.fs(), changes.root().join(name));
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
        match changes.create_exclusive(name, content.as_bytes(), fallback) {
            Ok(()) => return Ok(true),
            // Created by someone else in the meantime. Their content stays.
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
                existing = is_file().map_err(|_| super::root::unchecked(name))?;
            }
            Err(error) => return Err(error.into_report(name)),
        }
    }
    if existing == Some(true) {
        Ok(false)
    } else {
        Err(not_writable(name))
    }
}

/// Makes `.gitignore` cover the local state. Returns whether the file changed.
fn ensure_ignored(changes: Changes<'_>) -> Result<bool, ChangeError> {
    let refuse = |kind: io::ErrorKind| Err(ChangeError::Failed(kind.into()));
    let path = changes.root().join(GIT_IGNORE);
    if probe(changes.fs(), &path, false)?.is_none() {
        let line = IGNORE_LINE.as_bytes();
        match changes.create_exclusive(GIT_IGNORE, line, Fallback::Reserve) {
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
            created => return created.map(|()| true),
        }
    }
    // Git does not follow a symbolic link here, so its target proves nothing.
    let (content, opened) = read_direct(changes.fs(), &path, MAX_RULE_BYTES)?;
    if covers_local_state(&content) {
        return Ok(false);
    }
    if opened.size > GIT_IGNORE_LIMIT {
        return refuse(io::ErrorKind::FileTooLarge);
    }
    // The other name may be a file outside the workspace.
    if opened.links.is_some_and(|links| links != 1) {
        return refuse(io::ErrorKind::InvalidInput);
    }
    let newline = if content.windows(2).any(|pair| pair == b"\r\n") {
        "\r\n"
    } else {
        "\n"
    };
    let is_open_line = content.last().is_some_and(|last| *last != b'\n');
    let separator = if is_open_line { newline } else { "" };
    let line = format!("{separator}{LOCAL_DIR}/{newline}");
    changes.append(GIT_IGNORE, &opened, line.as_bytes())?;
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
