//! Heading anchor generation and de-duplication.

use std::collections::HashSet;

/// Builds the normalized base anchor of a heading title.
pub(crate) fn base_anchor(title: &str) -> String {
    let mut anchor = String::new();
    let mut previous_dash = false;
    for character in title.chars() {
        let normalized = if character.is_whitespace() {
            Some('-')
        } else if character.is_ascii_uppercase() {
            Some(character.to_ascii_lowercase())
        } else if character.is_alphabetic()
            || character.is_numeric()
            || character == '-'
            || character == '_'
        {
            Some(character)
        } else {
            None
        };
        let Some(normalized) = normalized else {
            continue;
        };
        if normalized == '-' {
            if anchor.is_empty() || previous_dash {
                continue;
            }
            previous_dash = true;
        } else {
            previous_dash = false;
        }
        anchor.push(normalized);
    }
    while anchor.ends_with('-') {
        anchor.pop();
    }
    if anchor.is_empty() {
        "section".to_owned()
    } else {
        anchor
    }
}

/// Returns a document-unique anchor and whether a suffix was appended.
pub(crate) fn unique_anchor(base: &str, used: &mut HashSet<String>) -> (String, bool) {
    if used.insert(base.to_owned()) {
        return (base.to_owned(), false);
    }
    let mut suffix = 2u64;
    loop {
        let candidate = format!("{base}-{suffix}");
        if used.insert(candidate.clone()) {
            return (candidate, true);
        }
        suffix = suffix.saturating_add(1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalization_follows_heading_anchor_rules() {
        assert_eq!(base_anchor("  Hello, 世界!  "), "hello-世界");
        assert_eq!(base_anchor("A__B--C"), "a__b-c");
        assert_eq!(base_anchor("!!!"), "section");
        assert_eq!(base_anchor("Ä Title"), "Ä-title");
    }

    #[test]
    fn unique_anchors_avoid_existing_suffixes() {
        let mut used = HashSet::new();
        assert_eq!(unique_anchor("a", &mut used), ("a".to_owned(), false));
        assert_eq!(unique_anchor("a-2", &mut used), ("a-2".to_owned(), false));
        assert_eq!(unique_anchor("a", &mut used), ("a-3".to_owned(), true));
        assert_eq!(unique_anchor("a", &mut used), ("a-4".to_owned(), true));
    }
}
