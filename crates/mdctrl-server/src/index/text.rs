//! Searchable text with the way back to its source.
//!
//! A segment either repeats the source character by character on one line, or it stands for its
//! source range as a whole. Text without a segment only separates words.

use std::ops::Range;

use mdctrl_protocol::{SourcePosition, SourceSpan};
use mdctrl_render::{ByteSpan, MaterializedText, SourceError, SourceMap};

/// Separates texts that belong to different blocks. The tokenizer makes a word of it, so no phrase
/// matches across it.
pub(super) const SEPARATOR: char = '\u{241e}';

/// Text of one column of the full-text table.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub(super) struct FieldText {
    pub text: String,
    /// In the order of the text, without overlaps.
    pub segments: Vec<TextSegment>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) struct TextSegment {
    /// Bytes of [`FieldText::text`].
    pub text: Range<u32>,
    pub source: SourceSpan,
    /// The text equals its source, which lies on a single line.
    pub is_linear: bool,
}

/// Block whose lines begin with marks or spaces that do not belong to its content.
#[derive(Clone, Copy, Debug)]
pub(super) enum Container {
    Quote,
    /// List item or footnote whose content is indented by this many spaces.
    Indented(usize),
}

impl Container {
    /// Length of what the container adds in front of a line.
    fn prefix(self, line: &str) -> usize {
        let spaces = line.len() - line.trim_start_matches(' ').len();
        match self {
            Self::Indented(width) => spaces.min(width),
            Self::Quote if spaces > 3 => 0,
            // Without a mark, the line continues a paragraph.
            Self::Quote => line[spaces..].strip_prefix('>').map_or(0, |rest| {
                spaces + 1 + usize::from(rest.starts_with([' ', '\t']))
            }),
        }
    }
}

/// Collects the text of one field.
pub(super) struct FieldBuilder<'a> {
    source: &'a SourceMap,
    field: FieldText,
    /// A separator goes in front of the next text.
    is_separated: bool,
    /// Source start and end of the linear segment that can still grow.
    open: Option<(u32, u32)>,
    cursor: Option<Cursor>,
    /// From the outermost to the innermost.
    containers: Vec<Container>,
    line: Option<Line>,
}

/// Line that was looked at last.
#[derive(Clone, Copy)]
struct Line {
    start: u32,
    /// First byte that the containers leave over.
    content: u32,
    end: u32,
}

/// Position that was computed last. Texts mostly go forward, so the next one is near.
#[derive(Clone, Copy)]
struct Cursor {
    offset: u32,
    position: SourcePosition,
    line_end: u32,
}

impl<'a> FieldBuilder<'a> {
    pub(super) fn new(source: &'a SourceMap) -> Self {
        Self {
            source,
            field: FieldText::default(),
            is_separated: false,
            open: None,
            cursor: None,
            containers: Vec::new(),
            line: None,
        }
    }

    /// Everything up to [`leave`](Self::leave) is inside of this container.
    pub(super) fn enter(&mut self, container: Container) {
        self.containers.push(container);
        self.line = None;
    }

    pub(super) fn leave(&mut self) {
        self.containers.pop();
        self.line = None;
    }

    /// Number of spaces between the containers and a block that begins at `offset`.
    pub(super) fn indentation(&mut self, offset: u32) -> Result<usize, SourceError> {
        let content = self.content(offset)?;
        if offset <= content {
            return Ok(0);
        }
        let between = self.source.slice(ByteSpan::new(content, offset)?)?;
        // Otherwise the line also begins the block around this one.
        let is_blank = between.bytes().all(|byte| byte == b' ');
        Ok(if is_blank { between.len() } else { 0 })
    }

    /// Returns whether something at `offset` belongs to a container and not to its content.
    fn is_prefix(&mut self, offset: u32) -> Result<bool, SourceError> {
        Ok(!self.containers.is_empty() && offset < self.content(offset)?)
    }

    /// First byte that the containers leave over in the line of `offset`.
    fn content(&mut self, offset: u32) -> Result<u32, SourceError> {
        let known = self.line;
        let known = known.filter(|line| line.start <= offset && offset <= line.end);
        let line = if let Some(line) = known {
            line
        } else {
            let number = self.source.position(offset)?.line();
            let range = self.source.line_range(number);
            let range = range.ok_or(SourceError::OutOfBounds { offset })?;
            let mut rest = self.source.slice(range)?;
            for container in &self.containers {
                rest = &rest[container.prefix(rest)..];
            }
            let line = Line {
                start: range.start(),
                content: range.end() - u32::try_from(rest.len()).unwrap_or_default(),
                end: range.end(),
            };
            *self.line.insert(line)
        };
        Ok(line.content)
    }

    /// Starts a text that has nothing to do with the one before.
    pub(super) fn separate(&mut self) {
        self.is_separated = !self.field.text.is_empty();
    }

    /// Separates words that are not next to each other in the source.
    pub(super) fn space(&mut self) -> Result<(), SourceError> {
        self.close()?;
        if !self.is_separated && !self.field.text.is_empty() && !self.field.text.ends_with(' ') {
            self.field.text.push(' ');
        }
        Ok(())
    }

