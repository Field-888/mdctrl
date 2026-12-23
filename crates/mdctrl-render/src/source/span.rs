//! Byte ranges.

/// Half-open byte range in a source text.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Hash)]
pub struct ByteSpan {
    start: u32,
    end: u32,
}

impl ByteSpan {
    /// Builds a range, rejecting an end before the start.
    pub fn new(start: u32, end: u32) -> Result<Self, SourceError> {
        if start > end {
            return Err(SourceError::InvalidSpan { start, end });
        }
        Ok(Self { start, end })
    }

    /// First byte.
    pub fn start(self) -> u32 {
        self.start
    }

    /// First byte after the range.
    pub fn end(self) -> u32 {
        self.end
    }

    /// Length in bytes.
    pub fn len(self) -> u32 {
        self.end - self.start
    }

    /// Returns whether the range is empty.
    pub fn is_empty(self) -> bool {
        self.start == self.end
    }
}

/// Invalid access to a source text.
#[derive(Clone, Debug, Eq, PartialEq, thiserror::Error)]
pub enum SourceError {
    /// Offsets do not fit into 32 bits.
    #[error("source is too large: {size} bytes")]
    TooLarge {
        /// Source size.
        size: usize,
    },
    /// The range ends before it starts.
    #[error("invalid byte span: {start}..{end}")]
    InvalidSpan {
        /// First byte.
        start: u32,
        /// First byte after the range.
        end: u32,
    },
    /// The line or column does not exist.
    #[error("invalid source position: {line}:{column}")]
    InvalidPosition {
        /// One-based line.
        line: u32,
        /// One-based column.
        column: u32,
    },
    /// The offset lies outside the content.
    #[error("byte offset is out of bounds: {offset}")]
    OutOfBounds {
        /// Byte offset.
        offset: u32,
    },
    /// The offset lies inside a character.
    #[error("byte offset is not a character boundary: {offset}")]
    NotCharBoundary {
        /// Byte offset.
        offset: u32,
    },
}
