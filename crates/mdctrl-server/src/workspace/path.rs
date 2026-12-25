//! Checks that keep every access inside the workspace.

use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsString;
use std::io;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;

use mdctrl_core::{DocumentError, ErrorReport, WorkspaceError};
use mdctrl_protocol::{CoverageReason, DocumentPath};

use super::anchor::Anchor;
use super::fs::{Fs, FsEntry, FsKind, current_metadata};
use super::rules::{ScanRules, gap_reason, is_nested_root, leads_inside};
use super::scan::{find_listed, walk_to};

/// Access to the files of an opened workspace.
#[derive(Clone)]
pub(crate) struct WorkspaceHandle {
    pub(super) fs: Arc<dyn Fs>,
    /// Canonical absolute path. Never leaves the crate.
    pub(super) root: PathBuf,
    anchor: Anchor,
    pub(super) rules: Arc<ScanRules>,
}

/// Path that passed the boundary check.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct ResolvedPath {
    pub(super) document: DocumentPath,
    /// Location with every link resolved.
    pub(super) real: PathBuf,
}

/// Why a path was not resolved.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum Refusal {
    /// The path must not be accessed.
    Rejected(&'static str),
    NotFound,
    /// The answer is not known, because a directory cannot be read.
    Unknown(CoverageReason),
}

/// What a directory listing says about a path.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Presence {
    Exists,
    Missing,
    Unknown(CoverageReason),
}

impl WorkspaceHandle {
    pub(crate) fn new(fs: Arc<dyn Fs>, anchor: Anchor, rules: ScanRules) -> Self {
        Self {
            fs,
            root: anchor.root().to_path_buf(),
            anchor,
            rules: Arc::new(rules),
        }
    }

    /// Access to the same directory with other rules.
    pub(super) fn with_rules(&self, rules: ScanRules) -> Self {
        Self {
            rules: Arc::new(rules),
            ..self.clone()
        }
    }

