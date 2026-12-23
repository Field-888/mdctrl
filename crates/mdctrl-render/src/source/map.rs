//! Mapping between byte offsets and source positions.

use std::sync::Arc;

use mdctrl_protocol::SourcePosition;

use super::span::{ByteSpan, SourceError};

const BOM: &str = "\u{feff}";

/// Source text with a line index.
///
/// A leading byte order mark stays in the text but is not addressable. Lines end at LF, and a
/// preceding CR belongs to the line ending.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SourceMap {
    source: Arc<str>,
    line_starts: Vec<u32>,
    content_start: u32,
}

impl SourceMap {
    /// Indexes a source text.
    pub fn new(source: Arc<str>) -> Result<Self, SourceError> {
        if u32::try_from(source.len()).is_err() {
            return Err(SourceError::TooLarge { size: source.len() });
        }
        let content_start = if source.starts_with(BOM) { 3 } else { 0 };
        let after_newlines = (1..)
            .zip(source.bytes())
            .filter_map(|(next, byte)| (byte == b'\n').then_some(next));
        let line_starts = std::iter::once(content_start)
            .chain(after_newlines)
            .collect();
        Ok(Self {
            source,
            line_starts,
            content_start,
        })
    }

    /// Returns the whole text, including a byte order mark.
    pub fn as_str(&self) -> &str {
        &self.source
    }

    /// Returns the text of a range.
    pub fn slice(&self, span: ByteSpan) -> Result<&str, SourceError> {
        let start = self.check_offset(span.start())?;
        let end = self.check_offset(span.end())?;
        Ok(&self.source[start..end])
    }

    /// Converts a byte offset. An offset inside a line ending maps to the end of the line.
    pub fn position(&self, offset: u32) -> Result<SourcePosition, SourceError> {
        let index = self.check_offset(offset)?;
        let line = self
            .line_starts
            .partition_point(|start| *start <= offset)
            .max(1);
        let start = self.line_starts[line - 1] as usize;
        let end = self.line_end(line - 1).min(index);
        let column = self.source[start..end].chars().count() + 1;
        let out_of_bounds = |_| SourceError::OutOfBounds { offset };
        let line = u32::try_from(line).map_err(out_of_bounds)?;
        let column = u32::try_from(column).map_err(out_of_bounds)?;
        SourcePosition::new(line, column).map_err(|_| SourceError::OutOfBounds { offset })
    }

    /// Converts a position. The column after the last character is valid.
    pub fn offset(&self, position: SourcePosition) -> Result<u32, SourceError> {
        let invalid = || SourceError::InvalidPosition {
            line: position.line(),
            column: position.column(),
        };
        let range = self.line_range(position.line()).ok_or_else(invalid)?;
        let text = self.slice(range)?;
        let skipped = position.column() as usize - 1;
        let length = text
            .char_indices()
            .map(|(index, _)| index)
            .chain([text.len()])
            .nth(skipped)
            .and_then(|index| u32::try_from(index).ok())
            .ok_or_else(invalid)?;
        Ok(range.start() + length)
    }

    /// Returns the range of a one-based line without its line ending.
    pub fn line_range(&self, line: u32) -> Option<ByteSpan> {
        let index = (line as usize).checked_sub(1)?;
        let start = *self.line_starts.get(index)?;
        let end = u32::try_from(self.line_end(index)).ok()?;
        ByteSpan::new(start, end).ok()
    }

    /// Number of lines. A trailing newline adds an empty line.
    pub fn line_count(&self) -> u32 {
        // One line start exists per `\n` byte plus one, and the length fits into 32 bits.
        u32::try_from(self.line_starts.len()).unwrap_or(u32::MAX)
    }

    fn line_end(&self, index: usize) -> usize {
        let Some(next) = self.line_starts.get(index + 1) else {
            return self.source.len();
        };
        let line = &self.source[self.line_starts[index] as usize..*next as usize - 1];
        *next as usize - 1 - usize::from(line.ends_with('\r'))
    }

    fn check_offset(&self, offset: u32) -> Result<usize, SourceError> {
        let index = offset as usize;
        if offset < self.content_start || index > self.source.len() {
            return Err(SourceError::OutOfBounds { offset });
        }
        if !self.source.is_char_boundary(index) {
            return Err(SourceError::NotCharBoundary { offset });
        }
        Ok(index)
    }
}
