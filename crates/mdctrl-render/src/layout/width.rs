//! Grapheme widths, control-character sanitizing and break predicates.

use unicode_segmentation::UnicodeSegmentation;
use unicode_width::UnicodeWidthStr;

/// Fixed tab stop width in terminal cells.
pub(crate) const TAB_STOP: u32 = 4;

/// Splits text into extended grapheme clusters.
pub(crate) fn graphemes(text: &str) -> Vec<&str> {
    UnicodeSegmentation::graphemes(text, true).collect()
}

/// Returns the display width of one extended grapheme cluster.
pub(crate) fn grapheme_width(grapheme: &str) -> u32 {
    u32::try_from(UnicodeWidthStr::width(grapheme)).unwrap_or(u32::MAX)
}

/// Returns the sum of grapheme cluster widths.
pub(crate) fn text_width(text: &str) -> u32 {
    graphemes(text).into_iter().fold(0u32, |total, grapheme| {
        total.saturating_add(grapheme_width(grapheme))
    })
}

/// Applies the layout display sanitization table to one scalar.
///
/// The boolean is true when the character belongs to the control-character
/// classes that produce `layout.control_character`.
pub(crate) fn sanitize_char(character: char) -> (char, bool) {
    let code = u32::from(character);
    let control = (code <= 0x1F && !matches!(character, '\t' | '\n' | '\r'))
        || character == '\u{7F}'
        || (0x80..=0x9F).contains(&code)
        || (0x202A..=0x202E).contains(&code)
        || (0x2066..=0x2069).contains(&code);
    if control {
        return ('\u{FFFD}', true);
    }
    if character == '\r' {
        return ('\u{FFFD}', true);
    }
    if matches!(character, '\u{2028}' | '\u{2029}') {
        return (' ', false);
    }
    (character, false)
}

/// Returns whether any scalar is a CJK character.
pub(crate) fn is_cjk(text: &str) -> bool {
    text.chars().any(is_cjk_char)
}

fn is_cjk_char(character: char) -> bool {
    let code = u32::from(character);
    matches!(
        code,
        0x1100..=0x11FF
            | 0x2E80..=0x2FFF
            | 0x3000..=0x303F
            | 0x3040..=0x30FF
            | 0x3100..=0x31FF
            | 0x3200..=0x4DBF
            | 0x4E00..=0x9FFF
            | 0xA960..=0xA97F
            | 0xAC00..=0xD7AF
            | 0xF900..=0xFAFF
            | 0xFE30..=0xFE4F
            | 0xFF00..=0xFFEF
            | 0x1F200..=0x1F2FF
            | 0x20000..=0x2FA1F
            | 0x30000..=0x3134F
    )
}

/// Returns whether a grapheme is whitespace.
pub(crate) fn is_whitespace(grapheme: &str) -> bool {
    !grapheme.is_empty() && grapheme.chars().all(char::is_whitespace)
}

/// Returns whether a grapheme is an opening punctuation mark.
pub(crate) fn is_opening_punctuation(grapheme: &str) -> bool {
    grapheme.chars().any(|character| {
        matches!(
            character,
            '(' | '['
                | '{'
                | '（'
                | '［'
                | '｛'
                | '〈'
                | '《'
                | '「'
                | '『'
                | '【'
                | '〔'
                | '〖'
                | '“'
                | '‘'
        )
    })
}

/// Returns whether a grapheme is a closing punctuation mark.
pub(crate) fn is_closing_punctuation(grapheme: &str) -> bool {
    grapheme.chars().any(|character| {
        matches!(
            character,
            ')' | ']'
                | '}'
                | '）'
                | '］'
                | '｝'
                | '〉'
                | '》'
                | '」'
                | '』'
                | '】'
                | '〕'
                | '〗'
                | '，'
                | '。'
                | '、'
                | '；'
                | '：'
                | '！'
                | '？'
                | ','
                | '.'
                | ';'
                | ':'
                | '!'
                | '?'
                | '…'
                | '”'
                | '’'
        )
    })
}

/// Returns whether a grapheme is punctuation relevant to kinsoku grouping.
pub(crate) fn is_punctuation(grapheme: &str) -> bool {
    is_opening_punctuation(grapheme) || is_closing_punctuation(grapheme)
}
