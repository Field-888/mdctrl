//! Positions of the values in front matter.
//!
//! Render supplies the parsed values and the range of the whole block. TOML is parsed again with
//! ranges. The YAML parser offers none, so the values are looked up in the source here. The places
//! count only if they yield exactly the parsed values. Otherwise the whole key stands for its
//! values, so a position can be coarse but never wrong.

use std::collections::BTreeMap;
use std::ops::Range;

use mdctrl_protocol::Value;
use mdctrl_render::{ByteSpan, DocMetadata, SourceError, SourceMap};
use toml::Spanned;
use toml::de::{DeTable, DeValue};

use super::text::FieldBuilder;

pub(super) const TITLE: &str = "title";
/// Render does not parse more than this.
const MAX_BYTES: usize = 64 * 1024;

/// Value of a key and its bytes in the content between the delimiters.
#[derive(Clone, Debug, Eq, PartialEq)]
enum Found {
    /// The source repeats the value.
    Exact(Range<usize>),
    /// The value comes from somewhere in this range.
    Within(Range<usize>, String),
}

type Fields = Vec<(String, Vec<Found>)>;

/// Adds the values of the front matter to the fields. `title` is missing when the title of the
/// document comes from a heading.
pub(super) fn extract<'a>(
    source: &SourceMap,
    metadata: &DocMetadata,
    mut title: Option<&mut FieldBuilder<'a>>,
    meta: &mut FieldBuilder<'a>,
) -> Result<(), SourceError> {
    let Some(block) = metadata.frontmatter_span else {
        return Ok(());
    };
    let raw = source.slice(block)?;
    let (Some(start), Some(end)) = (raw.find('\n'), raw.trim_end().rfind('\n')) else {
        return Ok(());
    };
    let content = raw.get(start + 1..end + 1).unwrap_or_default();
    if content.len() > MAX_BYTES {
        return Ok(());
    }
    let fields = if raw.starts_with("+++") {
        toml_fields(content)
    } else {
        yaml_fields(content, &metadata.frontmatter)
    };
    let to_source = |range: Range<usize>| {
        let offset = |index: usize| {
            let index = u32::try_from(start + 1 + index).ok();
            index.and_then(|index| block.start().checked_add(index))
        };
        let size = raw.len();
        let too_large = SourceError::TooLarge { size };
        match (offset(range.start), offset(range.end)) {
            (Some(start), Some(end)) => ByteSpan::new(start, end),
            _ => Err(too_large),
        }
    };
    for (key, values) in fields {
        let field = match &mut title {
            Some(title) if key == TITLE => &mut **title,
            _ => &mut *meta,
        };
        for value in values {
            field.separate();
            match value {
                Found::Exact(range) => field.copy(to_source(range)?)?,
                Found::Within(range, text) => field.opaque(&text, to_source(range)?)?,
            }
        }
    }
    Ok(())
}

/// Extends a range to whole lines, without the white space at their end.
fn whole_lines(content: &str, range: Range<usize>) -> Range<usize> {
    let start = content[..range.start].rfind('\n').map_or(0, |at| at + 1);
    let end = content[range.end..].find('\n');
    let end = end.map_or(content.len(), |at| range.end + at);
    start..start + content[start..end].trim_end().len()
}

// TOML.

struct Leaf {
    /// Including quotes.
    span: Range<usize>,
    /// Range without quotes, if the value is written there as it is.
    exact: Option<Range<usize>>,
    text: String,
}

fn toml_fields(content: &str) -> Fields {
    // Render has reported the error already.
    let Ok(table) = DeTable::parse(content) else {
        return Vec::new();
    };
    let mut fields = Vec::new();
    for (key, value) in table.get_ref() {
        let mut range = key.span();
        let mut leaves = Vec::new();
        collect(content, value, &mut range, &mut leaves);
        leaves.sort_by_key(|leaf| leaf.span.start);
        let is_exact = leaves.iter().all(|leaf| leaf.exact.is_some());
        let range = whole_lines(content, range);
        let values = leaves.into_iter().filter(|leaf| !leaf.text.is_empty());
        let values = values.map(|leaf| match leaf.exact {
            Some(exact) if is_exact => Found::Exact(exact),
            _ => Found::Within(range.clone(), leaf.text),
        });
        fields.push((range.start, (key.get_ref().to_string(), values.collect())));
    }
    fields.sort_by_key(|(start, _)| *start);
    fields.into_iter().map(|(_, field)| field).collect()
}

