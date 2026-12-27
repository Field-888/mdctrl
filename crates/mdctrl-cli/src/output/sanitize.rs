//! Display-safety replacement for untrusted text in human-readable output.

/// Replaces control, line-breaking, and bidi characters without changing
/// ordinary text. Tabs expand to the next four-column stop.
pub(crate) fn sanitize(text: &str) -> String {
    let mut result = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    let mut column = 0usize;
    while let Some(c) = chars.next() {
        match c {
            '\t' => {
                let spaces = 4 - (column % 4);
                for _ in 0..spaces {
                    result.push(' ');
                }
                column += spaces;
            }
            '\r' => {
                if chars.peek() == Some(&'\n') {
                    chars.next();
                    result.push(' ');
                    column += 1;
                } else {
                    push_replacement(&mut result, &mut column);
                }
            }
            '\n' | '\u{2028}' | '\u{2029}' => {
                result.push(' ');
                column += 1;
            }
            '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}' => {
                push_replacement(&mut result, &mut column);
            }
            c if c.is_control() => push_replacement(&mut result, &mut column),
            c => {
                result.push(c);
                column += scalar_width(c);
            }
        }
    }
    result
}

fn push_replacement(result: &mut String, column: &mut usize) {
    result.push('\u{FFFD}');
    *column += 1;
}

fn scalar_width(c: char) -> usize {
    if matches!(
        c as u32,
        0x0300..=0x036F
            | 0x1AB0..=0x1AFF
            | 0x1DC0..=0x1DFF
            | 0x20D0..=0x20FF
            | 0xFE20..=0xFE2F
    ) {
        0
    } else if matches!(
        c as u32,
        0x1100..=0x115F
            | 0x2E80..=0xA4CF
            | 0xAC00..=0xD7A3
            | 0xF900..=0xFAFF
            | 0xFE10..=0xFE6F
            | 0xFF00..=0xFF60
            | 0xFFE0..=0xFFE6
            | 0x1F300..=0x1FAFF
            | 0x20000..=0x3FFFD
    ) {
        2
    } else {
        1
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn control_and_bidi_characters_are_replaced() {
        assert_eq!(sanitize("a\u{1b}[31m"), "a\u{FFFD}[31m");
        assert_eq!(sanitize("a\u{7}b"), "a\u{FFFD}b");
        assert_eq!(sanitize("a\u{7f}b"), "a\u{FFFD}b");
        assert_eq!(sanitize("a\u{9b}b"), "a\u{FFFD}b");
        assert_eq!(sanitize("a\u{202e}b"), "a\u{FFFD}b");
        assert_eq!(sanitize("a\rb"), "a\u{FFFD}b");
        assert_eq!(sanitize("a\r\nb"), "a b");
        assert_eq!(sanitize("a\nb"), "a b");
        assert_eq!(sanitize("a\u{2028}b"), "a b");
        assert_eq!(sanitize("a\tb"), "a   b");
    }

    #[test]
    fn sanitize_is_idempotent() {
        for input in [
            "plain",
            "\u{1b}[31mred\u{7f}",
            "a\rb\r\nc",
            "あ\tb",
            "\u{202e}x",
        ] {
            let once = sanitize(input);
            assert_eq!(sanitize(&once), once);
        }
    }
}
