//! Helpers for the tests of the index.

use std::path::PathBuf;
use std::sync::Arc;

use mdctrl_core::workspace::IndexConfig;
use mdctrl_protocol::{ByteSize, DocumentPath, IndexVersion, SourceSpan};
use mdctrl_render::DocModel;

use super::extract::{ExtractedDocument, extract};
use super::open::{IndexAccess, IndexPlace, OpenedIndex};
use super::rows::{self, Content};
use super::text::FieldText;
use crate::model::parse_document;

use crate::util::testing::TempDir;
use crate::workspace::testing::source as source_of;
use crate::workspace::{Anchor, Host};

pub(super) fn model(source: &str) -> Arc<DocModel> {
    Arc::new(parse_document(source.into()).unwrap())
}

/// Source that can be cut by lines and characters only, like a client would do it.
pub(super) struct Lines(Vec<Vec<char>>);

impl Lines {
    pub(super) fn new(source: &str) -> Self {
        let source = source.strip_prefix('\u{feff}').unwrap_or(source);
        Self::stored(&source.replace("\r\n", "\n"))
    }

    /// Source as the index keeps it.
    pub(super) fn stored(source: &str) -> Self {
        let lines = source.split('\n').map(|line| line.chars().collect());
        Self(lines.collect())
    }

    pub(super) fn cut(&self, span: SourceSpan) -> String {
        let index = |number: u32| number as usize - 1;
        let (start, end) = (span.start(), span.end());
        let mut found = String::new();
        for line in index(start.line())..=index(end.line()) {
            let characters = &self.0[line];
            let is_last = line == index(end.line());
            let from = if line == index(start.line()) {
                index(start.column())
            } else {
                0
            };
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
        let (candidate, mut connection) = place.create().unwrap();
        for (path, source) in documents {
            let model = model(source);
            let content = Content {
                fingerprint: source_of(source).fingerprint,
                size: ByteSize(source.len() as u64),
                title: model.metadata.title.clone(),
                texts: checked(source),
            };
            let path = DocumentPath::new(*path).unwrap();
            rows::insert_document(&connection, &path, Some(&content), 0).unwrap();
        }
        place.seal(&mut connection, IndexVersion(1), true).unwrap();
        connection.close().unwrap();
        candidate.install().unwrap();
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
