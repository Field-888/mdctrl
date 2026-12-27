//! Terminal layout for one width.

mod builder;
mod diagnostic;
mod media;
mod model;
mod source_index;
mod text;
mod width;

use crate::doc_model::{BlockId, DocModel};
use crate::source::SourceError;

pub use media::{CellMetrics, MediaFallback, MediaMetric, MediaMetrics, PixelSize};
pub use model::{
    DocLayout, LayoutDiagnostic, LayoutLine, LayoutSpan, LineKind, ResolvedStyle, StyleToken,
};
pub use source_index::{LineRange, SourceIndex};

/// Failure of the layout stage.
#[derive(Clone, Debug, Eq, PartialEq, thiserror::Error)]
pub enum LayoutError {
    /// The width is zero.
    #[error("layout width must not be zero")]
    ZeroWidth,
    /// The document has more lines than can be counted.
    #[error("layout has too many lines")]
    LineCountOverflow,
    /// A block cannot be laid out.
    #[error("block {} cannot be laid out", .block.0)]
    InvalidBlockTree {
        /// Affected block.
        block: BlockId,
    },
    /// A range does not belong to the source.
    #[error(transparent)]
    Source(#[from] SourceError),
}

/// Lays out a document for `width` terminal cells.
pub fn layout(
    doc_model: &DocModel,
    width: u32,
    media: &MediaMetrics,
) -> Result<DocLayout, LayoutError> {
    builder::build(doc_model, width, media)
}
