//! Mapping between byte offsets and source positions.

use std::sync::Arc;

use mdctrl_protocol::SourcePosition;

use super::span::{ByteSpan, SourceError};

const BOM: &str = "\u{feff}";

/// Bytes between two entries of the character index.
const CHAR_INDEX_STEP: usize = 128;

/// Source text with a line index.
///
/// A leading byte order mark stays in the text but is not addressable. Lines end at LF, and a
/// preceding CR belongs to the line ending.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SourceMap {
    source: Arc<str>,
    line_starts: Vec<u32>,
    /// Number of characters that start before each multiple of [`CHAR_INDEX_STEP`], so that columns
    /// of long lines are not counted from the start of the line.
    char_index: Vec<u32>,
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
        let mut characters = 0;
        let char_index = std::iter::once(0)
            .chain(
                source
                    .as_bytes()
                    .as_chunks::<CHAR_INDEX_STEP>()
                    .0
                    .iter()
                    .map(|chunk| {
                        characters += count_chars(chunk);
                        characters
                    }),
            )
            .collect();
        Ok(Self {
            source,
            line_starts,
            char_index,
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
        let column = self.chars_before(end) - self.chars_before(start) + 1;
        let line = u32::try_from(line).map_err(|_| SourceError::OutOfBounds { offset })?;
        SourcePosition::new(line, column).map_err(|_| SourceError::OutOfBounds { offset })
    }

    /// Converts a position. The column after the last character is valid.
    pub fn offset(&self, position: SourcePosition) -> Result<u32, SourceError> {
        let invalid = || SourceError::InvalidPosition {
            line: position.line(),
            column: position.column(),
        };
        let range = self.line_range(position.line()).ok_or_else(invalid)?;
        let (start, end) = (range.start() as usize, range.end() as usize);
        let target = self
            .chars_before(start)
            .checked_add(position.column() - 1)
            .filter(|target| *target <= self.chars_before(end))
            .ok_or_else(invalid)?;
        // The last entry that is not after the target. The first entry is zero.
        let entry = self.char_index.partition_point(|count| *count <= target) - 1;
        let mut remaining = target - self.char_index[entry];
        let mut index = entry * CHAR_INDEX_STEP;
        let bytes = self.source.as_bytes();
        while index < end && (remaining > 0 || !starts_char(bytes[index])) {
            remaining -= u32::from(starts_char(bytes[index]));
            index += 1;
        }
        u32::try_from(index).map_err(|_| invalid())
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

    /// Number of characters that start before a byte offset.
    fn chars_before(&self, offset: usize) -> u32 {
        let entry = offset / CHAR_INDEX_STEP;
        let start = entry * CHAR_INDEX_STEP;
        self.char_index[entry] + count_chars(&self.source.as_bytes()[start..offset])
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

fn starts_char(byte: u8) -> bool {
    byte & 0xC0 != 0x80
}

fn count_chars(bytes: &[u8]) -> u32 {
    bytes.iter().map(|byte| u32::from(starts_char(*byte))).sum()
}