/// Collects the values below `value` and extends `range` so that it covers them.
fn collect(
    content: &str,
    value: &Spanned<DeValue<'_>>,
    range: &mut Range<usize>,
    leaves: &mut Vec<Leaf>,
) {
    let span = value.span();
    range.start = range.start.min(span.start);
    range.end = range.end.max(span.end);
    let raw = content.get(span.clone()).unwrap_or_default();
    match value.get_ref() {
        DeValue::Array(items) => {
            for item in items {
                collect(content, item, range, leaves);
            }
        }
        DeValue::Table(entries) => {
            for item in entries.values() {
                collect(content, item, range, leaves);
            }
        }
        DeValue::String(text) => {
            let inner = raw.get(1..raw.len().saturating_sub(1));
            let is_same = inner == Some(text.as_ref());
            leaves.push(Leaf {
                exact: is_same.then(|| span.start + 1..span.end - 1),
                span,
                text: text.to_string(),
            });
        }
        DeValue::Integer(_) | DeValue::Float(_) | DeValue::Boolean(_) | DeValue::Datetime(_) => {
            leaves.push(Leaf {
                exact: Some(span.clone()),
                span,
                text: raw.to_owned(),
            });
        }
    }
}

// YAML.

fn yaml_fields(content: &str, values: &BTreeMap<String, Value>) -> Fields {
    let keys = yaml_keys(content);
    let mut fields = Vec::new();
    for (key, value) in values {
        let mut places = keys.iter().filter(|place| place.key == *key);
        let place = places.next().filter(|_| places.next().is_none());
        let range = place.map_or(0..content.len(), |place| place.range.clone());
        let tokens = place.and_then(|place| {
            let mut scanner = Scanner {
                text: &content[..place.range.end],
                at: place.value,
                tokens: Vec::new(),
            };
            scanner.values()?;
            Some(scanner.tokens)
        });
        let mut leaves = Vec::new();
        flatten(value, &mut leaves);
        let tokens = tokens.filter(|tokens| is_same(tokens, &leaves));
        let found = match tokens {
            Some(tokens) => {
                let tokens = tokens.into_iter();
                let shown = tokens.filter(|token| !token.text.is_empty() && !token.is_null());
                shown.map(|token| Found::Exact(token.range)).collect()
            }
            None => {
                let texts = leaves.into_iter().filter_map(display);
                let texts = texts.filter(|text| !text.is_empty());
                texts
                    .map(|text| Found::Within(whole_lines(content, range.clone()), text))
                    .collect()
            }
        };
        fields.push((range.start, (key.clone(), found)));
    }
    fields.sort_by_key(|(start, _)| *start);
    fields.into_iter().map(|(_, field)| field).collect()
}

/// Values without collections, in the order of their keys.
fn flatten<'a>(value: &'a Value, leaves: &mut Vec<&'a Value>) {
    match value {
        Value::Array(items) => items.iter().for_each(|item| flatten(item, leaves)),
        Value::Object(entries) => entries.values().for_each(|item| flatten(item, leaves)),
        leaf => leaves.push(leaf),
    }
}

/// Text of a value whose original spelling is not known.
fn display(value: &Value) -> Option<String> {
    match value {
        Value::String(text) => Some(text.clone()),
        Value::Bool(value) => Some(value.to_string()),
        Value::Integer(value) => Some(value.to_string()),
        Value::Float(value) => Some(value.to_string()),
        Value::Null | Value::Array(_) | Value::Object(_) => None,
    }
}

/// Top-level key with the bytes from its name to the end of its value.
struct Key {
    key: String,
    range: Range<usize>,
    /// Start of the value.
    value: usize,
}