    /// Checks a path from a request. Only a path of the document list passes.
    #[cfg_attr(
        not(test),
        expect(
            dead_code,
            reason = "every request reads its document, which checks more"
        )
    )]
    pub(crate) fn resolve(&self, path: &DocumentPath) -> Result<ResolvedPath, ErrorReport> {
        let resolved = self.resolve_here(path);
        // Asked at the end, because nothing that was found in another directory counts.
        if self.is_root_available() {
            resolved
        } else {
            Err(ErrorReport::new(DocumentError::StateUnknown {
                path: path.clone(),
            }))
        }
    }

    fn resolve_here(&self, path: &DocumentPath) -> Result<ResolvedPath, ErrorReport> {
        let not_found = || ErrorReport::new(DocumentError::NotFound { path: path.clone() });
        let unknown = || ErrorReport::new(DocumentError::StateUnknown { path: path.clone() });
        let resolved = self.check_boundary(path).map_err(|refusal| match refusal {
            Refusal::Rejected(reason) => ErrorReport::new(WorkspaceError::PathRejected {
                path: Some(path.to_string()),
                reason: reason.to_owned(),
            }),
            Refusal::NotFound => not_found(),
            Refusal::Unknown(_) => unknown(),
        })?;
        // The list leaves out files with further names. Reading refuses them, and so does this.
        match current_metadata(self.fs.as_ref(), &resolved.real, false) {
            Ok(found) if found.links == Some(1) => {}
            Ok(found) if found.links == Some(0) => return Err(unknown()),
            Ok(_) => {
                return Err(ErrorReport::new(WorkspaceError::PathRejected {
                    path: Some(path.to_string()),
                    reason: "the file has several names".to_owned(),
                }));
            }
            Err(error) => {
                return Err(match refusal(error) {
                    Refusal::NotFound => not_found(),
                    Refusal::Rejected(_) | Refusal::Unknown(_) => unknown(),
                });
            }
        }
        // The walk compares names byte by byte, so another spelling that the file system accepts
        // does not become a second identity of the same document.
        match find_listed(self, &BTreeSet::from([path.clone()])) {
            Some(listed) if listed.contains(path) => Ok(resolved),
            Some(_) => Err(not_found()),
            None => Err(unknown()),
        }
    }

    /// Returns those of the paths that lead to documents, also when no scan has met them yet.
    pub(crate) fn existing_documents(
        &self,
        paths: &BTreeSet<DocumentPath>,
    ) -> BTreeSet<DocumentPath> {
        if paths.is_empty() {
            return BTreeSet::new();
        }
        let (listed, _) = walk_to(self, paths);
        // Asked at the end, because nothing that was found in another directory counts.
        if self.is_root_available() {
            listed
        } else {
            BTreeSet::new()
        }
    }

    /// Returns whether a path leads to a file that may be accessed. The file is not opened.
    ///
    /// The scan rules do not matter, because they are about documents only.
    pub(crate) fn has_file(&self, path: &DocumentPath) -> bool {
        let Ok(resolved) = self.check_boundary(path) else {
            return false;
        };
        let found = current_metadata(self.fs.as_ref(), &resolved.real, false);
        // Another name of the file may lie outside of the workspace.
        found.is_ok_and(|found| found.kind == FsKind::File && found.links == Some(1))
            // Nothing counts that was found while the way to the file changed.
            && self.check_boundary(path).as_ref() == Ok(&resolved)
            && self.is_root_available()
    }

    /// Checks that a path stays inside the workspace on the way to its real location.
    pub(super) fn check_boundary(&self, path: &DocumentPath) -> Result<ResolvedPath, Refusal> {
        if cfg!(windows) && path.segments().any(is_reserved_on_windows) {
            return Err(Refusal::Rejected("the name has a special meaning"));
        }
        let mut current = self.root.clone();
        let mut has_link = false;
        let mut segments = path.segments().peekable();
        while let Some(segment) = segments.next() {
            current.push(segment);
            let kind = self.fs.metadata(&current, false).map_err(refusal)?.kind;
            match kind {
                FsKind::Link if !self.rules.follow_symlinks => {
                    return Err(Refusal::Rejected("the path contains a symbolic link"));
                }
                FsKind::Link => has_link = true,
                FsKind::Directory if segments.peek().is_some() => {}
                FsKind::File if segments.peek().is_none() => {}
                FsKind::Directory | FsKind::File => return Err(Refusal::NotFound),
                FsKind::Other => return Err(Refusal::Rejected("the path is not a regular file")),
            }
            if kind == FsKind::Directory {
                match is_nested_root(self.fs.as_ref(), &current) {
                    Ok(false) => {}
                    Ok(true) => {
                        return Err(Refusal::Rejected("the path is in another workspace"));
                    }
                    Err(error) => return Err(Refusal::Unknown(gap_reason(&error))),
                }
            }
        }
        let real = self.fs.canonicalize(&current).map_err(refusal)?;
        let is_inside = if has_link {
            leads_inside(self.fs.as_ref(), &self.root, &current).map_err(refusal)?
        } else {
            real == current
        };
        if !is_inside {
            return Err(Refusal::Rejected("the path leaves the workspace"));
        }
        Ok(ResolvedPath {
            document: path.clone(),
            real,
        })
    }

    /// Returns whether the root is still the directory that was opened.
    ///
    /// A deleted root and an empty mount point look like a workspace without documents. Without
    /// this check every document would be reported as deleted.
    pub(crate) fn is_root_available(&self) -> bool {
        self.anchor.check_root(self.fs.as_ref()).is_ok()
    }
}

/// Entries of one directory, or why it could not be read.
type Listed = Rc<Result<BTreeMap<OsString, FsKind>, io::ErrorKind>>;

/// Looks up names in directory listings and reads every directory at most once.
///
/// Metadata cannot prove that a file was deleted. On a file system that ignores case the old name
/// of a renamed file still leads to it.
pub(crate) struct Listings<'a> {
    workspace: &'a WorkspaceHandle,
    directories: BTreeMap<PathBuf, Listed>,
}