    /// Adds source as it is.
    pub(super) fn copy(&mut self, span: ByteSpan) -> Result<(), SourceError> {
        let raw = self.source.slice(span)?;
        let mut characters = raw.char_indices().peekable();
        while let Some((index, character)) = characters.next() {
            let mut end = index + character.len_utf8();
            if character == '\r'
                && let Some((next, _)) = characters.next_if(|(_, next)| *next == '\n')
            {
                end = next + 1;
            }
            let unit = ByteSpan::new(span.start() + offset(index)?, span.start() + offset(end)?)?;
            self.unit(&raw[index..end], unit)?;
        }
        Ok(())
    }

    /// Adds text that render has taken out of `span`.
    pub(super) fn decoded(
        &mut self,
        text: &MaterializedText,
        span: ByteSpan,
    ) -> Result<(), SourceError> {
        let Some(map) = &text.source_map else {
            return self.copy(span);
        };
        let ends = text.text.char_indices().map(|(index, _)| index).skip(1);
        let mut start = 0;
        for end in ends.chain([text.text.len()]) {
            // Without an offset the next character belongs to the same entity.
            if let Some(unit) = map.source_span(start, end) {
                self.unit(&text.text[start..end], unit)?;
                start = end;
            }
        }
        Ok(())
    }

    /// Adds text that is known to come from somewhere in `span`.
    pub(super) fn opaque(&mut self, text: &str, span: ByteSpan) -> Result<(), SourceError> {
        if text.is_empty() {
            return Ok(());
        }
        self.close()?;
        let start = self.push(text)?;
        let source = self.position(span.start())?;
        let source = self.span_to(source, span.end())?;
        self.field.segments.push(TextSegment {
            text: start..offset(self.field.text.len())?,
            source,
            is_linear: false,
        });
        Ok(())
    }

    pub(super) fn finish(mut self) -> Result<FieldText, SourceError> {
        self.close()?;
        Ok(self.field)
    }

    /// Adds the smallest text that has a source range of its own.
    fn unit(&mut self, text: &str, span: ByteSpan) -> Result<(), SourceError> {
        let raw = self.source.slice(span)?;
        if matches!(raw, "\n" | "\r\n") {
            // The lines of a text are separate segments.
            return self.space();
        }
        if self.is_prefix(span.start())? {
            return Ok(());
        }
        let mut characters = text.chars();
        let is_single = characters.next().is_some_and(|only| clean(only) == only)
            && characters.next().is_none();
        if text != raw || !is_single {
            return self.opaque(text, span);
        }
        let next = self.open.filter(|(_, end)| *end == span.start());
        let start = match next {
            Some((start, _)) if !self.is_separated => start,
            _ => {
                self.close()?;
                let text = self.push("")?;
                let position = self.position(span.start())?;
                // Completed when the segment is closed.
                let source = self.span_to(position, span.start())?;
                self.field.segments.push(TextSegment {
                    text: text..text,
                    source,
                    is_linear: true,
                });
                span.start()
            }
        };
        self.field.text.push_str(text);
        self.open = Some((start, span.end()));
        Ok(())
    }

    /// Ends the segment that can still grow.
    fn close(&mut self) -> Result<(), SourceError> {
        if let Some((start, end)) = self.open.take()
            && let Some(begun) = self.field.segments.last().map(|last| last.source.start())
        {
            let source = self.span_to(begun, end)?;
            if let Some(last) = self.field.segments.last_mut() {
                last.source = source;
                last.text.end = last.text.start + (end - start);
            }
        }
        Ok(())
    }

    /// Appends cleaned text and returns where it starts.
    fn push(&mut self, text: &str) -> Result<u32, SourceError> {
        if std::mem::take(&mut self.is_separated) {
            self.field.text.push(SEPARATOR);
        }
        let start = offset(self.field.text.len())?;
        self.field.text.extend(text.chars().map(clean));
        Ok(start)
    }

    fn span_to(&mut self, start: SourcePosition, end: u32) -> Result<SourceSpan, SourceError> {
        let position = self.position(end)?;
        SourceSpan::new(start, position).map_err(|_| SourceError::OutOfBounds { offset: end })
    }

    /// Same as [`SourceMap::position`], without counting a long line from its start every time.
    fn position(&mut self, offset: u32) -> Result<SourcePosition, SourceError> {
        let near = self.cursor;
        let near = near.filter(|last| last.offset <= offset && offset <= last.line_end);
        let next = if let Some(last) = near {
            let skipped = self.source.slice(ByteSpan::new(last.offset, offset)?)?;
            let skipped = u32::try_from(skipped.chars().count()).unwrap_or(u32::MAX);
            let column = last.position.column().saturating_add(skipped);
            let position = SourcePosition::new(last.position.line(), column);
            Cursor {
                offset,
                position: position.map_err(|_| SourceError::OutOfBounds { offset })?,
                line_end: last.line_end,
            }
        } else {
            let position = self.source.position(offset)?;
            let line = self.source.line_range(position.line());
            Cursor {
                offset,
                position,
                line_end: line.map_or(0, ByteSpan::end),
            }
        };
        self.cursor = Some(next);
        Ok(next.position)
    }
}

fn offset(index: usize) -> Result<u32, SourceError> {
    u32::try_from(index).map_err(|_| SourceError::TooLarge { size: index })
}

/// Replaces characters that the tokenizer or the marks of a highlight would trip over.
///
/// The tokenizer skips ASCII white space only. Any other white space would become a word.
fn clean(character: char) -> char {
    match character {
        '\n' | '\t' => character,
        _ if character.is_ascii_control() => ' ',
        _ if !character.is_ascii() && character.is_whitespace() => ' ',
        _ => character,
    }
}
