//! Semantic document model.

mod anchor;
mod builder;
mod diagnostic;
mod metadata;
mod model;

use crate::parse::ParseOutput;
use crate::source::SourceError;

pub use model::{
    BlockContent, BlockId, BlockKind, DocBlock, DocDiagnostic, DocLink, DocMetadata, DocModel,
    DocSpan, FootnoteBlock, InlineItem, InlineKind, LinkId, LinkSyntax, MediaId, MediaKind,
    MediaNode, OutlineNode, TextStyle,
};

/// Failure while building a document model.
#[derive(Clone, Debug, Eq, PartialEq, thiserror::Error)]
pub enum DocModelError {
    /// Blocks were not closed in order.
    #[error("block stack is not balanced")]
    UnbalancedBlockStack,
    /// Two blocks have the same identifier.
    #[error("duplicate block identifier: {}", .id.0)]
    DuplicateBlockId {
        /// Repeated identifier.
        id: BlockId,
    },
    /// The content does not fit the block kind.
    #[error("invalid content in block {}", .block.0)]
    InvalidBlockContent {
        /// Affected block.
        block: BlockId,
    },
    /// A footnote number refers to nothing.
    #[error("invalid footnote reference: {label}")]
    InvalidFootnoteReference {
        /// Footnote label.
        label: String,
    },
    /// The syntax tree contains a node that cannot be converted.
    #[error("syntax node {node} cannot be converted")]
    InvalidAstNode {
        /// Index of the node.
        node: u32,
    },
    /// A range does not belong to the source.
    #[error(transparent)]
    Source(#[from] SourceError),
}

/// Builds the semantic model of a parsed document.
pub fn build_doc_model(output: ParseOutput) -> Result<DocModel, DocModelError> {
    builder::build(output)
}
