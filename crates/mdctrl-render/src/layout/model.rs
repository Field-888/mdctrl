//! Layout lines and spans.

use mdctrl_protocol::SourceSpan;

use super::source_index::SourceIndex;
use crate::doc_model::{BlockId, LinkId};
use crate::error::Severity;

/// Layout of a whole document for one width.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DocLayout {
    /// Width in terminal cells.
    pub width: u32,
    /// Lines from top to bottom.
    pub lines: Vec<LayoutLine>,
    /// Number of lines.
    pub total_lines: u32,
    /// Problems found during layout.
    pub diagnostics: Vec<LayoutDiagnostic>,
    /// Mapping between lines and source.
    pub source_index: SourceIndex,
}

/// One terminal line.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct LayoutLine {
    /// Block the line belongs to.
    pub block_id: BlockId,
    /// Line kind.
    pub kind: LineKind,
    /// Width in terminal cells.
    pub display_width: u32,
    /// Source range.
    pub source_span: Option<SourceSpan>,
    /// Styled text.
    pub spans: Vec<LayoutSpan>,
}

/// Kind of a layout line.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum LineKind {
    /// Text.
    Text,
    /// Code.
    Code,
    /// Table row.
    TableRow,
    /// Thematic break.
    Rule,
    /// Empty line between blocks.
    Blank,
}

/// Text with a uniform style.
///
/// When `source_span` stays on one line and has as many columns as the text has scalar values,
/// both correspond character by character. Otherwise they correspond only as a whole.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct LayoutSpan {
    /// Text.
    pub text: String,
    /// Width in terminal cells.
    pub display_width: u32,
    /// Style.
    pub style: ResolvedStyle,
    /// Link.
    pub link: Option<LinkId>,
    /// Source range. Absent for generated text.
    pub source_span: Option<SourceSpan>,
}

/// Semantic style of a span.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ResolvedStyle {
    /// Base role.
    pub token: StyleToken,
    /// Emphasis.
    pub emphasis: bool,
    /// Strong emphasis.
    pub strong: bool,
    /// Strikethrough.
    pub strikethrough: bool,
    /// Inline code.
    pub code: bool,
}

/// Semantic role of a span. Colors belong to the client.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum StyleToken {
    /// Body text.
    Text,
    /// Less important text.
    Muted,
    /// Accent.
    Accent,
    /// Link text.
    Link,
    /// Code.
    Code,
    /// Heading of a level from 1 to 6.
    Heading(u8),
    /// Block quote.
    Quote,
    /// Table header.
    TableHeader,
    /// List marker.
    Marker,
    /// Success.
    Success,
    /// Warning.
    Warning,
    /// Danger.
    Danger,
    /// Error diagnostic.
    DiagnosticError,
    /// Warning diagnostic.
    DiagnosticWarning,
    /// Informational diagnostic.
    DiagnosticInfo,
}

/// Problem found during layout.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct LayoutDiagnostic {
    /// Stable code.
    pub code: String,
    /// Severity.
    pub severity: Severity,
    /// English message.
    pub message: String,
    /// Source range.
    pub span: Option<SourceSpan>,
    /// Related source ranges.
    pub related: Vec<SourceSpan>,
}
