//! Conversion of source ranges to normalized text.

use super::map::SourceMap;
use super::span::{ByteSpan, SourceError};

/// Marks bytes inside a multi-byte character.
const INTERIOR: u32 = u32::MAX;

/// Maps offsets of normalized text back to the source.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TextSourceMap {
    offsets: Vec<u32>,
}

impl TextSourceMap {
    /// Returns the source offset of a character boundary in the normalized text.
    pub fn source_offset(&self, normalized_offset: usize) -> Option<u32> {
        self.offsets
            .get(normalized_offset)
            .copied()
            .filter(|offset| *offset != INTERIOR)
    }

    /// Returns the source range of a byte range in the normalized text.
    pub fn source_span(&self, normalized_start: usize, normalized_end: usize) -> Option<ByteSpan> {
        let start = self.source_offset(normalized_start)?;
        let end = self.source_offset(normalized_end)?;
        ByteSpan::new(start, end).ok()
    }
}

/// Normalized text of a source range.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct MaterializedText {
    /// Normalized text.
    pub text: String,
    /// Offset mapping. Absent when the text equals the source range.
    pub source_map: Option<TextSourceMap>,
}

/// Decodes escapes and entities and normalizes line endings to LF.
pub fn plain_text(source: &SourceMap, span: ByteSpan) -> Result<MaterializedText, SourceError> {
    decode(source, span)
}

/// Converts line endings to spaces and removes one space on each side of a padded code span.
pub fn code_span_text(source: &SourceMap, span: ByteSpan) -> Result<MaterializedText, SourceError> {
    let raw = source.slice(span)?;
    let mut builder = Builder::new(raw, span.start());
    while let Some((character, length)) = builder.next_character() {
        builder.push(if character == '\n' { ' ' } else { character }, length);
    }
    let is_padded = builder.text.len() >= 2
        && builder.text.starts_with(' ')
        && builder.text.ends_with(' ')
        && builder.text.contains(|character| character != ' ');
    if is_padded {
        builder.text.pop();
        builder.text.remove(0);
        builder.offsets.remove(0);
        // The closing space starts where the kept text ends.
        let end = builder.offsets.pop();
        return Ok(builder.finish_at(end.unwrap_or(span.end())));
    }
    Ok(builder.finish())
}

/// Decodes escapes and entities of a link target.
pub fn link_target_text(
    source: &SourceMap,
    span: ByteSpan,
) -> Result<MaterializedText, SourceError> {
    decode(source, span)
}

/// Decodes escapes and entities of a code fence info string.
pub fn info_string_text(
    source: &SourceMap,
    span: ByteSpan,
) -> Result<MaterializedText, SourceError> {
    decode(source, span)
}

/// Copies HTML, formula or front matter source unchanged.
pub fn raw_text(source: &SourceMap, span: ByteSpan) -> Result<MaterializedText, SourceError> {
    Ok(MaterializedText {
        text: source.slice(span)?.to_owned(),
        source_map: None,
    })
}

/// Collapses whitespace and lowercases a link or footnote label for comparison.
pub fn normalize_label(raw: &str) -> String {
    raw.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase()
}

fn decode(source: &SourceMap, span: ByteSpan) -> Result<MaterializedText, SourceError> {
    let raw = source.slice(span)?;
    let mut builder = Builder::new(raw, span.start());
    while let Some((character, length)) = builder.next_character() {
        let rest = builder.rest();
        if character == '\\' {
            let escaped = rest[1..].chars().next();
            if let Some(escaped) = escaped.filter(char::is_ascii_punctuation) {
                builder.push(escaped, 2);
                continue;
            }
        }
        if character == '&'
            && let Some((decoded, length)) = decode_entity(rest)
        {
            builder.push(decoded, length);
            continue;
        }
        builder.push(character, length);
    }
    Ok(builder.finish())
}

/// Decodes the entity at the start of `text` and returns its source length.
///
/// Placeholder (FD-08): only numeric references and the most common names are decoded. The full
/// HTML table comes with the parser dependency. Other names stay as written.
fn decode_entity(text: &str) -> Option<(char, usize)> {
    let end = text.bytes().take(12).position(|byte| byte == b';')?;
    let name = &text[1..end];
    let decoded = if let Some(number) = name.strip_prefix('#') {
        let (digits, radix, limit) = match number.strip_prefix(['x', 'X']) {
            Some(digits) => (digits, 16, 6),
            None => (number, 10, 7),
        };
        let is_number = !digits.is_empty()
            && digits.len() <= limit
            && digits.chars().all(|digit| digit.is_digit(radix));
        if !is_number {
            return None;
        }
        u32::from_str_radix(digits, radix)
            .ok()
            .and_then(char::from_u32)
            .filter(|character| *character != '\0')
            .unwrap_or(char::REPLACEMENT_CHARACTER)
    } else {
        match name {
            "amp" => '&',
            "lt" => '<',
            "gt" => '>',
            "quot" => '"',
            "apos" => '\'',
            "nbsp" => '\u{a0}',
            _ => return None,
        }
    };
    Some((decoded, end + 1))
}

struct Builder<'a> {
    raw: &'a str,
    base: u32,
    position: usize,
    text: String,
    offsets: Vec<u32>,
}

impl<'a> Builder<'a> {
    fn new(raw: &'a str, base: u32) -> Self {
        Self {
            raw,
            base,
            position: 0,
            text: String::with_capacity(raw.len()),
            offsets: Vec::with_capacity(raw.len() + 1),
        }
    }

    fn rest(&self) -> &'a str {
        &self.raw[self.position..]
    }

    /// Reads the next character, treating CRLF as one LF. Does not advance.
    fn next_character(&self) -> Option<(char, usize)> {
        let rest = self.rest();
        if rest.starts_with("\r\n") {
            return Some(('\n', 2));
        }
        let character = rest.chars().next()?;
        Some((character, character.len_utf8()))
    }

    /// Appends a character that came from `source_length` source bytes.
    fn push(&mut self, character: char, source_length: usize) {
        self.offsets.push(self.source_offset());
        self.offsets
            .extend(std::iter::repeat_n(INTERIOR, character.len_utf8() - 1));
        self.text.push(character);
        self.position += source_length;
    }

    /// Source offset of the current position.
    fn source_offset(&self) -> u32 {
        // The position is bounded by the length of the source, which fits into 32 bits.
        self.base + u32::try_from(self.position).unwrap_or(u32::MAX - self.base)
    }

    fn finish(self) -> MaterializedText {
        let end = self.source_offset();
        self.finish_at(end)
    }

    fn finish_at(mut self, end: u32) -> MaterializedText {
        self.offsets.push(end);
        let is_unchanged = self.text == self.raw;
        MaterializedText {
            text: self.text,
            source_map: (!is_unchanged).then_some(TextSourceMap {
                offsets: self.offsets,
            }),
        }
    }
}
