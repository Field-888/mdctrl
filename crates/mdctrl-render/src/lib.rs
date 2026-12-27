//! Markdown parsing, document model, and layout for mdctrl.
//!
//! The pipeline is a chain of pure functions: [`parse()`] produces an AST, [`build_doc_model`] a
//! semantic model, [`layout()`] terminal lines for one width, and [`render_view`] the lines of one
//! viewport. No stage reads files, the clock or the environment.

#![forbid(unsafe_code)]

pub mod doc_model;
pub mod error;
pub mod keys;
pub mod layout;
pub mod parse;
pub mod source;
pub mod view;

pub use doc_model::{
    BlockContent, BlockId, BlockKind, DocBlock, DocDiagnostic, DocLink, DocMetadata, DocModel,
    DocModelError, DocSpan, FootnoteBlock, InlineItem, InlineKind, LinkId, LinkSyntax, MediaId,
    MediaKind, MediaNode, OutlineNode, TextStyle, build_doc_model,
};
pub use error::{RenderError, Severity};
pub use keys::{DocLayoutKey, DocModelKey, PARSER_VERSION, ParseOptionsVersion, ParserVersion};
pub use layout::{
    CellMetrics, DocLayout, LayoutDiagnostic, LayoutError, LayoutLine, LayoutSpan, LineKind,
    LineRange, MediaFallback, MediaMetric, MediaMetrics, PixelSize, ResolvedStyle, SourceIndex,
    StyleToken, layout,
};
pub use parse::{
    Ast, AstNode, AstNodeId, ExtensionSet, NodeAttributes, NodeKind, ParseDiagnostic, ParseError,
    ParseLimits, ParseOptions, ParseOutput, TableAlignment, parse,
};
pub use source::{ByteSpan, MaterializedText, SourceError, SourceMap, TextSourceMap};
pub use view::{
    RenderDiagnostic, RenderLine, RenderLineKind, RenderSpan, RenderStyle, RenderView, ViewError,
    ViewInput, render_view,
};

/// Cached values are shared between server threads.
const _: () = {
    const fn assert_shareable<T: Send + Sync>() {}
    assert_shareable::<SourceMap>();
    assert_shareable::<DocModel>();
    assert_shareable::<DocLayout>();
};
