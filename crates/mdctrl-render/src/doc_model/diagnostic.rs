//! Stable recoverable diagnostics produced while building the document model.

use crate::error::Severity;
use crate::source::ByteSpan;

use super::DocDiagnostic;

/// Code for invalid or unsupported front matter and metadata fields.
pub(crate) const METADATA_INVALID: &str = "doc_model.metadata_invalid";
/// Code for a heading anchor collision.
pub(crate) const DUPLICATE_ANCHOR: &str = "doc_model.duplicate_anchor";
/// Code for a media node that cannot be classified.
#[allow(dead_code)]
pub(crate) const MEDIA_UNSUPPORTED: &str = "doc_model.media_unsupported";

/// Builds a metadata diagnostic.
pub(crate) fn metadata_invalid(
    message: impl Into<String>,
    span: Option<ByteSpan>,
) -> DocDiagnostic {
    DocDiagnostic {
        code: METADATA_INVALID.to_owned(),
        severity: Severity::Warning,
        message: message.into(),
        span,
        related: Vec::new(),
    }
}

/// Builds a duplicate anchor diagnostic.
pub(crate) fn duplicate_anchor(
    message: impl Into<String>,
    span: Option<ByteSpan>,
) -> DocDiagnostic {
    DocDiagnostic {
        code: DUPLICATE_ANCHOR.to_owned(),
        severity: Severity::Warning,
        message: message.into(),
        span,
        related: Vec::new(),
    }
}

/// Builds an unsupported media diagnostic.
#[allow(dead_code)]
pub(crate) fn media_unsupported(
    message: impl Into<String>,
    span: Option<ByteSpan>,
) -> DocDiagnostic {
    DocDiagnostic {
        code: MEDIA_UNSUPPORTED.to_owned(),
        severity: Severity::Warning,
        message: message.into(),
        span,
        related: Vec::new(),
    }
}
