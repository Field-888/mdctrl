//! Mapping between layout lines and source positions.

use mdctrl_protocol::{SourcePosition, SourceSpan};

/// Half-open range of zero-based layout lines.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct LineRange {
    /// First line.
    pub start: u32,
    /// First line after the range.
    pub end: u32,
}

/// Mapping built together with the layout lines.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct SourceIndex {
    /// Source start per layout line.
    pub line_starts: Vec<Option<SourcePosition>>,
    /// Source range per layout line.
    pub line_spans: Vec<Option<SourceSpan>>,
    /// Layout lines per zero-based source line.
    pub span_lines: Vec<Option<LineRange>>,
}

impl SourceIndex {
    /// Returns the first layout line that contains a source position.
    pub fn line_for_source(&self, position: SourcePosition) -> Option<u32> {
        let line = self.line_spans.iter().position(|span| {
            span.is_some_and(|span| {
                span.start() == position || (span.start() < position && position < span.end())
            })
        })?;
        u32::try_from(line).ok()
    }

    /// Returns the source range of a layout line.
    pub fn source_range_for_line(&self, line: u32) -> Option<SourceSpan> {
        self.line_spans.get(line as usize).copied().flatten()
    }

    /// Returns the layout lines that show a source range.
    pub fn lines_for_source(&self, span: SourceSpan) -> Option<LineRange> {
        if span.start() == span.end() {
            let line = self.line_for_source(span.start())?;
            return Some(LineRange {
                start: line,
                end: line + 1,
            });
        }
        let first = span.start().line() as usize - 1;
        let ends_before_line = span.end().column() == 1;
        let last = span.end().line() as usize - usize::from(ends_before_line);
        self.span_lines
            .iter()
            .take(last)
            .skip(first)
            .flatten()
            .copied()
            .reduce(|all, next| LineRange {
                start: all.start.min(next.start),
                end: all.end.max(next.end),
            })
    }
}
