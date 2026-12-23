//! Types of the viewport projection.

use mdctrl_protocol::{AnchorId, DocumentPath, DocumentVersion, SourceSpan, Viewport};

use crate::doc_model::{BlockId, DocModel, LinkId};
use crate::error::Severity;
use crate::layout::{DocLayout, ResolvedStyle, StyleToken};

/// Input of [`render_view`](super::render_view). Model and layout must belong together.
#[derive(Clone, Debug)]
pub struct ViewInput<'a> {
    /// Document path.
    pub document: DocumentPath,
    /// Document version.
    pub version: DocumentVersion,
    /// Requested viewport.
    pub viewport: Viewport,
    /// Semantic model.
    pub doc_model: &'a DocModel,
    /// Layout of the model.
    pub layout: &'a DocLayout,
}

/// Lines and diagnostics of one viewport.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RenderView {
    /// Document path.
    pub document: DocumentPath,
    /// Document version.
    pub version: DocumentVersion,
    /// Requested viewport.
    pub viewport: Viewport,
    /// Number of lines in the whole layout.
    pub total_lines: u32,
    /// Visible lines.
    pub lines: Vec<RenderLine>,
    /// Diagnostics of the visible lines.
    pub diagnostics: Vec<RenderDiagnostic>,
}

/// One visible line.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RenderLine {
    /// Block the line belongs to.
    pub block_id: BlockId,
    /// Line kind.
    pub kind: RenderLineKind,
    /// Width in terminal cells.
    pub display_width: u32,
    /// Source range.
    pub source_span: Option<SourceSpan>,
    /// Styled text. Empty for blank lines.
    pub spans: Vec<RenderSpan>,
}

/// Kind of a visible line.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RenderLineKind {
    /// Text, including blank lines.
    Text,
    /// Code.
    Code,
    /// Table row.
    TableRow,
    /// Thematic break.
    Rule,
    /// Media row. Not produced in MVP1.
    Media,
}

/// Visible text with a uniform style.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RenderSpan {
    /// Text.
    pub text: String,
    /// Width in terminal cells.
    pub display_width: u32,
    /// Style.
    pub style: RenderStyle,
    /// Link.
    pub link: Option<LinkId>,
    /// Anchor of the heading the text belongs to.
    pub anchor: Option<AnchorId>,
    /// Source range.
    pub source_span: Option<SourceSpan>,
}

/// Semantic style of visible text.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct RenderStyle {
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

impl From<ResolvedStyle> for RenderStyle {
    fn from(style: ResolvedStyle) -> Self {
        Self {
            token: style.token,
            emphasis: style.emphasis,
            strong: style.strong,
            strikethrough: style.strikethrough,
            code: style.code,
        }
    }
}

/// Diagnostic of a visible line or of the document.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RenderDiagnostic {
    /// Severity.
    pub severity: Severity,
    /// Stable code.
    pub code: String,
    /// English message.
    pub message: String,
    /// Source range.
    pub source_span: Option<SourceSpan>,
    /// Related source ranges.
    pub related: Vec<SourceSpan>,
}
