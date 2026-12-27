//! Removes from diagnostics what must not be stored: secrets, addresses and foreign paths.
//!
//! The texts of other libraries cannot be trusted to leave these out. The rules rather hide too much
//! than too little, because a diagnostic stays useful without a value.

use std::path::Path;

use crate::dispatch::replace_paths;

/// Longest text of one field in bytes.
pub(super) const MAX_TEXT: usize = 4 * 1024;
/// Longest text that is looked at. Nothing after it can reach the result.
const MAX_INPUT: usize = 64 * 1024;

const OUTSIDE: &str = "<outside-workspace>";
const SECRET: &str = "<secret>";
const EMAIL: &str = "<email>";
/// Everything from here on is a key.
const KEY_BLOCK: &str = "-----BEGIN";

/// Beginnings of well-known kinds of keys.
const PREFIXES: &[&str] = &[
    "sk-",
    "sk_",
    "rk_",
    "pk_live_",
    "ghp_",
    "gho_",
    "ghu_",
    "ghs_",
    "ghr_",
    "github_pat_",
    "glpat-",
    "xoxa-",
    "xoxb-",
    "xoxp-",
    "xoxs-",
    "AKIA",
    "ASIA",
    "AIza",
    "npm_",
    "hf_",
];

/// Ends of names whose values are secret.
const NAMES: &[&str] = &[
    "password",
    "passwd",
    "passphrase",
    "secret",
    "token",
    "apikey",
    "accesskey",
    "secretkey",
    "privatekey",
    "credential",
    "credentials",
    "authorization",
    "cookie",
];

/// Prepares texts for the log of one workspace.
#[derive(Clone, Debug, Default)]
pub(super) struct Cleaner {
    /// Spellings of the root, longest first.
    roots: Vec<String>,
}

