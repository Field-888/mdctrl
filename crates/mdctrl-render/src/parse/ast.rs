//! Parser-independent syntax tree. Text stays in the source and is referenced by range.

use crate::source::ByteSpan;

/// Index into [`Ast::nodes`].
pub type AstNodeId = u32;

/// Syntax tree.
#[derive(Clone, Debug, PartialEq)]
pub struct Ast {
    /// All nodes.
    pub nodes: Vec<AstNode>,
    /// The document node.
    pub root: AstNodeId,
}

/// Syntax node.
#[derive(Clone, Debug, PartialEq)]
pub struct AstNode {
    /// Node kind.
    pub kind: NodeKind,
    /// Source range.
    pub span: ByteSpan,
    /// Child nodes in source order.
    pub children: Vec<AstNodeId>,
    /// Attributes that apply to the kind.
    pub attributes: NodeAttributes,
}

/// Kind of a syntax node.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum NodeKind {
    /// Document root.
    Document,
    /// Front matter.
    Frontmatter,
    /// Paragraph.
    Paragraph,
    /// Heading.
    Heading,
    /// Block quote.
    BlockQuote,
    /// List.
    List,
    /// List item.
    ListItem,
    /// Code block.
    CodeBlock,
    /// Table.
    Table,
    /// Table row.
    TableRow,
    /// Table cell.
    TableCell,
    /// Thematic break.
    ThematicBreak,
    /// Link reference definition.
    LinkReferenceDefinition,
    /// Footnote definition.
    FootnoteDefinition,
    /// Callout.
    Callout,
    /// Display formula.
    MathBlock,
    /// HTML block.
    HtmlBlock,
    /// Text.
    Text,
    /// Soft line break.
    SoftBreak,
    /// Hard line break.
    HardBreak,
    /// Emphasis.
    Emphasis,
    /// Strong emphasis.
    Strong,
    /// Strikethrough.
    Strikethrough,
    /// Inline code.
    Code,
    /// Link.
    Link,
    /// Image.
    Image,
    /// Autolink.
    Autolink,
    /// Wiki link.
    WikiLink,
    /// Inline formula.
    MathInline,
    /// Footnote reference.
    FootnoteReference,
    /// Inline HTML.
    HtmlInline,
}

/// Attributes of a syntax node.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct NodeAttributes {
    /// Heading level, 1 to 6.
    pub level: Option<u8>,
    /// List attributes.
    pub list: Option<ListAttributes>,
    /// Whether a task is done.
    pub task: Option<bool>,
    /// Code attributes.
    pub code: Option<CodeAttributes>,
    /// Table attributes.
    pub table: Option<TableAttributes>,
    /// Link and image attributes.
    pub link: Option<LinkAttributes>,
    /// Link reference definition.
    pub reference: Option<ReferenceAttributes>,
    /// Label of a footnote definition or reference.
    pub footnote_label: Option<ByteSpan>,
    /// Callout attributes.
    pub callout: Option<CalloutAttributes>,
    /// Front matter attributes.
    pub frontmatter: Option<FrontmatterAttributes>,
    /// Formula attributes.
    pub math: Option<MathAttributes>,
}

/// Attributes of a list.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ListAttributes {
    /// Whether the list is numbered.
    pub ordered: bool,
    /// First number.
    pub start: u32,
    /// Whether items are not separated by blank lines.
    pub tight: bool,
}

/// Attributes of code.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CodeAttributes {
    /// Code without fences.
    pub content: ByteSpan,
    /// Whether the block is fenced.
    pub fenced: bool,
    /// Info string.
    pub info: Option<ByteSpan>,
}

/// Attributes of a table.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TableAttributes {
    /// Alignment per column.
    pub alignments: Vec<TableAlignment>,
}

/// Alignment of a table column.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum TableAlignment {
    /// Not specified.
    None,
    /// Left.
    Left,
    /// Center.
    Center,
    /// Right.
    Right,
}

/// Attributes of a link or image.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct LinkAttributes {
    /// Target.
    pub target: LinkTarget,
    /// Alternative text of an image.
    pub alt: Option<ByteSpan>,
}

/// Target of a link or image.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum LinkTarget {
    /// Written at the link.
    Inline {
        /// Target.
        target: ByteSpan,
        /// Title.
        title: Option<ByteSpan>,
    },
    /// Defined elsewhere.
    Reference {
        /// Label of the definition.
        label: ByteSpan,
        /// Title.
        title: Option<ByteSpan>,
    },
}

/// Link reference definition.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ReferenceAttributes {
    /// Label.
    pub label: ByteSpan,
    /// Target.
    pub target: ByteSpan,
    /// Title.
    pub title: Option<ByteSpan>,
}

/// Attributes of a callout.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CalloutAttributes {
    /// Kind, for example `NOTE`.
    pub kind: ByteSpan,
    /// Title.
    pub title: Option<ByteSpan>,
}

/// Attributes of front matter.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct FrontmatterAttributes {
    /// Format.
    pub format: FrontmatterFormat,
    /// Content without delimiters.
    pub content: ByteSpan,
}

/// Format of front matter.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum FrontmatterFormat {
    /// YAML.
    Yaml,
    /// TOML.
    Toml,
}

/// Attributes of a formula.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct MathAttributes {
    /// Formula without delimiters.
    pub content: ByteSpan,
}
