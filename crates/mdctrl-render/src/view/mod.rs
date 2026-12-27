//! Projection of a layout to one viewport.

mod model;

use std::collections::HashMap;
use std::ops::Range;

use mdctrl_protocol::{AnchorId, SourceSpan};

use crate::doc_model::{BlockId, DocModel};
use crate::layout::{DocLayout, LayoutLine, LineKind, StyleToken};
use crate::source::ByteSpan;

pub use model::{
    RenderDiagnostic, RenderLine, RenderLineKind, RenderSpan, RenderStyle, RenderView, ViewInput,
};

/// Failure of the projection.
#[derive(Clone, Debug, Eq, PartialEq, thiserror::Error)]
pub enum ViewError {
    /// The viewport has no width.
    #[error("viewport width must not be zero")]
    InvalidViewport,
    /// The layout was made for another width.
    #[error("viewport width does not match the layout")]
    WidthMismatch,
}

/// Selects the lines and diagnostics of one viewport.
///
/// A start after the last line gives no lines. The requested viewport is returned unchanged.
pub fn render_view(input: ViewInput<'_>) -> Result<RenderView, ViewError> {
    let ViewInput {
        document,
        version,
        viewport,
        doc_model,
        layout,
    } = input;
    if viewport.width == 0 {
        return Err(ViewError::InvalidViewport);
    }
    if viewport.width != layout.width {
        return Err(ViewError::WidthMismatch);
    }
    let start = viewport.start_line.min(layout.total_lines);
    let end = viewport
        .start_line
        .saturating_add(viewport.height)
        .min(layout.total_lines);
    let anchors: HashMap<BlockId, &AnchorId> = doc_model
        .outline
        .iter()
        .map(|node| (node.block_id, &node.anchor))
        .collect();
    let lines = layout
        .lines
        .iter()
        .take(end as usize)
        .skip(start as usize)
        .map(|line| project_line(line, anchors.get(&line.block_id).copied()))
        .collect();
    Ok(RenderView {
        document,
        version,
        viewport,
        total_lines: layout.total_lines,
        lines,
        diagnostics: select_diagnostics(doc_model, layout, start..end, viewport.start_line == 0),
    })
}

fn project_line(line: &LayoutLine, anchor: Option<&AnchorId>) -> RenderLine {
    let kind = match line.kind {
        LineKind::Text => RenderLineKind::Text,
        LineKind::Code => RenderLineKind::Code,
        LineKind::TableRow => RenderLineKind::TableRow,
        LineKind::Rule => RenderLineKind::Rule,
        LineKind::Blank => {
            return RenderLine {
                block_id: line.block_id,
                kind: RenderLineKind::Text,
                display_width: 0,
                source_span: line.source_span,
                spans: Vec::new(),
            };
        }
    };
    let spans = line.spans.iter().map(|span| {
        // Generated prefixes/decorations stay unanchored, but every content
        // span of a heading line belongs to the heading anchor, even when its
        // style token is not `Heading` (for example inline HTML).
        let is_heading_content =
            matches!(span.style.token, StyleToken::Heading(_)) || span.source_span.is_some();
        RenderSpan {
            text: span.text.clone(),
            display_width: span.display_width,
            style: span.style.into(),
            link: span.link,
            anchor: anchor.filter(|_| is_heading_content).cloned(),
            source_span: span.source_span,
        }
    });
    RenderLine {
        block_id: line.block_id,
        kind,
        display_width: line.display_width,
        source_span: line.source_span,
        spans: spans.collect(),
    }
}

/// Keeps diagnostics of visible lines. Those without a line belong to the start of the document.
fn select_diagnostics(
    doc_model: &DocModel,
    layout: &DocLayout,
    visible: Range<u32>,
    has_document_start: bool,
) -> Vec<RenderDiagnostic> {
    let to_source_span = |span: ByteSpan| {
        let start = doc_model.source_map.position(span.start()).ok()?;
        let end = doc_model.source_map.position(span.end()).ok()?;
        SourceSpan::new(start, end).ok()
    };
    let model = doc_model
        .diagnostics
        .iter()
        .map(|diagnostic| RenderDiagnostic {
            severity: diagnostic.severity,
            code: diagnostic.code.clone(),
            message: diagnostic.message.clone(),
            source_span: diagnostic.span.and_then(to_source_span),
            related: diagnostic
                .related
                .iter()
                .filter_map(|span| to_source_span(*span))
                .collect(),
        });
    let layout_diagnostics = layout
        .diagnostics
        .iter()
        .map(|diagnostic| RenderDiagnostic {
            severity: diagnostic.severity,
            code: diagnostic.code.clone(),
            message: diagnostic.message.clone(),
            source_span: diagnostic.span,
            related: diagnostic.related.clone(),
        });
    model
        .chain(layout_diagnostics)
        .filter(|diagnostic| {
            diagnostic
                .source_span
                .and_then(|span| layout.source_index.line_for_source(span.start()))
                .map_or(has_document_start, |line| visible.contains(&line))
        })
        .collect()
}
