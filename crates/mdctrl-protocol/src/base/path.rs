//! Workspace-relative document paths.

use std::borrow::Borrow;
use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Serialize};

use crate::error::{LimitKind, ValidationError, always_valid};

/// Longest accepted document path, in bytes.
pub const MAX_PATH_BYTES: usize = 4096;

/// Workspace-relative UTF-8 path separated by `/`.
///
/// Only lexical rules are enforced here. Symbolic links, real paths and existence are checked by
/// the server.
#[derive(Clone, Debug, Eq, PartialEq, Ord, PartialOrd, Hash, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct DocumentPath(String);

impl DocumentPath {
    /// Validates and wraps `value`.
    pub fn new(value: impl Into<String>) -> Result<Self, ValidationError> {
        let value = value.into();
        check(&value)?;
        Ok(Self(value))
    }

    /// Returns the path as text.
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// Iterates over the path segments.
    pub fn segments(&self) -> impl Iterator<Item = &str> + '_ {
        self.0.split('/')
    }

    /// Returns the parent directory, or `None` at the workspace root.
    pub fn parent(&self) -> Option<Self> {
        self.0
            .rsplit_once('/')
            .map(|(parent, _)| Self(parent.to_owned()))
    }

    /// Returns the last segment.
    pub fn file_name(&self) -> &str {
        self.0.rsplit_once('/').map_or(&self.0, |(_, name)| name)
    }
}

fn check(value: &str) -> Result<(), ValidationError> {
    if value.len() > MAX_PATH_BYTES {
        return Err(ValidationError::LimitExceeded {
            kind: LimitKind::PathBytes,
        });
    }
    let bytes = value.as_bytes();
    let has_drive = bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':';
    if has_drive || value.contains('\\') {
        return Err(ValidationError::invalid(
            "document path must be relative to the workspace",
        ));
    }
    if value.starts_with('/') {
        return Err(ValidationError::invalid(
            "document path must be relative to the workspace",
        ));
    }
    if value.contains('\0') {
        return Err(ValidationError::invalid(
            "document path must not contain NUL",
        ));
    }
    for segment in value.split('/') {
        if matches!(segment, "" | "." | "..") {
            return Err(ValidationError::invalid(
                "document path must not contain empty, `.` or `..` segments",
            ));
        }
        if segment.eq_ignore_ascii_case(".mdctrl") || segment.eq_ignore_ascii_case(".git") {
            return Err(ValidationError::invalid(
                "document path must not enter an internal directory",
            ));
        }
    }
    Ok(())
}

impl TryFrom<String> for DocumentPath {
    type Error = ValidationError;

    fn try_from(value: String) -> Result<Self, Self::Error> {
        Self::new(value)
    }
}

impl FromStr for DocumentPath {
    type Err = ValidationError;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        Self::new(value)
    }
}

impl From<DocumentPath> for String {
    fn from(value: DocumentPath) -> Self {
        value.0
    }
}

impl fmt::Display for DocumentPath {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.0)
    }
}

impl AsRef<str> for DocumentPath {
    fn as_ref(&self) -> &str {
        &self.0
    }
}

impl Borrow<str> for DocumentPath {
    fn borrow(&self) -> &str {
        &self.0
    }
}

always_valid!(DocumentPath);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_relative_paths_and_exposes_parts() {
        let path = DocumentPath::new("docs/设计/读我.md").unwrap();
        assert_eq!(path.segments().count(), 3);
        assert_eq!(path.file_name(), "读我.md");
        assert_eq!(path.parent().unwrap().as_str(), "docs/设计");
        assert!(DocumentPath::new("a.md").unwrap().parent().is_none());
    }

    #[test]
    fn preserves_non_nul_control_characters_for_k06() {
        let raw = "docs/a\u{1b}b\u{07}c\u{7f}d\u{9b}e\u{202e}f\u{2066}g\rh\ni\u{2028}j\tk👨‍👩‍👧‍👦.md";
        let path = DocumentPath::new(raw).unwrap();
        let encoded = serde_json::to_string(&path).unwrap();
        let decoded: DocumentPath = serde_json::from_str(&encoded).unwrap();
        assert_eq!(decoded, path);
        assert_eq!(decoded.as_str(), raw);
        assert!(DocumentPath::new("a\u{0}b").is_err());
    }

    #[test]
    fn rejects_paths_outside_the_workspace() {
        for invalid in [
            "",
            "/a",
            "a//b",
            "a/",
            "./a",
            "a/../b",
            "C:/a",
            "c:a",
            "\\\\host\\a",
            "..\\private\\a.md",
            "\\abs\\a.md",
            "a\\..\\b",
            "a\\b",
            "a\0b",
            ".git/config",
            "a/.MDCTRL/x",
        ] {
            assert!(DocumentPath::new(invalid).is_err(), "{invalid:?}");
        }
        assert_eq!(
            DocumentPath::new("a".repeat(MAX_PATH_BYTES + 1)),
            Err(ValidationError::LimitExceeded {
                kind: LimitKind::PathBytes
            })
        );
        assert!(DocumentPath::new("a".repeat(MAX_PATH_BYTES)).is_ok());
        assert!(
            serde_json::from_str::<DocumentPath>(r#""a/../b""#).is_err(),
            "serde must use the same lexical validation"
        );
        assert_eq!(
            serde_json::from_str::<DocumentPath>(r#""docs/指南.md""#)
                .unwrap()
                .as_str(),
            "docs/指南.md"
        );
    }
}
