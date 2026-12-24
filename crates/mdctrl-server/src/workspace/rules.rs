//! Rules that decide which files are documents.
//!
//! Enumeration and single lookups run the same walk, so a file is listed exactly when it can be
//! opened by its path.

use std::collections::BTreeSet;
use std::ffi::OsStr;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};

use ignore::gitignore::{Gitignore, GitignoreBuilder};
use ignore::{DirEntry, Walk, WalkBuilder};
use mdctrl_core::{EffectiveConfig, ErrorReport, WorkspaceError};
use mdctrl_protocol::{CoverageReason, DocumentPath};

use super::fs::{Fs, FsKind, RealFs, probe};
use super::root::{LOCAL_DIR, SHARED_CONFIG, is_internal_name};

/// Rules of one configuration.
#[derive(Clone, Debug)]
pub(crate) struct ScanRules {
    include: Gitignore,
    exclude: Gitignore,
    include_ignored: bool,
    pub follow_symlinks: bool,
}

/// Entry that the walk left out for a reason other than the rules.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) enum Refused {
    /// A link that leads out of the workspace, into an internal directory or to nothing.
    Link,
    /// A directory that was not entered, because something about it could not be checked.
    Gap(PathBuf, CoverageReason),
}

/// Refused entries, filled while the walk runs.
pub(crate) type RefusedEntries = Arc<Mutex<Vec<Refused>>>;

/// Whether the Git rules of a directory can be used.
///
/// The walk ignores rule files that it cannot open, so they are checked separately.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub(super) enum GitRules {
    Usable,
    Unreadable,
    /// A pipe or device. The walk would wait for it.
    Blocking,
}

impl ScanRules {
    /// Compiles the rules. An invalid glob is a configuration error.
    pub(crate) fn new(root: &Path, config: &EffectiveConfig) -> Result<Self, ErrorReport> {
        Ok(Self {
            include: compile(root, &config.workspace.include, "workspace.include")?,
            exclude: compile(root, &config.workspace.exclude, "workspace.exclude")?,
            include_ignored: config.index.include_ignored,
            follow_symlinks: config.workspace.follow_symlinks,
        })
    }

    /// Returns whether a file matches `include` and not `exclude`.
    ///
    /// The case of the extension has no meaning for `include`.
    pub(crate) fn is_document(&self, path: &Path) -> bool {
        let is_included = |path: &Path| self.include.matched(path, false).is_ignore();
        let with_extension = |change: fn(&str) -> String| {
            let extension = path.extension().and_then(OsStr::to_str);
            extension.is_some_and(|text| is_included(&path.with_extension(change(text))))
        };
        !self.exclude.matched(path, false).is_ignore()
            && (is_included(path)
                || with_extension(str::to_ascii_lowercase)
                || with_extension(str::to_ascii_uppercase))
    }

    /// Creates the walk over the canonical `root`. With `only`, it visits nothing but these paths
    /// and the directories that lead to them.
    ///
    /// The walk applies the Git rules, `exclude` for directories, internal directories, nested
    /// workspaces and links. The caller checks the files.
    pub(crate) fn walk(
        &self,
        root: &Path,
        only: Option<&BTreeSet<DocumentPath>>,
        refused: &RefusedEntries,
    ) -> Walk {
        // Rules above the root belong to the workspace only if both are in the same repository.
        let is_in_repository = root.ancestors().any(has_git);
        let uses_git = self.uses_git() && self.git_rules_at_root(root) != GitRules::Blocking;
        let filter = Filter {
            root: root.to_path_buf(),
            only: only.map(|paths| {
                let paths = paths.iter().map(|path| root.join(path.as_str()));
                let with_parents = |path: PathBuf| {
                    let parents = path.ancestors().map(Path::to_path_buf);
                    parents.collect::<Vec<_>>()
                };
                paths.flat_map(with_parents).collect()
            }),
            exclude: self.exclude.clone(),
            uses_git,
            follow_symlinks: self.follow_symlinks,
            refused: Arc::clone(refused),
        };
        WalkBuilder::new(root)
            .standard_filters(false)
            .git_ignore(uses_git)
            .git_exclude(uses_git)
            .require_git(is_in_repository)
            .parents(uses_git && is_in_repository)
            .follow_links(self.follow_symlinks)
            .sort_by_file_name(Ord::cmp)
            .filter_entry(move |entry| filter.accepts(entry))
            .build()
    }

    pub(super) fn uses_git(&self) -> bool {
        !self.include_ignored
    }

    /// Checks the rule files that apply to the whole workspace.
    pub(super) fn git_rules_at_root(&self, root: &Path) -> GitRules {
        if !self.uses_git() {
            return GitRules::Usable;
        }
        let height = root.ancestors().position(has_git).unwrap_or_default();
        let directories = root.ancestors().take(height + 1);
        directories.map(git_rules).max().unwrap_or(GitRules::Usable)
    }
}

fn has_git(directory: &Path) -> bool {
    directory.join(".git").symlink_metadata().is_ok()
}