fn yaml_keys(content: &str) -> Vec<Key> {
    let mut keys: Vec<Key> = Vec::new();
    let mut start = 0;
    for line in content.split_inclusive('\n') {
        if let Some((key, length)) = split_key(line.trim_end()) {
            if let Some(last) = keys.last_mut() {
                last.range.end = start;
            }
            keys.push(Key {
                key: key.to_owned(),
                range: start..content.len(),
                value: start + length,
            });
        }
        start += line.len();
    }
    for key in &mut keys {
        key.range.end = key.range.start + content[key.range.clone()].trim_end().len();
    }
    keys
}

/// Splits `key: rest` and returns the name and the length up to and including the colon.
fn split_key(line: &str) -> Option<(&str, usize)> {
    let first = line.chars().next()?;
    if let '"' | '\'' = first {
        let end = 1 + line[1..].find(first)?;
        let key = &line[1..end];
        let rest = line[end + 1..].trim_start();
        let is_key = rest.starts_with(':') && ends_key(&rest[1..]) && !key.contains('\\');
        return is_key.then(|| (key, line.len() - rest.len() + 1));
    }
    if first.is_whitespace() || is_indicator(line) {
        return None;
    }
    let mut colons = line.match_indices(':');
    let (at, _) = colons.find(|(at, _)| ends_key(&line[at + 1..]))?;
    let key = line[..at].trim_end();
    (!key.contains(" #")).then_some((key, at + 1))
}

/// A colon belongs to a key only when white space follows.
fn ends_key(rest: &str) -> bool {
    rest.is_empty() || rest.starts_with([' ', '\t', '\r', '\n'])
}

/// Returns whether a plain value cannot begin like this.
fn is_indicator(text: &str) -> bool {
    let mut characters = text.chars();
    match characters.next() {
        Some('-' | '?' | ':') => ends_key(characters.as_str()),
        Some(first) => ",[]{}#&*!|>'\"%@`".contains(first),
        None => true,
    }
}

/// Value as it is written.
#[derive(Clone, Debug)]
struct Token<'a> {
    /// Without quotes.
    range: Range<usize>,
    text: &'a str,
    is_quoted: bool,
}

impl Token<'_> {
    fn is_null(&self) -> bool {
        !self.is_quoted && matches!(self.text, "~" | "null" | "Null" | "NULL")
    }

    /// Everything that the text can mean.
    fn meanings(&self) -> Vec<Meaning<'_>> {
        let mut meanings = vec![Meaning::Text(self.text)];
        if self.is_quoted {
            return meanings;
        }
        if self.is_null() {
            meanings.push(Meaning::Null);
        }
        match self.text.to_ascii_lowercase().as_str() {
            "true" | "yes" | "y" | "on" => meanings.push(Meaning::Bool(true)),
            "false" | "no" | "n" | "off" => meanings.push(Meaning::Bool(false)),
            _ => {}
        }
        meanings.extend(integer(self.text).map(Meaning::Integer));
        if let Ok(number) = self.text.parse::<f64>() {
            meanings.push(Meaning::Float(number.to_bits()));
        }
        meanings
    }
}

/// Reads a whole number like the YAML parser does, for example `0x1F` or `1_000`.
fn integer(text: &str) -> Option<i64> {
    let unsigned = text.strip_prefix(['+', '-']).unwrap_or(text);
    let prefix = unsigned.get(..2).unwrap_or_default().to_ascii_lowercase();
    let (radix, digits) = match prefix.as_str() {
        "0x" => (16, &unsigned[2..]),
        "0o" => (8, &unsigned[2..]),
        "0b" => (2, &unsigned[2..]),
        _ => (10, unsigned),
    };
    if digits.split('_').any(str::is_empty) || digits.starts_with(['+', '-']) {
        return None;
    }
    let sign = if text.starts_with('-') { "-" } else { "" };
    i64::from_str_radix(&format!("{sign}{}", digits.replace('_', "")), radix).ok()
}

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
enum Meaning<'a> {
    Null,
    Bool(bool),
    Integer(i64),
    Float(u64),
    Text(&'a str),
}

