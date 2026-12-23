//! Semantic view of a document.

use serde::{Deserialize, Serialize};

use super::common::{LinkKind, Severity};
use crate::base::{DocumentPath, DocumentVersion, SourceSpan, Viewport};
use crate::error::always_valid;
use crate::ids::{AnchorId, BlockId, ErrorCode, ResourceId, StyleToken};

/// Visible part of a document layout.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct View {
    /// Document path.
    pub document: DocumentPath,
    /// Version of the document.
    pub version: DocumentVersion,
    /// Part that was returned. May differ from the requested one.
    pub viewport: Viewport,
    /// Number of lines in the whole layout.
    pub total_lines: u32,
    /// Lines of the viewport.
    pub lines: Vec<ViewLine>,
    /// Media of the viewport. Empty in MVP1.
    pub media: Vec<MediaDescriptor>,
    /// Diagnostics that belong to the viewport.
    pub diagnostics: Vec<ViewDiagnostic>,
}

/// Kind of a view line.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LineKind {
    /// Text, including blank lines.
    Text,
    /// Code.
    Code,
    /// Table row.
    TableRow,
    /// Thematic break.
    Rule,
    /// Reserved media row. Not produced in MVP1.
    Media,
}

/// One layout line.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct ViewLine {
    /// Block the line belongs to.
    pub block_id: BlockId,
    /// Line kind.
    pub kind: LineKind,
    /// Width in terminal cells.
    pub display_width: u32,
    /// Source range.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_span: Option<SourceSpan>,
    /// Media shown on the line. Absent in MVP1.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub media_id: Option<ResourceId>,
    /// Styled text.
    pub spans: Vec<Span>,
}

/// Styled text inside a line.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct Span {
    /// Text to show.
    pub text: String,
    /// Semantic style role.
    pub style_token: StyleToken,
    /// Emphasis.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub emphasis: Option<bool>,
    /// Strong emphasis.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub strong: Option<bool>,
    /// Strikethrough.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub strikethrough: Option<bool>,
    /// Inline code.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub code: Option<bool>,
    /// Width in terminal cells.
    pub display_width: u32,
    /// Source range.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_span: Option<SourceSpan>,
    /// Anchor defined here.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub anchor: Option<AnchorId>,
    /// Link target.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub link: Option<ViewLink>,
}

/// Link target of a span.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct ViewLink {
    /// Target as written in the source.
    pub target: String,
    /// Resolved kind.
    pub kind: LinkKind,
    /// Anchor inside the target.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub anchor: Option<AnchorId>,
    /// Target path inside the workspace.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resolved_path: Option<DocumentPath>,
}

/// Diagnostic shown with a view.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct ViewDiagnostic {
    /// Severity.
    pub severity: Severity,
    /// Stable code.
    pub code: ErrorCode,
    /// English message.
    pub message: String,
    /// Source range.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_span: Option<SourceSpan>,
    /// Related source ranges.
    pub related: Vec<SourceSpan>,
}

/// Media referenced by a view.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct MediaDescriptor {
    /// Resource identifier.
    pub id: ResourceId,
    /// Media kind.
    pub kind: MediaKind,
    /// Resource state.
    pub state: MediaState,
    /// Alternative text.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub alt: Option<String>,
    /// Cells reserved in the layout.
    pub reserved: MediaExtent,
    /// Cells the resource needs.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub actual: Option<MediaExtent>,
    /// Text shown instead of the resource.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fallback: Option<MediaFallback>,
}

/// Kind of media.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MediaKind {
    /// Mathematical formula.
    Formula,
    /// Mermaid diagram.
    Mermaid,
    /// Image.
    Image,
}

/// State of a media resource.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MediaState {
    /// Being produced.
    Pending,
    /// Available.
    Ready,
    /// Could not be produced.
    Failed,
}

/// Size in terminal cells.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash, Serialize, Deserialize)]
pub struct MediaExtent {
    /// Columns.
    pub columns: u32,
    /// Rows.
    pub rows: u32,
}

/// Text shown instead of a media resource.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MediaFallback {
    /// Plain text.
    Text(String),
    /// Media source code.
    Source(String),
}

always_valid!(
    View,
    ViewLine,
    Span,
    ViewLink,
    ViewDiagnostic,
    MediaDescriptor,
    MediaExtent,
    MediaFallback,
);

/// Known style tokens.
pub mod tokens {
    use crate::ids::{StyleToken, string_constants};

    string_constants! {
        StyleToken;
        /// Body text. Also the fallback for unknown tokens.
        TEXT = "text",
        /// Less important text.
        MUTED = "muted",
        /// Accent.
        ACCENT = "accent",
        /// Link text.
        LINK = "link",
        /// Code.
        CODE = "code",
        /// Level 1 heading.
        HEADING1 = "heading1",
        /// Level 2 heading.
        HEADING2 = "heading2",
        /// Level 3 heading.
        HEADING3 = "heading3",
        /// Level 4 heading.
        HEADING4 = "heading4",
        /// Level 5 heading.
        HEADING5 = "heading5",
        /// Level 6 heading.
        HEADING6 = "heading6",
        /// Block quote.
        QUOTE = "quote",
        /// Table header.
        TABLE_HEADER = "table_header",
        /// List marker.
        MARKER = "marker",
        /// Success.
        SUCCESS = "success",
        /// Warning.
        WARNING = "warning",
        /// Danger.
        DANGER = "danger",
        /// Diagnostic with error severity.
        DIAGNOSTIC_ERROR = "diagnostic_error",
        /// Diagnostic with warning severity.
        DIAGNOSTIC_WARNING = "diagnostic_warning",
        /// Informational diagnostic.
        DIAGNOSTIC_INFO = "diagnostic_info",
    }
}