pub(super) fn git_rules(directory: &Path) -> GitRules {
    let check = |name: &str| {
        let path = directory.join(name);
        let content = match fs::metadata(&path) {
            Ok(metadata) if metadata.is_dir() => return GitRules::Usable,
            Ok(metadata) if !metadata.is_file() => return GitRules::Blocking,
            Ok(_) => fs::read(&path),
            Err(error) => Err(error),
        };
        // The walk also drops lines that are not UTF-8. In a comment that does no harm.
        let is_lost = |line: &[u8]| !line.starts_with(b"#") && std::str::from_utf8(line).is_err();
        match content {
            Ok(bytes) if bytes.split(|byte| *byte == b'\n').any(is_lost) => GitRules::Unreadable,
            Ok(_) => GitRules::Usable,
            Err(error) if is_missing(&error) => GitRules::Usable,
            Err(_) => GitRules::Unreadable,
        }
    };
    check(".gitignore").max(check(".git/info/exclude"))
}

fn is_missing(error: &io::Error) -> bool {
    matches!(
        error.kind(),
        io::ErrorKind::NotFound | io::ErrorKind::NotADirectory
    )
}

/// Reason of a gap in the coverage.
pub(super) fn gap_reason(error: &io::Error) -> CoverageReason {
    match error.kind() {
        io::ErrorKind::PermissionDenied => CoverageReason::PermissionDenied,
        _ => CoverageReason::ReadFailed,
    }
}

struct Filter {
    root: PathBuf,
    only: Option<BTreeSet<PathBuf>>,
    exclude: Gitignore,
    uses_git: bool,
    follow_symlinks: bool,
    refused: RefusedEntries,
}

impl Filter {
    fn accepts(&self, entry: &DirEntry) -> bool {
        if entry.depth() == 0 {
            return true;
        }
        let path = entry.path();
        if self.only.as_ref().is_some_and(|only| !only.contains(path))
            || is_internal_name(entry.file_name())
        {
            return false;
        }
        if entry.path_is_symlink() {
            // The reasons for links are reported only when the user asked to follow them.
            if !self.follow_symlinks {
                return false;
            }
            if !matches!(leads_inside(&RealFs, &self.root, path), Ok(true)) {
                self.refuse(Refused::Link);
                return false;
            }
        }
        if !entry.file_type().is_some_and(|kind| kind.is_dir()) {
            return true;
        }
        if self.exclude.matched(path, true).is_ignore() {
            return false;
        }
        let gap = match is_nested_root(&RealFs, path) {
            Ok(true) => return false,
            Ok(false) if self.uses_git && git_rules(path) == GitRules::Blocking => {
                CoverageReason::RuleUnavailable
            }
            Ok(false) => return true,
            Err(error) => gap_reason(&error),
        };
        self.refuse(Refused::Gap(path.to_path_buf(), gap));
        false
    }

    fn refuse(&self, entry: Refused) {
        let mut refused = self.refused.lock().unwrap_or_else(PoisonError::into_inner);
        refused.push(entry);
    }
}

/// Returns whether a directory below the root is a workspace of its own.
pub(super) fn is_nested_root(fs: &dyn Fs, directory: &Path) -> io::Result<bool> {
    let has_kind = |name: &str, kind| {
        let found = probe(fs, &directory.join(name), true)?;
        Ok::<_, io::Error>(found.is_some_and(|found| found.kind == kind))
    };
    Ok(has_kind(SHARED_CONFIG, FsKind::File)? || has_kind(LOCAL_DIR, FsKind::Directory)?)
}

/// Returns whether the target of a path lies in the workspace, outside of internal directories
/// and nested workspaces. `root` must be canonical.
pub(super) fn leads_inside(fs: &dyn Fs, root: &Path, path: &Path) -> io::Result<bool> {
    let target = fs.canonicalize(path)?;
    let Ok(relative) = target.strip_prefix(root) else {
        return Ok(false);
    };
    let mut current = root.to_path_buf();
    for segment in relative {
        if is_internal_name(segment) {
            return Ok(false);
        }
        current.push(segment);
        let is_directory = fs.metadata(&current, false)?.kind == FsKind::Directory;
        if is_directory && !matches!(is_nested_root(fs, &current), Ok(false)) {
            return Ok(false);
        }
    }
    Ok(true)
}

/// Compiles globs that are relative to the workspace.
fn compile(root: &Path, globs: &[String], key: &str) -> Result<Gitignore, ErrorReport> {
    let fail = |reason: String| {
        ErrorReport::new(WorkspaceError::ConfigInvalid {
            layer: None,
            key_path: Some(key.to_owned()),
            reason,
        })
    };
    let mut builder = GitignoreBuilder::new(root);
    builder.allow_unclosed_class(false);
    for glob in globs {
        // The slash anchors the glob and keeps `!` and `#` from having a meaning.
        let relative = glob.strip_prefix('/').unwrap_or(glob);
        if relative.trim().is_empty() {
            return Err(fail("a glob must not be empty".to_owned()));
        }
        builder
            .add_line(None, &format!("/{relative}"))
            .map_err(|error| fail(format!("invalid glob `{glob}`: {error}")))?;
    }
    builder.build().map_err(|error| fail(error.to_string()))
}