/// Returns whether the source contains exactly these values, in any order. The values of a map come
/// in the order of their keys, which is not that of the source.
fn is_same(tokens: &[Token<'_>], leaves: &[&Value]) -> bool {
    let mut missing: BTreeMap<Meaning<'_>, usize> = BTreeMap::new();
    for leaf in leaves {
        let meaning = match leaf {
            Value::Bool(value) => Meaning::Bool(*value),
            Value::Integer(value) => Meaning::Integer(*value),
            Value::Float(value) => Meaning::Float(value.to_bits()),
            Value::String(text) => Meaning::Text(text),
            // A key without a value leaves no trace in the source.
            _ => continue,
        };
        *missing.entry(meaning).or_default() += 1;
    }
    // A quoted value has only one meaning, so it comes first.
    let (quoted, plain): (Vec<_>, Vec<_>) = tokens.iter().partition(|token| token.is_quoted);
    for token in quoted.into_iter().chain(plain) {
        let found = token.meanings().into_iter().find_map(|meaning| {
            let count = missing.get_mut(&meaning).filter(|count| **count > 0)?;
            *count -= 1;
            Some(())
        });
        if found.is_none() && !token.is_null() {
            return false;
        }
    }
    missing.values().all(|count| *count == 0)
}

/// Finds the values below one key. Gives up on everything whose value differs from its spelling.
struct Scanner<'a> {
    text: &'a str,
    at: usize,
    tokens: Vec<Token<'a>>,
}

impl<'a> Scanner<'a> {
    fn rest(&self) -> &'a str {
        &self.text[self.at..]
    }

    /// Skips white space, and also lines and comments if `lines` is set.
    fn skip(&mut self, lines: bool) {
        loop {
            let rest = self.rest();
            let blank =
                |found: char| matches!(found, ' ' | '\t' | '\r') || (lines && found == '\n');
            self.at += rest.len() - rest.trim_start_matches(blank).len();
            let is_comment = self.rest().starts_with('#');
            if !is_comment {
                return;
            }
            self.at += self.rest().find('\n').unwrap_or(self.rest().len());
            if !lines {
                return;
            }
        }
    }

    fn values(&mut self) -> Option<()> {
        loop {
            self.skip(true);
            let rest = self.rest();
            let first = rest.chars().next();
            match first {
                None => return Some(()),
                Some('-') if ends_key(&rest[1..]) => {
                    self.at += 1;
                    continue;
                }
                _ => {}
            }
            let line = rest.split('\n').next().unwrap_or_default().trim_end();
            if let Some((_, length)) = split_key(line) {
                self.at += length;
                continue;
            }
            match first {
                Some('[' | '{') => self.flow()?,
                Some(quote @ ('"' | '\'')) => self.quoted(quote)?,
                _ if is_indicator(line) => return None,
                _ => {
                    let end = line.find(" #").unwrap_or(line.len());
                    self.plain(end);
                }
            }
            // Nothing but a comment may follow on the same line.
            self.skip(false);
            if !self.rest().is_empty() && !self.rest().starts_with('\n') {
                return None;
            }
        }
    }

    /// Reads a list or map in brackets.
    fn flow(&mut self) -> Option<()> {
        let mut depth = 0_usize;
        // The last token can turn out to be a key.
        let mut may_be_key = false;
        loop {
            self.skip(true);
            let rest = self.rest();
            let first = rest.chars().next()?;
            match first {
                '[' | '{' => depth += 1,
                ']' | '}' => {
                    depth = depth.checked_sub(1)?;
                    if depth == 0 {
                        self.at += 1;
                        return Some(());
                    }
                }
                ',' => {}
                ':' if may_be_key => drop(self.tokens.pop()),
                '"' | '\'' => {
                    self.quoted(first)?;
                    may_be_key = true;
                    continue;
                }
                _ if is_indicator(rest) => return None,
                _ => {
                    let mut characters = rest.char_indices();
                    let end = characters.find(|(at, found)| match found {
                        ',' | '[' | ']' | '{' | '}' | '\n' => true,
                        ':' => {
                            let rest = &rest[at + 1..];
                            ends_key(rest) || rest.starts_with([',', ']', '}'])
                        }
                        '#' => rest[..*at].ends_with([' ', '\t']),
                        _ => false,
                    });
                    self.plain(end.map_or(rest.len(), |(at, _)| at));
                    may_be_key = true;
                    continue;
                }
            }
            self.at += 1;
            may_be_key = false;
        }
    }

    /// Reads a value in quotes that ends on the same line and contains no escapes.
    fn quoted(&mut self, quote: char) -> Option<()> {
        let start = self.at + 1;
        let rest = &self.text[start..];
        let length = rest.find(quote)?;
        let text = &rest[..length];
        let is_doubled = quote == '\'' && rest[length + 1..].starts_with(quote);
        if text.contains('\n') || is_doubled || (quote == '"' && text.contains('\\')) {
            return None;
        }
        self.tokens.push(Token {
            range: start..start + length,
            text,
            is_quoted: true,
        });
        self.at = start + length + 1;
        Some(())
    }

    /// Reads a value without quotes that ends within the next `length` bytes.
    fn plain(&mut self, length: usize) {
        let text = self.rest()[..length].trim_end();
        self.tokens.push(Token {
            range: self.at..self.at + text.len(),
            text,
            is_quoted: false,
        });
        self.at += length;
    }
}

