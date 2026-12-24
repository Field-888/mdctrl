//! Lexical path validation and `--path` prefix normalization.

use mdctrl_protocol::DocumentPath;
use mdctrl_protocol::validate::validate_path_prefix;

use crate::error::{CliFailure, path_rejected};

/// Normalizes a `--path` prefix without changing its final meaning.
///
/// Returns `Ok(None)` for an omitted or workspace-wide prefix, and a
/// `path.rejected` failure for a malformed prefix.
pub(crate) fn normalize_prefix(input: &str) -> Result<Option<String>, CliFailure> {
    let mut value = input;
    while let Some(rest) = value.strip_prefix("./") {
        value = rest;
    }
    if value.is_empty() || value == "." {
        return Ok(None);
    }
    if value.contains('\\') {
        return Err(CliFailure::from_error(path_rejected(
            "path prefix must not contain backslashes",
        )));
    }
    validate_path_prefix(value)
        .map_err(|_| CliFailure::from_error(path_rejected("path prefix is invalid")))?;
    Ok(Some(value.to_owned()))
}

/// Validates the document path of `open` lexically.
pub(crate) fn document_path(input: &str) -> Result<DocumentPath, CliFailure> {
    DocumentPath::new(input)
        .map_err(|_| CliFailure::from_error(path_rejected("document path is invalid")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn workspace_wide_prefixes_become_none() {
        for input in ["", ".", "./", "./."] {
            assert_eq!(normalize_prefix(input).unwrap(), None, "{input:?}");
        }
    }

    #[test]
    fn leading_dot_slash_is_removed_but_trailing_slash_is_kept() {
        assert_eq!(normalize_prefix("./docs").unwrap(), Some("docs".to_owned()));
        assert_eq!(
            normalize_prefix("./docs/").unwrap(),
            Some("docs/".to_owned())
        );
        assert_eq!(
            normalize_prefix("docs/MVP1/des").unwrap(),
            Some("docs/MVP1/des".to_owned())
        );
    }

    #[test]
    fn invalid_prefixes_are_rejected() {
        for input in ["/docs", "../docs", "docs//a", "docs\\a"] {
            let error = normalize_prefix(input).unwrap_err();
            assert_eq!(error.exit_code(), 3, "{input:?}");
            assert_eq!(error.error_info().unwrap().code.as_ref(), "path.rejected");
        }
    }

    #[test]
    fn document_paths_use_protocol_validation() {
        assert_eq!(document_path("docs/a.md").unwrap().as_str(), "docs/a.md");
        for input in ["/abs.md", "../a.md", "docs//a.md", ".mdctrl/a.md", ""] {
            let error = document_path(input).unwrap_err();
            assert_eq!(error.exit_code(), 3, "{input:?}");
            assert_eq!(error.error_info().unwrap().code.as_ref(), "path.rejected");
        }
    }
}
