//! Unicode width, grapheme and display-safety helpers.
//!
//! Document widths come from the server's `ViewLine` and `Span` fields. These
//! helpers are for local interface text and for validating server cells.

use std::borrow::Cow;

use unicode_segmentation::UnicodeSegmentation;
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

/// Width of one grapheme cluster in terminal cells, clamped to two.
pub fn grapheme_width(grapheme: &str) -> usize {
    UnicodeWidthStr::width(grapheme).min(2)
}

/// Width of a string as the sum of its grapheme clusters.
pub fn display_width(text: &str) -> usize {
    text.graphemes(true)
        .map(|grapheme| {
            let width = grapheme_width(grapheme);
            // A zero-width cluster at the start of a line takes no cell.
            width
        })
        .sum()
}

/// Returns the terminal width of a string, clamped to a column for tab stops.
fn scalar_width(c: char) -> usize {
    UnicodeWidthChar::width(c).unwrap_or(0).min(2)
}

/// Replaces untrusted control characters without breaking ordinary text.
///
/// The rules match the display-safety matrix:
/// - tabs expand to the next four-column tab stop;
/// - CRLF and LF become one space, a lone CR becomes `U+FFFD`;
/// - other C0, DEL, C1, and bidi control characters become `U+FFFD`;
/// - `U+2028` and `U+2029` become one space.
///
/// The returned value borrows the input when it is already safe, so repeated
/// calls are cheap and idempotent.
pub fn sanitize(text: &str) -> Cow<'_, str> {
    let mut chars = text.chars().peekable();
    let mut output: Option<String> = None;
    let mut column = 0usize;
    let mut offset = 0usize;

    while let Some(c) = chars.next() {
        let start = offset;
        offset += c.len_utf8();
        let replacement = match c {
            '\t' => {
                let spaces = 4 - (column % 4);
                column += spaces;
                let out = output.get_or_insert_with(|| {
                    let mut value = String::with_capacity(text.len() + spaces);
                    value.push_str(&text[..start]);
                    value
                });
                for _ in 0..spaces {
                    out.push(' ');
                }
                continue;
            }
            '\r' => {
                if chars.peek() == Some(&'\n') {
                    let newline = chars.next().unwrap_or('\n');
                    offset += newline.len_utf8();
                    column += 1;
                    let out = output.get_or_insert_with(|| {
                        let mut value = String::with_capacity(text.len());
                        value.push_str(&text[..start]);
                        value
                    });
                    out.push(' ');
                    continue;
                }
                '\u{FFFD}'
            }
            '\n' | '\u{2028}' | '\u{2029}' => {
                column += 1;
                let out = output.get_or_insert_with(|| {
                    let mut value = String::with_capacity(text.len());
                    value.push_str(&text[..start]);
                    value
                });
                out.push(' ');
                continue;
            }
            '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}' => '\u{FFFD}',
            c if c.is_control() => '\u{FFFD}',
            _ => {
                column += scalar_width(c);
                if let Some(out) = output.as_mut() {
                    out.push(c);
                }
                continue;
            }
        };
        column += scalar_width(replacement);
        let out = output.get_or_insert_with(|| {
            let mut value = String::with_capacity(text.len() + 3);
            value.push_str(&text[..start]);
            value
        });
        out.push(replacement);
    }

    match output {
        Some(value) => Cow::Owned(value),
        None => Cow::Borrowed(text),
    }
}

/// Truncates safe text at a grapheme boundary and appends an ellipsis when
/// something was removed. The result never exceeds `max_width` cells.
pub fn truncate_to_width(text: &str, max_width: usize, ellipsis: &str) -> String {
    if max_width == 0 {
        return String::new();
    }
    let sanitized = sanitize(text);
    if display_width(&sanitized) <= max_width {
        return sanitized.into_owned();
    }
    let ellipsis_width = display_width(ellipsis);
    if ellipsis_width > max_width {
        return String::new();
    }
    let limit = max_width - ellipsis_width;
    let mut result = String::new();
    let mut used = 0usize;
    for grapheme in sanitized.graphemes(true) {
        let width = grapheme_width(grapheme);
        if used + width > limit {
            break;
        }
        if width == 0 && result.is_empty() {
            continue;
        }
        result.push_str(grapheme);
        used += width;
    }
    result.push_str(ellipsis);
    result
}

