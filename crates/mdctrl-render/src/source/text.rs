//! Conversion of source ranges to normalized text.

use std::borrow::Cow;

use super::entities;
use super::map::SourceMap;
use super::span::{ByteSpan, SourceError};

/// Marks bytes inside a multi-byte character.
const INTERIOR: u32 = u32::MAX;

/// Longest source text scanned for one HTML entity reference, including `&` and `;`.
const MAX_ENTITY_BYTES: usize = 34;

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
        builder.push(
            if matches!(character, '\n' | '\r') {
                ' '
            } else {
                character
            },
            length,
        );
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

/// A contiguous source span and its normalized text for layout mapping.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct TextPiece {
    pub(crate) text: String,
    pub(crate) source: ByteSpan,
    pub(crate) transformed: bool,
}

fn piece(
    text: String,
    base: u32,
    start: usize,
    end: usize,
    transformed: bool,
) -> Result<TextPiece, SourceError> {
    let source_start = base
        .checked_add(u32::try_from(start).map_err(|_| SourceError::TooLarge { size: start })?)
        .ok_or(SourceError::TooLarge { size: start })?;
    let source_end = base
        .checked_add(u32::try_from(end).map_err(|_| SourceError::TooLarge { size: end })?)
        .ok_or(SourceError::TooLarge { size: end })?;
    Ok(TextPiece {
        text,
        source: ByteSpan::new(source_start, source_end)?,
        transformed,
    })
}

/// Splits normalized plain text into source-mapped conversion units.
pub(crate) fn plain_text_pieces(
    source_map: &SourceMap,
    span: ByteSpan,
) -> Result<Vec<TextPiece>, SourceError> {
    let raw = source_map.slice(span)?;
    let base = span.start();
    let mut pieces = Vec::new();
    let mut position = 0usize;
    while position < raw.len() {
        let rest = &raw[position..];
        if rest.starts_with("\r\n") {
            pieces.push(piece("\n".to_owned(), base, position, position + 2, true)?);
            position += 2;
            continue;
        }
        let character = rest
            .chars()
            .next()
            .ok_or(SourceError::OutOfBounds { offset: base })?;
        let length = character.len_utf8();
        if character == '\\' {
            let escaped = rest.get(1..).and_then(|text| text.chars().next());
            if let Some(escaped) = escaped.filter(char::is_ascii_punctuation) {
                let escaped_length = 1 + escaped.len_utf8();
                pieces.push(piece(
                    escaped.to_string(),
                    base,
                    position,
                    position + escaped_length,
                    true,
                )?);
                position += escaped_length;
                continue;
            }
        }
        if character == '&'
            && let Some((decoded, length)) = decode_entity(rest)
        {
            pieces.push(piece(
                decoded.into_owned(),
                base,
                position,
                position + length,
                true,
            )?);
            position += length;
            continue;
        }
        pieces.push(piece(
            character.to_string(),
            base,
            position,
            position + length,
            false,
        )?);
        position += length;
    }
    Ok(pieces)
}

/// Splits normalized inline code text into source-mapped conversion units.
pub(crate) fn code_span_text_pieces(
    source_map: &SourceMap,
    span: ByteSpan,
) -> Result<Vec<TextPiece>, SourceError> {
    let raw = source_map.slice(span)?;
    let base = span.start();
    let mut pieces = Vec::new();
    let mut position = 0usize;
    while position < raw.len() {
        let rest = &raw[position..];
        if rest.starts_with("\r\n") {
            pieces.push(piece(" ".to_owned(), base, position, position + 2, true)?);
            position += 2;
            continue;
        }
        let character = rest
            .chars()
            .next()
            .ok_or(SourceError::OutOfBounds { offset: base })?;
        let length = character.len_utf8();
        if matches!(character, '\n' | '\r') {
            pieces.push(piece(
                " ".to_owned(),
                base,
                position,
                position + length,
                true,
            )?);
            position += length;
            continue;
        }
        // Inline code keeps backslash escapes and entity syntax verbatim.
        pieces.push(piece(
            character.to_string(),
            base,
            position,
            position + length,
            false,
        )?);
        position += length;
    }
    let normalized: String = pieces.iter().map(|piece| piece.text.as_str()).collect();
    let padded = normalized.len() >= 2
        && normalized.starts_with(' ')
        && normalized.ends_with(' ')
        && normalized.contains(|character| character != ' ');
    if padded {
        trim_first_piece_character(&mut pieces);
        trim_last_piece_character(&mut pieces);
    }
    Ok(pieces)
}

fn trim_first_piece_character(pieces: &mut Vec<TextPiece>) {
    let Some(first) = pieces.first_mut() else {
        return;
    };
    let mut characters = first.text.chars();
    if characters.next() != Some(' ') {
        return;
    }
    let rest = characters.as_str().to_owned();
    if rest.is_empty() {
        pieces.remove(0);
    } else {
        first.text = rest;
    }
}

fn trim_last_piece_character(pieces: &mut Vec<TextPiece>) {
    let Some(last) = pieces.last_mut() else {
        return;
    };
    if !last.text.ends_with(' ') {
        return;
    }
    last.text.pop();
    if last.text.is_empty() {
        pieces.pop();
    }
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
            builder.push_decoded(&decoded, length);
            continue;
        }
        builder.push(character, length);
    }
    Ok(builder.finish())
}

/// Decodes the entity at the start of `text` and returns its source length.
fn decode_entity(text: &str) -> Option<(Cow<'static, str>, usize)> {
    let end = text
        .bytes()
        .take(MAX_ENTITY_BYTES)
        .position(|byte| byte == b';')?;
    let name = &text[1..end];
    if let Some(number) = name.strip_prefix('#') {
        let (digits, radix, limit) = match number.strip_prefix(['x', 'X']) {
            Some(digits) => (digits, 16, 6),
            None => (number, 10, 7),
        };
        let valid = !digits.is_empty()
            && digits.len() <= limit
            && if radix == 16 {
                digits.bytes().all(|byte| byte.is_ascii_hexdigit())
            } else {
                digits.bytes().all(|byte| byte.is_ascii_digit())
            };
        if !valid {
            return None;
        }
        let codepoint = u32::from_str_radix(digits, radix).ok()?;
        let decoded =
            if codepoint == 0 || codepoint > 0x10_FFFF || (0xD800..=0xDFFF).contains(&codepoint) {
                char::REPLACEMENT_CHARACTER
            } else {
                char::from_u32(codepoint).unwrap_or(char::REPLACEMENT_CHARACTER)
            };
        return Some((Cow::Owned(decoded.to_string()), end + 1));
    }
    entities::lookup(name).map(|decoded| (Cow::Borrowed(decoded), end + 1))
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
        let offset = self.source_offset();
        self.push_mapped(character, offset);
        self.position += source_length;
    }

    /// Appends a decoded entity, mapping every decoded character back into the entity range.
    fn push_decoded(&mut self, decoded: &str, source_length: usize) {
        let count = decoded.chars().count();
        if count == 0 {
            self.position += source_length;
            return;
        }
        if count == 1 {
            if let Some(character) = decoded.chars().next() {
                self.push(character, source_length);
            }
            return;
        }
        let start = self.source_offset();
        let mut characters = decoded.chars();
        if let Some(character) = characters.next() {
            self.push_mapped(character, start);
        }
        for character in characters {
            self.push_mapped(character, INTERIOR);
        }
        self.position += source_length;
    }

    fn push_mapped(&mut self, character: char, offset: u32) {
        self.offsets.push(offset);
        self.offsets
            .extend(std::iter::repeat_n(INTERIOR, character.len_utf8() - 1));
        self.text.push(character);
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
