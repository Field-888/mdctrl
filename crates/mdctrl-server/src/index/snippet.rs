//! Source around a hit.
//!
//! A snippet is an exact piece of the source, so that a client can turn the highlighted ranges
//! into places in its text without the file.

use std::ops::Range;

use mdctrl_protocol::domain::search::SearchSnippet;
use mdctrl_protocol::{SourcePosition, SourceSpan};

use super::text::{FieldText, TextSegment};

/// Characters around a hit. No text of the index contains them.
pub(super) const HIT_START: char = '\u{1}';
pub(super) const HIT_END: char = '\u{2}';

/// Largest number of characters in a snippet, and in front of the first hit.
const MAX_CHARS: usize = 120;
const MAX_BEFORE: u32 = 30;

/// Text of a field and the bytes of its hits.
pub(super) struct Marked {
    pub text: String,
    pub hits: Vec<Range<u32>>,
}

impl Marked {
    /// `None` when there is no hit.
    pub(super) fn parse(marked: &str) -> Option<Self> {
        let mut text = String::with_capacity(marked.len());
        let mut hits = Vec::new();
        for piece in marked.split_inclusive([HIT_START, HIT_END]) {
            text.push_str(piece.trim_end_matches([HIT_START, HIT_END]));
            let end = u32::try_from(text.len()).ok()?;
            if piece.ends_with(HIT_START) {
                hits.push(end..end);
            } else if piece.ends_with(HIT_END)
                && let Some(last) = hits.last_mut()
            {
                last.end = end;
            }
        }
        (!hits.is_empty()).then_some(Self { text, hits })
    }
}

/// Cuts the source around the first hit and marks every hit inside. `None` when the positions do
/// not belong to this source.
///
/// Text in front of the first segment of the line is left out, for example the mark of a list.
/// `has_keys` keeps it, because a value says little without its key.
pub(super) fn build_snippet(
    source: &str,
    field: &FieldText,
    hits: &[Range<u32>],
    has_keys: bool,
) -> Option<SearchSnippet> {
    let mut first: Option<SourceSpan> = None;
    locate(field, hits.get(..1)?, |part| {
        let start = first.map_or(part.start(), |first| first.start().min(part.start()));
        let end = first.map_or(part.end(), |first| first.end().max(part.end()));
        first = SourceSpan::new(start, end).ok();
    })?;
    let first = first?;
    let (line, column) = (first.start().line(), first.start().column());
    let text = &source[line_start(source, line)?..];
    let first_column = if has_keys {
        let text = text.split('\n').next()?;
        let blank = text.chars().take_while(|found| found.is_whitespace());
        u32::try_from(blank.count()).ok()? + 1
    } else {
        let starts = field.segments.iter().map(|segment| segment.source.start());
        let starts = starts.filter(|start| start.line() == line);
        starts.map(SourcePosition::column).min()?
    };
    let start = first_column
        .max(column.saturating_sub(MAX_BEFORE))
        .min(column);
    let start = SourcePosition::new(line, start).ok()?;
    let mut snippet = cut(text, start, first.end().line())?;

    let bounds = snippet.source_span;
    let mut found: Vec<SourceSpan> = Vec::new();
    locate(field, hits, |part| {
        let start = part.start().max(bounds.start());
        let end = part.end().min(bounds.end());
        if start < end {
            found.extend(SourceSpan::new(start, end));
        }
    })?;
    found.sort_by_key(|part| (part.start(), part.end()));
    for part in found {
        // Two hits can share a segment that stands for its source as a whole.
        match snippet.highlights.last_mut() {
            Some(last) if part.start() < last.end() => {
                let end = last.end().max(part.end());
                *last = SourceSpan::new(last.start(), end).ok()?;
            }
            _ => snippet.highlights.push(part),
        }
    }
    Some(snippet)
}

