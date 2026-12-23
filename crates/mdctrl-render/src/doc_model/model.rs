//! Types of the semantic model.

use std::collections::BTreeMap;
use std::sync::Arc;

use mdctrl_core::{DocumentLifecycle, TagSet};
use mdctrl_protocol::{AnchorId, Value};

use crate::error::Severity;
use crate::parse::TableAlignment;
use crate::source::{ByteSpan, SourceMap};

/// Block identifier, assigned in document order from zero.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Hash)]
pub struct BlockId(pub u32);

/// Index into [`DocModel::media`].
#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Hash)]
pub struct MediaId(pub u32);

/// Index into [`DocModel::links`].
#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Hash)]
pub struct LinkId(pub u32);

/// Semantic model of one document. Independent of width and theme.
#[derive(Clone, Debug, PartialEq)]
pub struct DocModel {
    /// Indexed source. Every range in the model refers to it.
    pub source_map: Arc<SourceMap>,
    /// Top-level blocks.
    pub blocks: Vec<DocBlock>,
    /// Footnote definitions.
    pub footnotes: Vec<FootnoteBlock>,
    /// Extracted metadata.
    pub metadata: DocMetadata,
    /// Headings in document order.
    pub outline: Vec<OutlineNode>,
    /// Links by [`LinkId`].
    pub links: Vec<DocLink>,
    /// Media by [`MediaId`].
    pub media: Vec<MediaNode>,
    /// Problems found while parsing and building.
    pub diagnostics: Vec<DocDiagnostic>,
}

/// Block element.
#[derive(Clone, Debug, PartialEq)]
pub struct DocBlock {
    /// Block identifier.
    pub id: BlockId,
    /// Source range.
    pub span: ByteSpan,
    /// Block kind.
    pub kind: BlockKind,
    /// Block content.
    pub content: BlockContent,
}

/// Content of a block.
#[derive(Clone, Debug, PartialEq)]
pub enum BlockContent {
    /// Nested blocks.
    Blocks(Vec<DocBlock>),
    /// Inline elements.
    Inlines(Vec<InlineItem>),
    /// Verbatim source.
    Text(ByteSpan),
    /// Nothing.
    None,
}

/// Kind of a block.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum BlockKind {
    /// Paragraph.
    Paragraph,
    /// Heading.
    Heading {
        /// Level, 1 to 6.
        level: u8,
    },
    /// Block quote.
    BlockQuote,
    /// List of items.
    List {
        /// Whether the list is numbered.
        ordered: bool,
        /// First number. One for unordered lists.
        start: u32,
        /// Whether items are not separated by blank lines.
        tight: bool,
    },
    /// List item.
    ListItem {
        /// Whether a task is done. Absent for ordinary items.
        task: Option<bool>,
    },
    /// Code block.
    Code {
        /// First word of the info string.
        language: Option<String>,
    },
    /// Table of rows.
    Table {
        /// Alignment per column.
        alignments: Vec<TableAlignment>,
    },
    /// Table row.
    TableRow,
    /// Table cell.
    TableCell,
    /// Thematic break.
    Rule,
    /// Callout.
    Callout {
        /// Callout kind.
        kind: String,
        /// Callout title.
        title: Option<String>,
    },
    /// Display formula, Mermaid diagram or image.
    Media {
        /// Media node.
        media: MediaId,
    },
    /// Raw HTML.
    Html,
    /// Footnote definition inside another block.
    FootnoteDefinition {
        /// Footnote label.
        label: String,
    },
}

/// Inline element.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct InlineItem {
    /// Source range.
    pub span: ByteSpan,
    /// Element kind.
    pub kind: InlineKind,
}

/// Kind of an inline element.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum InlineKind {
    /// Styled text.
    Span(DocSpan),
    /// Line break.
    Break {
        /// Whether the break must be kept.
        hard: bool,
    },
    /// Inline formula or image.
    Media {
        /// Media node.
        media: MediaId,
        /// Link around an image.
        link: Option<LinkId>,
    },
    /// Footnote reference.
    FootnoteRef {
        /// Footnote label.
        label: String,
        /// Number in order of first reference.
        number: u32,
    },
    /// Raw HTML.
    Html {
        /// Source of the HTML.
        raw_span: ByteSpan,
    },
}

/// Text with a uniform style and link.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct DocSpan {
    /// Source range.
    pub span: ByteSpan,
    /// Style.
    pub style: TextStyle,
    /// Link.
    pub link: Option<LinkId>,
}

/// Combinable text styles.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct TextStyle {
    /// Emphasis.
    pub emphasis: bool,
    /// Strong emphasis.
    pub strong: bool,
    /// Strikethrough.
    pub strikethrough: bool,
    /// Inline code.
    pub code: bool,
}

/// Metadata extracted from front matter and headings.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct DocMetadata {
    /// Title.
    pub title: Option<String>,
    /// Classified tags.
    pub tags: TagSet,
    /// Editorial life cycle.
    pub lifecycle: DocumentLifecycle,
    /// Original front matter.
    pub frontmatter: BTreeMap<String, Value>,
    /// Source range of the front matter.
    pub frontmatter_span: Option<ByteSpan>,
}

/// Heading in the outline.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct OutlineNode {
    /// Level, 1 to 6.
    pub level: u8,
    /// Plain text title.
    pub title: String,
    /// Anchor, unique within the document.
    pub anchor: AnchorId,
    /// Heading block.
    pub block_id: BlockId,
    /// Source range.
    pub span: ByteSpan,
}

/// Link before resolution.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct DocLink {
    /// Target. Lies in the definition for reference links.
    pub target: ByteSpan,
    /// Fragment without `#`.
    pub anchor: Option<ByteSpan>,
    /// Link syntax.
    pub syntax: LinkSyntax,
    /// Source range of the link itself.
    pub source_span: ByteSpan,
}

/// Syntax of a link.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum LinkSyntax {
    /// `[text](target)`
    Inline,
    /// `[text][label]`
    Reference,
    /// `<target>` or a bare URL.
    Autolink,
    /// `[[target]]`
    Wiki,
    /// `![alt](target)`
    Image,
}

/// Formula, diagram or image.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct MediaNode {
    /// Media identifier.
    pub id: MediaId,
    /// Media kind.
    pub kind: MediaKind,
    /// Source code of a formula or diagram.
    pub source: Option<ByteSpan>,
    /// Target of an image.
    pub target: Option<ByteSpan>,
    /// Alternative text of an image.
    pub alt: Option<ByteSpan>,
    /// Source range of the whole element.
    pub span: ByteSpan,
}

/// Kind of media.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum MediaKind {
    /// Formula.
    Formula,
    /// Mermaid diagram.
    Mermaid,
    /// Image.
    Image,
}

/// Footnote definition.
#[derive(Clone, Debug, PartialEq)]
pub struct FootnoteBlock {
    /// Label.
    pub label: String,
    /// Number in order of first reference. Absent when never referenced.
    pub number: Option<u32>,
    /// Content.
    pub blocks: Vec<DocBlock>,
    /// Source range.
    pub span: ByteSpan,
}

/// Problem found while parsing or building.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DocDiagnostic {
    /// Stable code.
    pub code: String,
    /// Severity.
    pub severity: Severity,
    /// English message.
    pub message: String,
    /// Source range.
    pub span: Option<ByteSpan>,
    /// Related source ranges.
    pub related: Vec<ByteSpan>,
}
