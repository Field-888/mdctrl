//! Rules that decide which files are documents.
//!
//! Enumeration and single lookups run the same walk, so a file is listed exactly when it can be
//! opened by its path.

use std::collections::BTreeSet;
use std::ffi::OsStr;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use ignore::gitignore::{Gitignore, GitignoreBuilder};
use ignore::{DirEntry, Walk, WalkBuilder};
use mdctrl_core::{EffectiveConfig, ErrorReport, WorkspaceError};
use mdctrl_protocol::{CoverageReason, DocumentPath};

use super::fs::{Fs, FsKind, RealFs, probe};
use super::git_rules::{GitRules, GitScope, RuleCache};
use super::root::{LOCAL_DIR, SHARED_CONFIG, is_internal_name};
use super::watch::WatchScan;

/// Rules of one configuration.
#[derive(Clone, Debug)]
pub(crate) struct ScanRules {
    include: Gitignore,
    exclude: Gitignore,
    include_ignored: bool,
    pub follow_symlinks: bool,
    git_rules: Arc<RuleCache>,
}

/// Entry that the walk left out for a reason other than the rules.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) enum Refused {
    /// A link that leads out of the workspace, into an internal directory or to nothing.
    Link,
    /// A directory that was not entered, because something about it could not be checked.
    Gap(PathBuf, CoverageReason),
    /// A directory that was entered, although some of its Git rules are not known. The root stands
    /// for the rules of the whole workspace.
    Rules(PathBuf),
}

/// Refused entries, filled while the walk runs.
pub(crate) type RefusedEntries = Arc<Mutex<Vec<Refused>>>;

impl ScanRules {
    /// Compiles the rules. An invalid glob is a configuration error.
    pub(crate) fn new(root: &Path, config: &EffectiveConfig) -> Result<Self, ErrorReport> {
        Ok(Self {
            include: compile(root, &config.workspace.include, "workspace.include")?,
            exclude: compile(root, &config.workspace.exclude, "workspace.exclude")?,
            include_ignored: config.index.include_ignored,
            follow_symlinks: config.workspace.follow_symlinks,
            git_rules: Arc::default(),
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
    /// Every directory that the walk enters is watched, if there is a `watch`.
    ///
    /// The walk applies the Git rules, `exclude` for directories, internal directories, nested
    /// workspaces and links. The caller checks the files.
    pub(super) fn walk(
        &self,
        root: &Path,
        only: Option<&BTreeSet<DocumentPath>>,
        refused: &RefusedEntries,
        watch: Option<&Arc<WatchScan>>,
    ) -> Walk {
        let scope = self.scope(root);
        if scope.state() != GitRules::Usable {
            lock(refused).push(Refused::Rules(root.to_path_buf()));
        }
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
            scope: Mutex::new(scope),
            follow_symlinks: self.follow_symlinks,
            refused: Arc::clone(refused),
            watch: watch.cloned(),
        };
        WalkBuilder::new(root)
            // The filter applies the Git rules, so the walk opens no rule file.
            .standard_filters(false)
            .follow_links(self.follow_symlinks)
            .sort_by_file_name(Ord::cmp)
            .filter_entry(move |entry| filter.accepts(entry))
            .build()
    }

    /// Decides about a single path as the walk does, without reading any directory.
    ///
    /// Links, nested workspaces and the names of the files are checked by the boundary check.
    pub(super) fn lists(&self, root: &Path, path: &DocumentPath) -> Result<bool, CoverageReason> {
        let file = root.join(path.as_str());
        if !self.is_document(&file) {
            return Ok(false);
        }
        let mut scope = self.scope(root);
        let mut directory = root.to_path_buf();
        let mut segments = path.segments().peekable();
        while let Some(segment) = segments.next()
            && segments.peek().is_some()
        {
            directory.push(segment);
            if self.exclude.matched(&directory, true).is_ignore()
                || scope.is_ignored(&directory, true)
            {
                return Ok(false);
            }
            if scope.enter(&directory) == GitRules::Blocking {
                return Err(CoverageReason::RuleUnavailable);
            }
        }
        Ok(!scope.is_ignored(&file, false))
    }

    /// Returns whether the rules let the walk enter a directory below the root.
    pub(super) fn may_enter(&self, root: &Path, directory: &Path) -> bool {
        let Ok(relative) = directory.strip_prefix(root) else {
            return false;
        };
        let mut scope = self.scope(root);
        let mut current = root.to_path_buf();
        relative.iter().all(|segment| {
            current.push(segment);
            let is_left_out = self.exclude.matched(&current, true).is_ignore()
                || scope.is_ignored(&current, true);
            // A directory whose rules block it is a gap, which the scan has to report.
            scope.enter(&current);
            !is_left_out
        })
    }

    /// Returns whether Git ignores the workspace as a whole, so that it has no documents.
    pub(super) fn is_root_ignored(&self, root: &Path) -> bool {
        self.scope(root).is_root_ignored()
    }

    /// Reads all rule files again when they are needed next.
    pub(super) fn forget_git_rules(&self) {
        self.git_rules.clear();
    }

    fn scope(&self, root: &Path) -> GitScope {
        GitScope::new(&self.git_rules, root, !self.include_ignored)
    }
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
    scope: Mutex<GitScope>,
    follow_symlinks: bool,
    refused: RefusedEntries,
    watch: Option<Arc<WatchScan>>,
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
        let is_directory = entry.file_type().is_some_and(|kind| kind.is_dir());
        if lock(&self.scope).is_ignored(path, is_directory) {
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
        if !is_directory {
            return true;
        }
        if self.exclude.matched(path, true).is_ignore() {
            return false;
        }
        let gap = match is_nested_root(&RealFs, path) {
            Ok(true) => {
                // Its files become documents when the markers are gone.
                self.enter(path);
                return false;
            }
            Ok(false) => match lock(&self.scope).enter(path) {
                GitRules::Usable => return self.enter(path),
                GitRules::Unreadable => {
                    self.refuse(Refused::Rules(path.to_path_buf()));
                    return self.enter(path);
                }
                GitRules::Blocking => CoverageReason::RuleUnavailable,
            },
            Err(error) => gap_reason(&error),
        };
        self.refuse(Refused::Gap(path.to_path_buf(), gap));
        false
    }

    /// Watches a directory. Always `true`.
    fn enter(&self, directory: &Path) -> bool {
        if let Some(watch) = &self.watch {
            watch.enter(directory);
        }
        true
    }

    fn refuse(&self, entry: Refused) {
        lock(&self.refused).push(entry);
    }
}

/// The protected values stay consistent even if a holder panicked.
fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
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
