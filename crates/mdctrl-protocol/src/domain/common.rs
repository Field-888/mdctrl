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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shared_enums_use_snake_case_wire_names() {
        let cases = [
            (
                serde_json::to_string(&HistoryState::Synced).unwrap(),
                "synced",
            ),
            (
                serde_json::to_string(&HistoryState::Lagged).unwrap(),
                "lagged",
            ),
            (
                serde_json::to_string(&LinkKind::Document).unwrap(),
                "document",
            ),
            (
                serde_json::to_string(&LinkKind::Resource).unwrap(),
                "resource",
            ),
            (
                serde_json::to_string(&LinkKind::External).unwrap(),
                "external",
            ),
            (
                serde_json::to_string(&LinkKind::Unresolved).unwrap(),
                "unresolved",
            ),
            (serde_json::to_string(&Severity::Error).unwrap(), "error"),
            (
                serde_json::to_string(&Severity::Warning).unwrap(),
                "warning",
            ),
            (serde_json::to_string(&Severity::Info).unwrap(), "info"),
        ];
        for (encoded, wire) in cases {
            assert_eq!(encoded, format!("\"{wire}\""));
        }
        assert!(serde_json::from_str::<HistoryState>("\"future\"").is_err());
        assert!(serde_json::from_str::<LinkKind>("\"future\"").is_err());
        assert!(serde_json::from_str::<Severity>("\"future\"").is_err());
    }
}