impl<'a> Listings<'a> {
    pub(crate) fn new(workspace: &'a WorkspaceHandle) -> Self {
        Self {
            workspace,
            directories: BTreeMap::new(),
        }
    }

    /// Decides whether a document still exists.
    ///
    /// The search starts at the root, so it ends at the nearest directory that exists.
    pub(crate) fn presence(&mut self, path: &DocumentPath) -> Presence {
        if !self.workspace.is_root_available() {
            return Presence::Unknown(CoverageReason::ReadFailed);
        }
        let mut directory = self.workspace.root.clone();
        let mut segments = path.segments().peekable();
        while let Some(segment) = segments.next() {
            let kind = match self.list(&directory).as_ref() {
                Ok(entries) => entries.get(segment.as_ref() as &std::ffi::OsStr).copied(),
                Err(io::ErrorKind::PermissionDenied) => {
                    return Presence::Unknown(CoverageReason::PermissionDenied);
                }
                Err(_) => return Presence::Unknown(CoverageReason::ReadFailed),
            };
            match (kind, segments.peek().is_some()) {
                (None, _) => return Presence::Missing,
                (Some(FsKind::Link), _) | (Some(FsKind::File), false) => return Presence::Exists,
                (Some(FsKind::Directory), true) => directory.push(segment),
                (Some(_), _) => return Presence::Missing,
            }
        }
        Presence::Missing
    }

    fn list(&mut self, directory: &Path) -> Listed {
        if let Some(entries) = self.directories.get(directory) {
            return Rc::clone(entries);
        }
        let entries = self.workspace.fs.read_dir(directory);
        let entries = entries.map_err(|error| error.kind()).map(|entries| {
            let named = |entry: FsEntry| (entry.name, entry.kind);
            entries.into_iter().map(named).collect()
        });
        let entries = Rc::new(entries);
        self.directories
            .insert(directory.to_path_buf(), Rc::clone(&entries));
        entries
    }
}

/// Classifies a failure to look at a path.
pub(super) fn refusal(error: io::Error) -> Refusal {
    match error.kind() {
        io::ErrorKind::NotFound | io::ErrorKind::NotADirectory => Refusal::NotFound,
        _ => Refusal::Unknown(gap_reason(&error)),
    }
}

/// Names that Windows maps to streams, devices or other files.
fn is_reserved_on_windows(segment: &str) -> bool {
    let stem = segment.split('.').next().unwrap_or(segment).trim_end();
    let is_numbered = |prefix: &str| {
        let head = stem
            .get(..3)
            .is_some_and(|head| head.eq_ignore_ascii_case(prefix));
        let mut tail = stem.get(3..).unwrap_or_default().chars();
        head && matches!(
            (tail.next(), tail.next()),
            (Some('0'..='9' | '\u{b9}' | '\u{b2}' | '\u{b3}'), None)
        )
    };
    let is_device = ["CON", "PRN", "AUX", "NUL", "CONIN$", "CONOUT$"]
        .iter()
        .any(|device| stem.eq_ignore_ascii_case(device));
    segment.contains([':', '\\'])
        || segment.ends_with(['.', ' '])
        || is_device
        || is_numbered("COM")
        || is_numbered("LPT")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn windows_names_with_a_special_meaning_are_recognized() {
        for name in [
            "a.md:stream",
            "a\\b.md",
            "a.md.",
            "a.md ",
            "nul",
            "NUL.md",
            "Con",
            "aux.tar.md",
            "com1.md",
            "LPT9",
            "com\u{b2}.md",
            "CONIN$",
        ] {
            assert!(is_reserved_on_windows(name), "{name}");
        }
        for name in [
            "a.md",
            "console.md",
            "com.md",
            "com10.md",
            "中文.md",
            ".md",
            "null",
            "é1.md",
        ] {
            assert!(!is_reserved_on_windows(name), "{name}");
        }
    }
}