impl Cleaner {
    pub(super) fn new(root: &Path) -> Self {
        let root = root.to_string_lossy();
        let root = root.trim_end_matches(['/', '\\']);
        let mut roots = vec![root.to_owned()];
        // A canonical path on Windows has this prefix, but most messages do not show it.
        roots.extend(root.strip_prefix(r"\\?\").map(str::to_owned));
        roots.retain(|root| !root.is_empty());
        Self { roots }
    }

    /// Returns the text in a single line without anything that must not be stored.
    pub(super) fn clean(&self, text: &str) -> String {
        let is_cut = text.len() > MAX_INPUT;
        let text = &text[..text.floor_char_boundary(MAX_INPUT)];
        let mut text = text.to_owned();
        for root in &self.roots {
            text = strip_root(&text, root);
        }
        let text = replace_paths(&text, |_| OUTSIDE.to_owned());
        shorten(escape(&hide_secrets(&text)), is_cut)
    }

    /// Prepares a path that is relative to the workspace. Its names stay as they are.
    pub(super) fn clean_path(path: &str) -> String {
        shorten(escape(path), false)
    }
}

/// Makes the paths below the root relative.
fn strip_root(text: &str, root: &str) -> String {
    let mut output = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(start) = rest.find(root) {
        let (before, found) = rest.split_at(start);
        let after = &found[root.len()..];
        output.push_str(before);
        let continues = |character: char| {
            character.is_alphanumeric() || matches!(character, '_' | '-' | '.' | '/' | '\\')
        };
        let is_whole = !output.ends_with(continues);
        if is_whole && after.starts_with(['/', '\\']) {
            rest = &after[1..];
            if !rest.starts_with(continues) {
                output.push('.');
            }
        } else if is_whole && !after.starts_with(continues) {
            output.push('.');
            rest = after;
        } else {
            output.push_str(root);
            rest = after;
        }
    }
    output.push_str(rest);
    output
}

fn is_delimiter(character: char) -> bool {
    character.is_whitespace()
        || matches!(
            character,
            '"' | '\''
                | '`'
                | ','
                | ';'
                | '('
                | ')'
                | '<'
                | '>'
                | '['
                | ']'
                | '{'
                | '}'
                | '|'
                | '?'
                | '&'
                | '#'
        )
}

/// Replaces keys, values of secret names, and addresses.
fn hide_secrets(text: &str) -> String {
    let mut output = String::with_capacity(text.len());
    let mut rest = text;
    // The next word is a secret, or a part of what names one.
    let mut hides_next = false;
    while let Some(first) = rest.chars().next() {
        if is_delimiter(first) {
            rest = &rest[first.len_utf8()..];
            output.push(first);
            // A quoted secret ends with its quote and may contain spaces.
            if hides_next && matches!(first, '"' | '\'' | '`') {
                let is_name_end = rest.trim_start().starts_with([':', '=']);
                if let Some(end) = rest.find(first).filter(|_| !is_name_end) {
                    output.push_str(SECRET);
                    rest = &rest[end..];
                    hides_next = false;
                }
            }
            continue;
        }
        if rest.starts_with(KEY_BLOCK) {
            // The end of a key block may be missing.
            output.push_str(SECRET);
            return output;
        }
        let word = &rest[..rest.find(is_delimiter).unwrap_or(rest.len())];
        let word = &word[..word.find(KEY_BLOCK).unwrap_or(word.len())];
        rest = &rest[word.len()..];
        if hides_next {
            let is_part = matches!(word, ":" | "=") || is_scheme(word);
            output.push_str(if is_part { word } else { SECRET });
            hides_next = is_part;
            continue;
        }
        let follows = rest.trim_start_matches(['"', '\'', '`', ' ']);
        if is_scheme(word) && word.eq_ignore_ascii_case("bearer")
            || is_secret_name(word) && follows.starts_with([':', '='])
        {
            output.push_str(word);
            hides_next = true;
            continue;
        }
        hides_next = hide_word(word, &mut output);
    }
    output
}

/// Adds a word without what is secret in it. Returns whether the next word is secret.
fn hide_word(word: &str, output: &mut String) -> bool {
    if let Some((scheme, address)) = word.split_once("://") {
        let mut segments = address.split('/');
        let host = segments.next().unwrap_or_default();
        output.push_str(scheme);
        output.push_str("://");
        if let Some(at) = host.rfind('@') {
            output.push_str(SECRET);
            output.push_str(&host[at..]);
        } else {
            output.push_str(host);
        }
        for segment in segments {
            output.push('/');
            hide_word(segment, output);
        }
        return false;
    }
    if let Some(split) = word.find([':', '=']) {
        let (name, value) = (&word[..split], &word[split + 1..]);
        if is_secret_name(name) {
            output.push_str(&word[..=split]);
            if !value.is_empty() {
                output.push_str(SECRET);
            }
            return value.is_empty();
        }
        hide_values(name, output);
        output.push_str(&word[split..=split]);
        return hide_word(value, output);
    }
    hide_values(word, output);
    false
}

/// Checks every segment, because a path can contain a key as well.
fn hide_values(word: &str, output: &mut String) {
    for (index, segment) in word.split('/').enumerate() {
        if index > 0 {
            output.push('/');
        }
        output.push_str(hide_value(segment));
    }
}

fn hide_value(word: &str) -> &str {
    let is_known = PREFIXES.iter().any(|prefix| {
        let rest = word.strip_prefix(prefix);
        rest.is_some_and(|rest| rest.len() >= 8 && rest.bytes().any(|byte| byte.is_ascii_digit()))
    });
    // The three parts of a signed token.
    let is_token = word.starts_with("eyJ") && word.len() > 20 && word.contains('.');
    if is_known || is_token {
        return SECRET;
    }
    let is_address = word
        .rsplit_once('@')
        .is_some_and(|(name, host)| !name.is_empty() && host.trim_end_matches('.').contains('.'));
    if is_address { EMAIL } else { word }
}

fn is_scheme(word: &str) -> bool {
    ["bearer", "basic", "digest", "token"]
        .iter()
        .any(|scheme| word.eq_ignore_ascii_case(scheme))
}

fn is_secret_name(word: &str) -> bool {
    let word: String = word
        .chars()
        .filter(|character| !matches!(character, '_' | '-'))
        .map(|character| character.to_ascii_lowercase())
        .collect();
    NAMES.iter().any(|name| word.ends_with(name))
}

/// Keeps a record in one line and away from the terminal that shows it.
fn escape(text: &str) -> String {
    let mut output = String::with_capacity(text.len());
    for character in text.chars() {
        let changes_direction = matches!(
            character,
            '\u{200e}' | '\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2066}'..='\u{2069}'
        );
        if character.is_control() || changes_direction {
            output.extend(character.escape_default());
        } else {
            output.push(character);
        }
    }
    output
}

fn shorten(mut text: String, is_cut: bool) -> String {
    const MARK: &str = "…";
    if text.len() > MAX_TEXT || is_cut {
        text.truncate(text.floor_char_boundary(MAX_TEXT - MARK.len()));
        text.push_str(MARK);
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paths_are_relative_or_hidden() {
        let cleaner = Cleaner::new(Path::new("/home/user/my notes"));
        for (text, expected) in [
            (
                "open /home/user/my notes/docs/a.md: gone",
                "open docs/a.md: gone",
            ),
            ("in '/home/user/my notes'", "in '.'"),
            ("in /home/user/my notes/ now", "in . now"),
            (
                "open '/home/user/my notes-old/a.md'",
                "open '<outside-workspace>'",
            ),
            (
                "open '/srv/home/user/my notes/a'",
                "open '<outside-workspace>'",
            ),
            ("open /etc/passwd", "open <outside-workspace>"),
            (r"open C:\Users\name\a", "open <outside-workspace>"),
            ("docs/a.md and ./b.md", "docs/a.md and ./b.md"),
        ] {
            assert_eq!(cleaner.clean(text), expected);
        }
        let windows = Cleaner::new(Path::new(r"\\?\C:\ws"));
        for text in [r"open C:\ws\docs\a.md", r"open \\?\C:\ws\docs\a.md"] {
            assert_eq!(windows.clean(text), r"open docs\a.md");
        }
        assert_eq!(
            Cleaner::default().clean("open /srv/a"),
            "open <outside-workspace>"
        );
    }

    #[test]
    fn secrets_are_hidden() {
        // Assembled here, so that no scanner takes this file for a leak.
        let key = |prefix: &str| format!("{prefix}{}", "a1b2c3d4e5f6a7b8");
        let keys = PREFIXES.iter().map(|prefix| key(prefix));
        for secret in keys.chain(["eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiIxIn0.c2ln".to_owned()]) {
            for text in [
                format!("rejected {secret}"),
                format!("rejected `{secret}`, again"),
                format!("url=https://host/a?x={secret}&b=1"),
                format!("get https://host/api/{secret}/info failed"),
                format!("get https://user:pw@host/api/{secret}"),
                format!("in api/{secret}/info"),
                format!("password={secret}"),
                format!("authorization: Bearer {secret}"),
                format!("Bearer {secret}"),
            ] {
                let cleaned = Cleaner::default().clean(&text);
                assert!(!cleaned.contains(&secret), "{cleaned}");
                assert!(cleaned.contains(SECRET), "{cleaned}");
            }
        }
        for (text, expected) in [
            ("password=hunter2 ok", "password=<secret> ok"),
            (
                "\"api_key\": \"two words\", x",
                "\"api_key\": \"<secret>\", x",
            ),
            ("API-KEY = hunter2", "API-KEY = <secret>"),
            ("client_secret: 'a b'", "client_secret: '<secret>'"),
            (
                "Authorization: Basic aHVudGVy",
                "Authorization: Basic <secret>",
            ),
            ("get https://user:pw@host/a", "get https://<secret>@host/a"),
            ("from name@example.org.", "from <email>"),
            ("<name@example.org>", "<<email>>"),
            ("key -----BEGIN PRIVATE KEY-----\nabc", "key <secret>"),
            ("key:-----BEGIN PRIVATE KEY-----\nabc", "key:<secret>"),
            (
                "private_key=-----BEGIN PRIVATE KEY-----\nabc",
                "private_key=<secret>",
            ),
            (
                "x=\"private_key=-----BEGIN PRIVATE KEY-----\nabc",
                "x=\"private_key=<secret>",
            ),
            (
                "get https://host:80/a/token=abc/b failed",
                "get https://host:80/a/token=<secret>/b failed",
            ),
            // Nothing secret.
            ("index.tokenizer: trigram", "index.tokenizer: trigram"),
            ("a token is missing", "a token is missing"),
            (
                "workspace.config_invalid: line 3",
                "workspace.config_invalid: line 3",
            ),
            ("sk-learn and ASIA", "sk-learn and ASIA"),
        ] {
            assert_eq!(Cleaner::default().clean(text), expected);
        }
    }

    #[test]
    fn a_text_is_one_short_line() {
        let cleaner = Cleaner::default();
        assert_eq!(
            cleaner.clean("a\nb\u{1b}[31mc\u{202e}d\u{85}"),
            r"a\nb\u{1b}[31mc\u{202e}d\u{85}"
        );
        for length in [MAX_TEXT + 1, 10 * MAX_INPUT] {
            let text = cleaner.clean(&"中".repeat(length / 3 + 1));
            assert!(text.len() <= MAX_TEXT && text.ends_with('…'));
        }
        assert_eq!(cleaner.clean(&"a".repeat(MAX_TEXT)).len(), MAX_TEXT);
    }
}