/// Cuts the rest of the line at `start`. Without a start, the snippet is empty.
pub(super) fn first_line(source: &str, start: Option<SourcePosition>) -> Option<SearchSnippet> {
    let Some(start) = start else {
        return cut("", SourcePosition::new(1, 1).ok()?, 1);
    };
    let text = &source[line_start(source, start.line())?..];
    cut(text, start, start.line())
}

fn line_start(source: &str, line: u32) -> Option<usize> {
    let Some(breaks) = line.checked_sub(2) else {
        return Some(0);
    };
    let mut lines = source.match_indices('\n');
    let (index, _) = lines.nth(usize::try_from(breaks).ok()?)?;
    Some(index + 1)
}

/// Cuts from `start` to the end of `last_line` at most. `text` begins with the line of `start`.
fn cut(text: &str, start: SourcePosition, last_line: u32) -> Option<SearchSnippet> {
    let skipped = usize::try_from(start.column() - 1).ok()?;
    let indices = text.char_indices().map(|(index, _)| index);
    let begin = indices.chain([text.len()]).nth(skipped)?;
    let text = &text[begin..];
    let mut line = start.line();
    let end = text.char_indices().enumerate().find(|(count, (_, found))| {
        let is_over = *count == MAX_CHARS || (*found == '\n' && line == last_line);
        line += u32::from(*found == '\n');
        is_over
    });
    let text = end.map_or(text, |(_, (index, _))| &text[..index]);
    let text = text.trim_end();
    let (mut line, mut column) = (start.line(), start.column());
    for found in text.chars() {
        if found == '\n' {
            (line, column) = (line + 1, 1);
        } else {
            column += 1;
        }
    }
    let end = SourcePosition::new(line, column).ok()?;
    Some(SearchSnippet {
        text: text.to_owned(),
        source_span: SourceSpan::new(start, end).ok()?,
        highlights: Vec::new(),
    })
}

/// Reports the source of every hit, in pieces that are contiguous in the source. `None` when the
/// segments do not fit to the text.
fn locate(
    field: &FieldText,
    hits: &[Range<u32>],
    mut report: impl FnMut(SourceSpan),
) -> Option<()> {
    let mut segments = field.segments.iter().peekable();
    let mut cursor = Cursor::default();
    for hit in hits {
        while segments
            .next_if(|segment| segment.text.end <= hit.start)
            .is_some()
        {}
        let mut open: Option<SourceSpan> = None;
        let touched = segments.clone();
        for segment in touched.take_while(|segment| segment.text.start < hit.end) {
            let part = if segment.is_linear {
                let start = hit.start.max(segment.text.start);
                let end = hit.end.min(segment.text.end);
                let start = cursor.position(&field.text, segment, start)?;
                let end = cursor.position(&field.text, segment, end)?;
                SourceSpan::new(start, end).ok()?
            } else {
                segment.source
            };
            open = match open {
                Some(open) if open.end() == part.start() => {
                    Some(SourceSpan::new(open.start(), part.end()).ok()?)
                }
                Some(open) => {
                    report(open);
                    Some(part)
                }
                None => Some(part),
            };
        }
        if let Some(open) = open {
            report(open);
        }
    }
    Some(())
}

/// Last computed position. Hits go forward, so a long line is counted only once.
#[derive(Default)]
struct Cursor {
    segment: u32,
    offset: u32,
    column: u32,
}

impl Cursor {
    fn position(
        &mut self,
        text: &str,
        segment: &TextSegment,
        offset: u32,
    ) -> Option<SourcePosition> {
        let is_near = self.column > 0 && self.segment == segment.text.start;
        if !is_near || self.offset > offset {
            *self = Self {
                segment: segment.text.start,
                offset: segment.text.start,
                column: segment.source.start().column(),
            };
        }
        let skipped = text.get(self.offset as usize..offset as usize)?;
        self.column += u32::try_from(skipped.chars().count()).ok()?;
        self.offset = offset;
        SourcePosition::new(segment.source.start().line(), self.column).ok()
    }
}
