//! Selection of the lines to show.

use mdctrl_core::ErrorReport;
use mdctrl_protocol::{LimitKind, SourcePosition, SourceSpan, Viewport};
use mdctrl_render::{DocLayout, LayoutLine, SourceMap};

use crate::dispatch::ServerError;

/// Widest layout. Wider terminals gain nothing, and every width costs memory.
const MAX_WIDTH: u32 = 1000;

/// Source location that a client wants to see.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Locate {
    Position(SourcePosition),
    Span(SourceSpan),
}

/// Checks a requested viewport. A height of zero is valid and gives no lines.
pub(crate) fn check_viewport(viewport: Viewport, max_lines: u32) -> Result<(), ErrorReport> {
    if !(1..=MAX_WIDTH).contains(&viewport.width) {
        return Err(ErrorReport::new(ServerError::InvalidMessage {
            reason: format!("the viewport width must be between 1 and {MAX_WIDTH}"),
        }));
    }
    if viewport.height > max_lines {
        return Err(ErrorReport::new(ServerError::LimitExceeded {
            kind: LimitKind::ViewLines,
        }));
    }
    Ok(())
}

/// Returns the first line to show.
///
/// A target that the requested viewport shows already does not move it, so that following one
/// search hit after another does not make the text jump.
pub(super) fn start_line(
    layout: &DocLayout,
    source: &SourceMap,
    viewport: Viewport,
    locate: Option<Locate>,
) -> u32 {
    let Viewport {
        start_line, height, ..
    } = viewport;
    let last_start = layout.total_lines.saturating_sub(height);
    match locate.and_then(|locate| target_line(layout, source, locate)) {
        Some(target) if (start_line..start_line.saturating_add(height)).contains(&target) => {
            start_line
        }
        Some(target) => target.saturating_sub(height / 3).min(last_start),
        // The document has become shorter.
        None if start_line >= layout.total_lines => last_start,
        None => start_line,
    }
}

/// Finds the line that shows a source location, or the closest one that follows.
///
/// `None` when the location is not in the source, or when there are no lines.
fn target_line(layout: &DocLayout, source: &SourceMap, locate: Locate) -> Option<u32> {
    let (start, end) = match locate {
        Locate::Position(position) => (position, position),
        Locate::Span(span) => (span.start(), span.end()),
    };
    // The end does not matter. A line that became shorter is still the best place to show.
    source.offset(start).ok()?;
    // The range of a table line reaches from its first to its last cell, so it also covers texts
    // of the cells that are on the lines below. Only the spans tell exactly.
    let find = |shows: &dyn Fn(SourceSpan) -> bool| {
        let mut lines = layout.lines.iter();
        let found = lines.position(|line| {
            let mut spans = line.spans.iter().filter_map(|span| span.source_span);
            spans.any(shows)
        });
        found.and_then(|line| u32::try_from(line).ok())
    };
    let covers = |span: SourceSpan| span.start() <= start && start < span.end();
    let index = &layout.source_index;
    find(&covers)
        .map(|line| line + lines_into_block(layout, line, start, covers))
        // Links and blocks start with marks that are not shown.
        .or_else(|| find(&|span| start <= span.start() && span.start() < end))
        .or_else(|| index.line_for_source(start))
        .or_else(|| match locate {
            Locate::Position(_) => None,
            Locate::Span(span) => index.lines_for_source(span).map(|lines| lines.start),
        })
        .or_else(|| {
            let starts = (0..).zip(&index.line_starts);
            let after =
                starts.filter_map(|(line, at)| at.filter(|at| *at >= start).zip(Some(line)));
            // Footnotes are shown at the end, wherever they are in the source.
            after.min().map(|(_, line)| line)
        })
        .or_else(|| layout.total_lines.checked_sub(1))
}

/// Estimates how far below `first` a position is, when all lines of a block have the same range.
///
/// Render does so for formulas and diagrams. Lines that are wrapped make the result inexact, but
/// it is closer to the target than the first line, which can be a whole screen away.
fn lines_into_block(
    layout: &DocLayout,
    first: u32,
    at: SourcePosition,
    covers: impl Fn(SourceSpan) -> bool,
) -> u32 {
    let lines = usize::try_from(first)
        .ok()
        .and_then(|first| layout.lines.get(first..));
    let lines = lines.unwrap_or_default();
    let spans = lines.first().map(|line| &line.spans).into_iter().flatten();
    let Some(range) = spans
        .filter_map(|span| span.source_span)
        .find(|span| covers(*span))
    else {
        return 0;
    };
    let shares = |line: &&LayoutLine| {
        line.spans
            .iter()
            .any(|span| span.source_span == Some(range))
    };
    let shown = u64::try_from(lines.iter().take_while(shares).count()).unwrap_or(u64::MAX);
    let height = u64::from(range.end().line() - range.start().line()) + 1;
    let above = u64::from(at.line() - range.start().line());
    u32::try_from(above.saturating_mul(shown) / height).unwrap_or(0)
}
