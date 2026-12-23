//! Terminal layout for one width.

mod media;
mod model;
mod source_index;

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
    if width == 0 {
        return Err(LayoutError::ZeroWidth);
    }
    // Placeholder (FD-10): only documents without blocks are laid out, so `media` has no effect.
    // Any block is rejected so that no content is lost silently.
    let _ = media;
    let footnote_blocks = doc_model.footnotes.iter().flat_map(|note| &note.blocks);
    if let Some(block) = doc_model.blocks.iter().chain(footnote_blocks).next() {
        return Err(LayoutError::InvalidBlockTree { block: block.id });
    }
    Ok(DocLayout {
        width,
        lines: Vec::new(),
        total_lines: 0,
        diagnostics: Vec::new(),
        source_index: SourceIndex {
            line_starts: Vec::new(),
            line_spans: Vec::new(),
            span_lines: vec![None; doc_model.source_map.line_count() as usize],
        },
    })
}