/// Pads or truncates text to exactly `width` cells for local UI labels.
pub fn fit_width(text: &str, width: usize) -> String {
    if width == 0 {
        return String::new();
    }
    let mut value = truncate_to_width(text, width, "…");
    let used = display_width(&value);
    if used < width {
        value.extend(std::iter::repeat_n(' ', width - used));
    }
    value
}

#[cfg(test)]
mod tests {
    use super::*;

    fn safe(text: &str) -> String {
        sanitize(text).into_owned()
    }

    #[test]
    fn clean_text_is_borrowed_without_allocation() {
        let input = "plain 中文 e\u{301}";
        assert!(matches!(sanitize(input), Cow::Borrowed(_)));
    }

    #[test]
    fn control_characters_are_replaced_by_the_display_safety_rules() {
        assert_eq!(safe("\u{1b}[31m"), "\u{FFFD}[31m");
        assert_eq!(safe("\u{7}"), "\u{FFFD}");
        assert_eq!(safe("\u{7f}"), "\u{FFFD}");
        assert_eq!(safe("\u{9b}"), "\u{FFFD}");
        assert_eq!(safe("\u{202e}"), "\u{FFFD}");
        assert_eq!(safe("\u{2066}"), "\u{FFFD}");
        assert_eq!(safe("a\rb"), "a\u{FFFD}b");
        assert_eq!(safe("a\r\nb"), "a b");
        assert_eq!(safe("a\nb"), "a b");
        assert_eq!(safe("a\u{2028}b"), "a b");
        assert_eq!(safe("a\u{2029}b"), "a b");
    }

    #[test]
    fn tabs_expand_to_the_next_four_column_stop() {
        assert_eq!(safe("\t"), "    ");
        assert_eq!(safe("a\tb"), "a   b");
        assert_eq!(safe("abcd\tx"), "abcd    x");
        assert_eq!(safe("中\tx"), "中  x");
    }

    #[test]
    fn sanitize_is_idempotent() {
        for input in [
            "plain",
            "\u{1b}[31mred\u{7f}",
            "a\rb\r\nc\nd",
            "\t中\t",
            "\u{202e}x\u{202f}",
        ] {
            let once = safe(input);
            assert_eq!(safe(&once), once, "input {input:?}");
        }
    }

    #[test]
    fn grapheme_widths_handle_cjk_combining_emoji_and_zwj() {
        assert_eq!(display_width("中文"), 4);
        assert_eq!(display_width("e\u{301}"), 1);
        assert_eq!(display_width("😀"), 2);
        assert_eq!(display_width("👨\u{200d}👩\u{200d}👧"), 2);
        assert_eq!(display_width("·"), 1);
    }

    #[test]
    fn truncation_does_not_split_graphemes_and_fits_the_limit() {
        let value = truncate_to_width("中文abc", 5, "…");
        assert!(display_width(&value) <= 5);
        assert!(value.ends_with('…'));
        let value = truncate_to_width("e\u{301}xy", 2, "…");
        assert_eq!(value, "e\u{301}…");
        assert_eq!(truncate_to_width("abc", 0, "…"), "");
        assert_eq!(truncate_to_width("abc", 3, "…"), "abc");
    }

    #[test]
    fn fit_width_pads_and_never_overflows() {
        assert_eq!(fit_width("中", 4), "中  ");
        assert_eq!(display_width(&fit_width("abcd", 3)), 3);
    }

    mod properties {
        use proptest::prelude::*;

        use super::*;

        proptest! {
            #[test]
            fn display_width_is_the_sum_of_grapheme_widths(text in ".{0,64}") {
                let expected: usize = text.graphemes(true).map(grapheme_width).sum();
                prop_assert_eq!(display_width(&text), expected);
            }

            #[test]
            fn sanitize_is_idempotent_and_removes_control_and_bidi_characters(text in ".{0,64}") {
                let once = sanitize(&text);
                let twice = sanitize(&once);
                prop_assert_eq!(once.as_ref(), twice.as_ref());
                let no_control = once.chars().all(|c| !c.is_control());
                let no_bidi = once
                    .chars()
                    .all(|c| !matches!(c, '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}'));
                prop_assert!(no_control);
                prop_assert!(no_bidi);
            }

            #[test]
            fn truncation_never_exceeds_the_width_and_stays_safe(
                text in ".{0,64}",
                width in 0usize..40,
            ) {
                let truncated = truncate_to_width(&text, width, "…");
                prop_assert!(display_width(&truncated) <= width);
                prop_assert!(truncated.chars().all(|c| !c.is_control()));
            }
        }
    }
}
