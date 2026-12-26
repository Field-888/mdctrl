//! Helpers for the tests of the index.

use std::collections::BTreeSet;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use mdctrl_core::workspace::IndexConfig;
use mdctrl_protocol::{ByteSize, DocumentPath, IndexVersion, SourceSpan};
use mdctrl_render::DocModel;

use super::extract::{ExtractedDocument, extract};
use super::open::{IndexAccess, IndexPlace, OpenedIndex};
use super::rows::{self, Content};
use super::text::FieldText;
use crate::dispatch::{CancelToken, QueryContext};
use crate::model::parse_document;
use crate::util::SystemClock;
use crate::util::testing::TempDir;
use crate::workspace::testing::source as source_of;
use crate::workspace::{Anchor, Host};

pub(super) fn model(source: &str) -> Arc<DocModel> {
    Arc::new(parse_document(source.into()).unwrap())
}

/// Source that can be cut by lines and characters only, like a client would do it.
pub(crate) struct Lines(Vec<Vec<char>>);

impl Lines {
    pub(crate) fn new(source: &str) -> Self {
        let source = source.strip_prefix('\u{feff}').unwrap_or(source);
        Self::stored(&source.replace("\r\n", "\n"))
    }

    /// Source as the index keeps it.
    pub(super) fn stored(source: &str) -> Self {
        let lines = source.split('\n').map(|line| line.chars().collect());
        Self(lines.collect())
    }

    pub(crate) fn cut(&self, span: SourceSpan) -> String {
        let index = |number: u32| number as usize - 1;
        let (start, end) = (span.start(), span.end());
        let lines = &self.0[index(start.line())..=index(end.line())];
        let mut found = String::new();
        for (line, characters) in lines.iter().enumerate() {
            let is_last = line + 1 == lines.len();
            let from = if line == 0 { index(start.column()) } else { 0 };
            let to = if is_last {
                index(end.column())
            } else {
                characters.len()
            };
            found.extend(&characters[from..to]);
            if !is_last {
                found.push('\n');
            }
        }
        found
    }
}

/// Extracts the texts and checks everything that holds for each of them.
pub(super) fn checked(source: &str) -> ExtractedDocument {
    let texts = extract(&model(source)).unwrap();
    let (original, stored) = (Lines::new(source), Lines::stored(&texts.source));
    for field in [&texts.title, &texts.headings, &texts.body, &texts.meta] {
        check(&original, &stored, field);
    }
    texts
}

fn check(source: &Lines, stored: &Lines, field: &FieldText) {
    let mut last = 0;
    for segment in &field.segments {
        assert!(segment.text.start >= last, "{field:?}");
        assert!(segment.text.start < segment.text.end, "{field:?}");
        last = segment.text.end;
        let range = segment.text.start as usize..segment.text.end as usize;
        let text = &field.text[range];
        let original = source.cut(segment.source);
        assert_eq!(original, stored.cut(segment.source));
        assert!(!original.is_empty(), "{field:?}");
        if segment.is_linear {
            assert_eq!(text, original);
            assert_eq!(segment.source.start().line(), segment.source.end().line());
        }
    }
    assert!(last as usize <= field.text.len());
    let is_forbidden =
        |found: char| found.is_control() && found.is_ascii() && !matches!(found, '\n' | '\t');
    assert!(!field.text.contains(is_forbidden), "{:?}", field.text);
}

/// What the index stores of a document with this source.
pub(super) fn content(source: &str) -> Content {
    Content {
        fingerprint: source_of(source).fingerprint,
        size: ByteSize(source.len() as u64),
        title: model(source).metadata.title.clone(),
        texts: checked(source),
    }
}

/// F8: documents that refer to each other and to themselves. `img/p.png` belongs to them.
pub(crate) const LINKED: [(&str, &str); 4] = [
    (
        "a.md",
        "# 甲\n\n见[乙](b.md)、[乙的一节](b.md#第一节)和[自己](#甲)。\n\n![图](img/p.png) [图片](img/p.png)\n",
    ),
    (
        "b.md",
        "# 乙\n\n## 第一节\n\n回到[甲](a.md#%E7%94%B2)，看[丙](docs/c.md)。\n",
    ),
    (
        "docs/c.md",
        "# 丙\n\n[甲](../a.md) [丁][d] [上级图片](../img/p.png)\n\n[d]: d.md#丁\n",
    ),
    (
        "docs/d.md",
        "# 丁\n\n[[c.md]] [没有](c.md#没有) 再次[丙](./c.md)\n",
    ),
];

pub(super) fn context(limit: Duration) -> QueryContext {
    QueryContext {
        clock: Arc::new(SystemClock),
        deadline: Instant::now() + limit,
        cancel: CancelToken::default(),
    }
}

pub(super) fn long() -> QueryContext {
    context(Duration::from_secs(20))
}

/// Xorshift, so that a failure can be repeated.
pub(crate) struct Rng(u64);

impl Default for Rng {
    fn default() -> Self {
        Self(0x2545_f491_4f6c_dd1d)
    }
}

impl Rng {
    pub(crate) fn below(&mut self, limit: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        usize::try_from(self.0 % 1_000_003).unwrap() % limit
    }

    /// Often one with a meaning in a query, otherwise any.
    pub(super) fn character(&mut self) -> char {
        let special: Vec<char> = "\"*():^-+{}[]'%_\\ \t\0ORANDNEAR0az文档，\u{3000}\u{200d}\u{301}"
            .chars()
            .collect();
        if self.below(3) > 0 {
            return special[self.below(special.len())];
        }
        let number = u32::try_from(self.below(0x11_0000)).unwrap();
        char::from_u32(number).unwrap_or('x')
    }
}