#[cfg(test)]
mod tests {
    use super::super::testing::{Lines, checked};

    /// Every value with its range in the source. `~` marks a value that has only the range of its
    /// key.
    fn values(source: &str) -> Vec<String> {
        let field = checked(source).meta;
        let segments = field.segments.iter().map(|segment| {
            let text = &field.text[segment.text.start as usize..segment.text.end as usize];
            let (start, end) = (segment.source.start(), segment.source.end());
            let place = format!(
                "{}:{}-{}:{}",
                start.line(),
                start.column(),
                end.line(),
                end.column()
            );
            let mark = if segment.is_linear { '@' } else { '~' };
            format!("{text}{mark}{place}")
        });
        segments.collect()
    }

    fn yaml(content: &str) -> Vec<String> {
        values(&format!("---\n{content}---\n\n正文\n"))
    }

    fn toml(content: &str) -> Vec<String> {
        values(&format!("+++\n{content}+++\n\n正文\n"))
    }

    #[test]
    fn simple_values_are_located_exactly() {
        assert_eq!(
            yaml("tags: x\nowner: 张三\n"),
            ["x@2:7-2:8", "张三@3:8-3:10"]
        );
        assert_eq!(
            toml("tags = 1\nowner = \"张三\"\n"),
            ["1@2:8-2:9", "张三@3:10-3:12"]
        );
        assert_eq!(yaml("owner: 张三 # 注释\n"), ["张三@2:8-2:10"]);
        assert_eq!(yaml("owner: '张三'\r\n"), ["张三@2:9-2:11"]);
        assert_eq!(yaml("\"owner\" : \"张 # 三\"\n"), ["张 # 三@2:12-2:17"]);
        assert_eq!(yaml("url: https://a.b/c#d\n"), ["https://a.b/c#d@2:6-2:21"]);
        assert_eq!(yaml("empty:\nother: null\n"), [""; 0]);
    }

    #[test]
    fn values_keep_their_spelling() {
        let expected = [
            "1_000@2:5-2:10",
            "2026-12-25@3:5-3:15",
            "true@4:5-4:9",
            "0x1F@5:5-5:9",
        ];
        let source = "a = 1_000\nb = 2026-12-25\nc = true\nd = 0x1F\n";
        assert_eq!(toml(source), expected);
        let expected = ["1.50@2:4-2:8", "2026-12-25@3:4-3:14", "true@4:4-4:8"];
        assert_eq!(yaml("a: 1.50\nb: 2026-12-25\nc: true\n"), expected);
    }

