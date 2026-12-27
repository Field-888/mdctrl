//! Discovery of the workspace root.

use std::io;
use std::path::{Component, Path, PathBuf};

use mdctrl_core::{ErrorReport, RootMarkers, WorkspaceError};

use super::fs::{Fs, FsKind, probe};

/// Shared configuration, which also marks a root.
pub(crate) const SHARED_CONFIG: &str = "mdctrl.toml";
/// Directory of the local state, which also marks a root.
pub(crate) const LOCAL_DIR: &str = ".mdctrl";
const GIT_DIR: &str = ".git";

/// Finds the nearest marked directory at or above `start`.
///
/// The result is a canonical absolute path, which must never leave the crate.
pub(crate) fn discover_root(fs: &dyn Fs, start: &Path) -> Result<PathBuf, ErrorReport> {
    let start = canonical_directory(fs, start)?;
    let outside_state = start
        .ancestors()
        .filter(|path| {
            path.file_name()
                .is_some_and(|name| is_named(name, LOCAL_DIR))
        })
        .last()
        .and_then(Path::parent);
    for directory in outside_state.unwrap_or(&start).ancestors() {
        let markers = read_markers(fs, directory)?;
        if markers.has_shared_config || markers.has_local_state {
            return Ok(directory.to_path_buf());
        }
    }
    Err(ErrorReport::new(WorkspaceError::NotFound))
}

/// Resolves the directory that an initialization turns into a workspace.
pub(crate) fn resolve_init_root(fs: &dyn Fs, path: &Path) -> Result<PathBuf, ErrorReport> {
    let root = canonical_directory(fs, path)?;
    let is_internal = root
        .components()
        .any(|component| matches!(component, Component::Normal(name) if is_internal_name(name)));
    if is_internal {
        return Err(ErrorReport::new(WorkspaceError::PathRejected {
            path: None,
            reason: "a workspace cannot be created inside an internal directory".to_owned(),
        }));
    }
    Ok(root)
}

/// Reads the markers of one directory.
pub(crate) fn read_markers(fs: &dyn Fs, directory: &Path) -> Result<RootMarkers, ErrorReport> {
    let has_kind = |name: &str, kind| {
        probe(fs, &directory.join(name), true)
            .map(|metadata| metadata.is_some_and(|metadata| metadata.kind == kind))
            .map_err(|_| unchecked(name))
    };
    Ok(RootMarkers {
        has_shared_config: has_kind(SHARED_CONFIG, FsKind::File)?,
        has_local_state: has_kind(LOCAL_DIR, FsKind::Directory)?,
    })
}

/// Name shown to users. Contains no other part of the path.
pub(crate) fn display_name(root: &Path) -> String {
    root.file_name()
        .map_or_else(|| "workspace".into(), |name| name.to_string_lossy())
        .into_owned()
}

/// Returns whether documents must never be read from a directory with this name.
pub(crate) fn is_internal_name(name: &std::ffi::OsStr) -> bool {
    is_named(name, LOCAL_DIR) || is_named(name, GIT_DIR)
}

/// An entry whose existence cannot be checked is not treated as missing.
pub(crate) fn unchecked(name: &str) -> ErrorReport {
    ErrorReport::new(WorkspaceError::StateInvalid {
        reason: format!("`{name}` cannot be checked"),
    })
}

fn is_named(name: &std::ffi::OsStr, expected: &str) -> bool {
    name.eq_ignore_ascii_case(expected)
}

fn canonical_directory(fs: &dyn Fs, path: &Path) -> Result<PathBuf, ErrorReport> {
    let directory = fs
        .canonicalize(path)
        .and_then(|path| match fs.metadata(&path, true)?.kind {
            FsKind::Directory => Ok(path),
            _ => Err(io::ErrorKind::NotADirectory.into()),
        });
    directory.map_err(|_| ErrorReport::new(WorkspaceError::NotFound))
}