/// Class of characters that form a word together.
fn class(character: char) -> u8 {
    match character {
        'a'..='z' | 'A'..='Z' => 1,
        '0'..='9' => 2,
        _ => 0,
    }
}

/// Texts to which the documented rule is applied without the database.
pub(crate) struct Reference(Vec<(String, Vec<Glyphs>)>);

/// Characters without white space, and whether there was some in front of each.
type Glyphs = Vec<(char, bool)>;

fn glyphs(text: &str) -> Glyphs {
    let mut found = Vec::new();
    let mut is_after_gap = true;
    for character in text.chars() {
        if character.is_whitespace() {
            is_after_gap = true;
        } else {
            found.push((character.to_ascii_lowercase(), is_after_gap));
            is_after_gap = false;
        }
    }
    found
}

/// White space does not count, except that it ends a word of letters or digits. Such a word is
/// found from its start only.
fn occurs(text: &Glyphs, word: &Glyphs) -> bool {
    let is_joined = |before: char, (after, is_after_gap): (char, bool)| {
        !is_after_gap && class(before) != 0 && class(before) == class(after)
    };
    let is_match = |(start, window): (usize, &[(char, bool)])| {
        let starts = || start == 0 || !is_joined(text[start - 1].0, window[0]);
        let is_whole = || {
            window.windows(2).all(|pair| {
                let is_same_class = class(pair[0].0) != 0 && class(pair[0].0) == class(pair[1].0);
                !is_same_class || !pair[1].1
            })
        };
        let mut pairs = window.iter().zip(word);
        pairs.all(|(found, wanted)| found.0 == wanted.0) && starts() && is_whole()
    };
    text.windows(word.len()).enumerate().any(is_match)
}

/// Same without the exception, as a plain search for a part of the text.
fn contains(text: &Glyphs, word: &Glyphs) -> bool {
    let is_equal = |window: &[(char, bool)]| {
        let mut pairs = window.iter().zip(word);
        pairs.all(|(found, wanted)| found.0 == wanted.0)
    };
    text.windows(word.len()).any(is_equal)
}

impl Reference {
    pub(crate) fn new(documents: &[(&str, &str)]) -> Self {
        let documents = documents.iter().map(|(path, source)| {
            let texts = extract(&model(source)).unwrap();
            let fields = [&texts.title, &texts.headings, &texts.body, &texts.meta];
            let fields = fields.map(|field| glyphs(&field.text));
            let fields = fields.into_iter().chain([glyphs(path)]);
            ((*path).to_owned(), fields.collect())
        });
        Self(documents.collect())
    }

    /// Paths of the documents that the rule finds.
    pub(crate) fn find(&self, query: &str) -> BTreeSet<String> {
        self.select(query, occurs)
    }

    /// Paths of the documents that contain the words anywhere.
    pub(crate) fn contain(&self, query: &str) -> BTreeSet<String> {
        self.select(query, contains)
    }

    fn select(&self, query: &str, test: fn(&Glyphs, &Glyphs) -> bool) -> BTreeSet<String> {
        let words = query.split(|found: char| found.is_whitespace() || found.is_control());
        let words = words.filter(|word| !word.is_empty()).map(glyphs);
        let words: Vec<_> = words.collect();
        let found = self.0.iter().filter(|(_, fields)| {
            let is_found = |word| fields.iter().any(|field| test(field, word));
            !words.is_empty() && words.iter().all(is_found)
        });
        found.map(|(path, _)| path.clone()).collect()
    }
}

/// Workspace directory with a finished `index.db`.
pub(super) struct Database {
    directory: TempDir,
    config: IndexConfig,
    has_shared_memory: bool,
}

impl Database {
    /// With these empty documents.
    pub(super) fn new(names: &[&str]) -> Self {
        let documents: Vec<_> = names.iter().map(|name| (*name, "")).collect();
        Self::with(&documents, IndexConfig::default())
    }

    /// With documents of these paths and sources.
    pub(super) fn with(documents: &[(&str, &str)], config: IndexConfig) -> Self {
        let directory = TempDir::new();
        std::fs::create_dir_all(directory.path().join(".mdctrl/cache/tmp")).unwrap();
        let database = Self {
            directory,
            config,
            has_shared_memory: true,
        };
        let place = database.place();
        let (candidate, connection) = place.create().unwrap();
        for (path, source) in documents {
            let path = DocumentPath::new(*path).unwrap();
            rows::insert_document(&connection, &path, Some(&content(source)), 0).unwrap();
        }
        connection.close().unwrap();
        let version = IndexVersion(1);
        candidate.seal(version, &place.weights, true).unwrap();
        candidate.install_first(version).unwrap();
        database
    }

    pub(super) fn set_shared_memory(&mut self, is_supported: bool) {
        self.has_shared_memory = is_supported;
    }

    pub(super) fn place(&self) -> IndexPlace {
        let host = Host::default();
        let anchor = Anchor::without_lock(host.fs.as_ref(), self.directory.path()).unwrap();
        let mut place = IndexPlace::new(&host, &anchor, &self.config);
        place.has_shared_memory = self.has_shared_memory;
        place
    }

    pub(super) fn open(&self) -> Option<OpenedIndex> {
        match self.place().open() {
            IndexAccess::Full(_, opened) => opened.map(|opened| *opened),
            IndexAccess::Inspect(_) => None,
        }
    }

    pub(super) fn file(&self, name: &str) -> PathBuf {
        self.directory.path().join(".mdctrl/cache").join(name)
    }

    /// Sorted names in the cache directory.
    pub(super) fn names(&self) -> Vec<String> {
        let entries = std::fs::read_dir(self.file("")).unwrap();
        let names = entries.map(|entry| entry.unwrap().file_name().into_string().unwrap());
        let mut names: Vec<_> = names.collect();
        names.sort();
        names
    }
}
