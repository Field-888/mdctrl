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

/// Line that shows a location.
#[derive(Clone, Copy)]
struct Target {
    line: u32,
    /// The layout does not tell the line exactly, see [`lines_into_block`].
    is_estimate: bool,
}

impl Target {
    fn exact(line: u32) -> Self {
        Self {
            line,
            is_estimate: false,
        }
    }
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
/// search hit after another does not make the text jump. A target that is wrapped has to be there
/// with its last line as well, unless it is too long for that.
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
        Some(Target { line, is_estimate }) => {
            let moved = line.saturating_sub(height / 3).min(last_start);
            let shows = |start: u32, line| (start..start.saturating_add(height)).contains(&line);
            let last = if is_estimate {
                // The text can be further down, so the lines at the bottom are not good enough.
                let lowest = line.saturating_add(height / 3);
                Some(lowest.min(layout.total_lines.saturating_sub(1)))
            } else {
                locate.and_then(|locate| last_line(layout, locate))
            };
            let is_cut = last.is_some_and(|last| !shows(start_line, last) && shows(moved, last));
            if shows(start_line, line) && !is_cut {
                start_line
            } else {
                moved
            }
        }
        // The document has become shorter.
        None if start_line >= layout.total_lines => last_start,
        None => start_line,
    }
}

/// Finds the line that shows the last character of a range.
fn last_line(layout: &DocLayout, locate: Locate) -> Option<u32> {
    let Locate::Span(span) = locate else {
        return None;
    };
    let end = span.end();
    let last = SourcePosition::new(end.line(), end.column().checked_sub(1)?).ok()?;
    line_showing(layout, last).map(|target| target.line)
}

/// Finds the line that shows a source location, or the closest one that follows.
///
/// `None` when the location is not in the source, or when there are no lines.
fn target_line(layout: &DocLayout, source: &SourceMap, locate: Locate) -> Option<Target> {
    let (start, end) = match locate {
        Locate::Position(position) => (position, position),
        Locate::Span(span) => (span.start(), span.end()),
    };
    // The end does not matter. A line that became shorter is still the best place to show.
    source.offset(start).ok()?;
    let index = &layout.source_index;
    let next = || {
        // Links and blocks start with marks that are not shown.
        find_line(layout, |span| start <= span.start() && span.start() < end)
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
    };
    line_showing(layout, start).or_else(|| next().map(Target::exact))
}

/// Finds the line with the text at a source position.
fn line_showing(layout: &DocLayout, at: SourcePosition) -> Option<Target> {
    let covers = |span: SourceSpan| span.start() <= at && at < span.end();
    let first = find_line(layout, covers)?;
    let below = lines_into_block(layout, first, at, covers);
    Some(Target {
        line: first + below.unwrap_or(0),
        is_estimate: below.is_some(),
    })
}

/// Finds the first line that has a span with a certain range.
///
/// The range of a table line reaches from its first to its last cell, so it also covers texts of
/// the cells that are on the lines below. Only the spans tell exactly.
fn find_line(layout: &DocLayout, matches: impl Fn(SourceSpan) -> bool) -> Option<u32> {
    let found = layout.lines.iter().position(|line| {
        let mut spans = line.spans.iter().filter_map(|span| span.source_span);
        spans.any(&matches)
    });
    found.and_then(|line| u32::try_from(line).ok())
}

/// Estimates how far below `first` a position is, when all lines of a block have the same range.
///
/// Render does so for formulas and diagrams. Lines that are wrapped make the result inexact, but
/// it is closer to the target than the first line, which can be a whole screen away. `None` when
/// the lines have ranges of their own.
fn lines_into_block(
    layout: &DocLayout,
    first: u32,
    at: SourcePosition,
    covers: impl Fn(SourceSpan) -> bool,
) -> Option<u32> {
    let lines = usize::try_from(first)
        .ok()
        .and_then(|first| layout.lines.get(first..));
    let lines = lines.unwrap_or_default();
    let spans = lines.first().map(|line| &line.spans).into_iter().flatten();
    let range = spans
        .filter_map(|span| span.source_span)
        .find(|span| covers(*span) && span.start().line() < span.end().line())?;
    let shares = |line: &&LayoutLine| {
        line.spans
            .iter()
            .any(|span| span.source_span == Some(range))
    };
    let shown = u64::try_from(lines.iter().take_while(shares).count()).unwrap_or(u64::MAX);
    let height = u64::from(range.end().line() - range.start().line()) + 1;
    let above = u64::from(at.line() - range.start().line());
    u32::try_from(above.saturating_mul(shown) / height).ok()
}