    #[test]
    fn yaml_values_keep_their_spelling() {
        for value in [
            "0x1F",
            "0o17",
            "-0b11",
            "1_000",
            "+5",
            "yes",
            "No",
            "y",
            "on",
            "OFF",
            "TRUE",
            "1.50",
            "1e3",
            "017",
            "2026-12-25",
        ] {
            let end = 4 + value.len();
            assert_eq!(
                yaml(&format!("k: {value}\n")),
                [format!("{value}@2:4-2:{end}")]
            );
        }
        // Only one of these is a text.
        let expected = ["yes@2:5-2:8", "yes@2:11-2:14"];
        assert_eq!(yaml("k: [yes, \"yes\"]\n"), expected);
    }

    #[test]
    fn nested_values_are_located_exactly() {
        let expected = ["甲@3:5-3:6", "乙@4:6-4:7", "丙@6:9-6:10", "丁@7:9-7:10"];
        let source = "tags:\n  - 甲\n  - \"乙\"\nby:\n  name: 丙\n  also: 丁\n";
        assert_eq!(yaml(source), expected);
        assert_eq!(
            yaml("tags: [甲, \"乙\", {k: 丙}]\n"),
            ["甲@2:8-2:9", "乙@2:12-2:13", "丙@2:20-2:21"]
        );
        assert_eq!(yaml("tags: [甲,\n  乙]\n"), ["甲@2:8-2:9", "乙@3:3-3:4"]);
        assert_eq!(
            yaml("list:\n- a: 甲\n  b: 乙\n- - 丙\n"),
            ["甲@3:6-3:7", "乙@4:6-4:7", "丙@5:5-5:6"]
        );
        let source = "a.b = \"甲\"\nlist = [\n  \"乙\", # c = 1\n  '丙',\n]\n[t]\nx = \"丁\"\n[[u]]\ny = \"戊\"\n[[u]]\ny = \"己\"\n";
        let expected = [
            "甲@2:8-2:9",
            "乙@4:4-4:5",
            "丙@5:4-5:5",
            "丁@8:6-8:7",
            "戊@10:6-10:7",
            "己@12:6-12:7",
        ];
        assert_eq!(toml(source), expected);
    }

    /// The position is less precise then, but it never points to something else.
    #[test]
    fn values_that_differ_from_the_source_have_the_range_of_their_key() {
        assert_eq!(
            yaml("a: 1\nb: \"张\\t三\"\n"),
            ["1@2:4-2:5", "张\t三~3:1-3:10"]
        );
        assert_eq!(yaml("a: 'it''s'\n"), ["it's~2:1-2:11"]);
        let folded = yaml("a: >\n  第一\n  第二\nb: 三\n");
        assert_eq!(folded, ["第一 第二\n~2:1-4:5", "三@5:4-5:5"]);
        assert_eq!(yaml("a: 第一\n  第二\n"), ["第一 第二~2:1-3:5"]);
        assert_eq!(yaml("a: &x 甲\nb: *x\n"), ["甲~2:1-2:8", "甲~3:1-3:6"]);
        assert_eq!(toml("a = \"张\\t三\"\n"), ["张\t三~2:1-2:11"]);
        let source = "a = \"\"\"\n第一\n第二\"\"\"\nb = 1\n";
        assert_eq!(toml(source), ["第一\n第二~2:1-4:6", "1@5:5-5:6"]);
        // One value that is not found makes the others of the key uncertain as well.
        assert_eq!(
            yaml("a: [甲, \"\\u4e59\"]\n"),
            ["甲~2:1-2:17", "乙~2:1-2:17"]
        );
    }

    #[test]
    fn invalid_front_matter_yields_no_values() {
        for content in ["a: 1\na: 2\n", "a: [\n", "- 甲\n"] {
            assert_eq!(yaml(content), [""; 0], "{content:?}");
        }
        for content in ["a = 1\na = 2\n", "a = \n"] {
            assert_eq!(toml(content), [""; 0], "{content:?}");
        }
    }

    #[test]
    fn ranges_are_cut_by_characters() {
        let source = "---\nowner: 张三\n---\n";
        let field = checked(source).meta;
        assert_eq!(Lines::new(source).cut(field.segments[0].source), "张三");
    }
}
