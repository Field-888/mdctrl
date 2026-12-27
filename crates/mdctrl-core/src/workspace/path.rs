//! Lexical path checks.

use mdctrl_protocol::DocumentPath;

use super::error::WorkspaceError;
use crate::error::ErrorReport;

/// Checks a path given by a user or another process.
///
/// Rejected paths are reported as `path.rejected`. The input is included only when it cannot
/// reveal a location outside the workspace.
pub fn validate_document_path(path: &str) -> Result<DocumentPath, ErrorReport> {
    DocumentPath::new(path).map_err(|error| {
        ErrorReport::new(WorkspaceError::PathRejected {
            path: is_public(path).then(|| path.to_owned()),
            reason: error.to_string(),
        })
    })
}

fn is_public(path: &str) -> bool {
    let leaves_workspace = path
        .split(['/', '\\'])
        .any(|segment| segment == ".." || segment.contains(':'));
    !path.is_empty()
        && !path.starts_with(['/', '\\', '~'])
        && !leaves_workspace
        && !path.contains(char::is_control)
        && path.len() <= mdctrl_protocol::MAX_PATH_BYTES
}
