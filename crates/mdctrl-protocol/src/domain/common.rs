//! Values shared by several domains.

use serde::{Deserialize, Serialize};

/// Whether recorded history covers the current document state.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HistoryState {
    /// History is up to date.
    Synced,
    /// Some observations are not recorded yet.
    Lagged,
}

/// Resolved kind of a link.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LinkKind {
    /// Another document in the workspace.
    Document,
    /// A non-document file in the workspace.
    Resource,
    /// A target outside the workspace.
    External,
    /// A target that could not be resolved.
    Unresolved,
}

/// Severity of a diagnostic.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Severity {
    /// Needs correction.
    Error,
    /// Likely a problem.
    Warning,
    /// Informational.
    Info,
}
