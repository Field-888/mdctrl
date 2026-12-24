//! Stable recoverable parse diagnostics.

use crate::error::Severity;
use crate::source::ByteSpan;

use super::ParseDiagnostic;

/// Recoverable parse issue kinds.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum ParseIssue {
    UnsupportedSyntax,
    ExtensionDisabled,
    LineTooLong,
    DeepNesting,
    DuplicateLinkReferenceDefinition,
    DuplicateFootnoteDefinition,
    MissingLinkReference,
    MissingFootnoteDefinition,
    InvalidCallout,
    InvalidWikiLink,
    InvalidMath,
    InvalidFrontmatter,
}

impl ParseIssue {
    /// Stable diagnostic code.
    pub(super) const fn code(self) -> &'static str {
        match self {
            Self::UnsupportedSyntax => "parse.unsupported_syntax",
            Self::ExtensionDisabled => "parse.extension_disabled",
            Self::LineTooLong => "parse.line_too_long",
            Self::DeepNesting => "parse.deep_nesting",
            Self::DuplicateLinkReferenceDefinition => "parse.duplicate_link_reference_definition",
            Self::DuplicateFootnoteDefinition => "parse.duplicate_footnote_definition",
            Self::MissingLinkReference => "parse.missing_link_reference",
            Self::MissingFootnoteDefinition => "parse.missing_footnote_definition",
            Self::InvalidCallout => "parse.invalid_callout",
            Self::InvalidWikiLink => "parse.invalid_wikilink",
            Self::InvalidMath => "parse.invalid_math",
            Self::InvalidFrontmatter => "parse.invalid_frontmatter",
        }
    }

    /// English diagnostic message.
    pub(super) const fn message(self) -> &'static str {
        match self {
            Self::UnsupportedSyntax => "unsupported Markdown syntax is kept as text",
            Self::ExtensionDisabled => {
                "Markdown extension syntax is disabled and is kept as ordinary text"
            }
            Self::LineTooLong => "line exceeds the 64 KiB parse warning threshold",
            Self::DeepNesting => "nesting depth exceeds the parse warning threshold of 64",
            Self::DuplicateLinkReferenceDefinition => {
                "duplicate link reference definition; the first definition is used"
            }
            Self::DuplicateFootnoteDefinition => {
                "duplicate footnote definition; the first definition is used"
            }
            Self::MissingLinkReference => "link reference has no matching definition",
            Self::MissingFootnoteDefinition => "footnote reference has no matching definition",
            Self::InvalidCallout => "invalid callout syntax; kept as ordinary quote text",
            Self::InvalidWikiLink => "invalid wiki link syntax; kept as ordinary text",
            Self::InvalidMath => "invalid math delimiter; kept as ordinary text",
            Self::InvalidFrontmatter => {
                "invalid front matter delimiter or format marker; kept as ordinary text"
            }
        }
    }

    /// Diagnostic severity.
    pub(super) const fn severity(self) -> Severity {
        match self {
            Self::UnsupportedSyntax
            | Self::ExtensionDisabled
            | Self::LineTooLong
            | Self::DeepNesting
            | Self::DuplicateLinkReferenceDefinition
            | Self::DuplicateFootnoteDefinition
            | Self::MissingLinkReference
            | Self::MissingFootnoteDefinition
            | Self::InvalidCallout
            | Self::InvalidWikiLink
            | Self::InvalidMath
            | Self::InvalidFrontmatter => Severity::Warning,
        }
    }
}

/// Builds a recoverable parse diagnostic.
pub(super) fn diagnostic(issue: ParseIssue, span: Option<ByteSpan>) -> ParseDiagnostic {
    ParseDiagnostic {
        code: issue.code().to_owned(),
        severity: issue.severity(),
        message: issue.message().to_owned(),
        span,
    }
}
