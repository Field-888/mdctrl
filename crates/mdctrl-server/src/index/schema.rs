//! Tables of `index.db` and the texts that stand for enum values.

use mdctrl_core::workspace::{IndexWeights, Tokenizer};
use mdctrl_protocol::CoverageReason;
use rusqlite::{Connection, OptionalExtension};

/// Version of the tables, kept in `PRAGMA user_version`. There are no migrations, because another
/// version is built again.
pub(super) const VERSION: i64 = 1;

/// Every table that [`create`] makes, with its columns.
pub(super) const TABLES: [(&str, &str); 7] = [
    ("index_meta", "key, value"),
    (
        "documents",
        "doc_id, path, fingerprint, title, size, source, indexed_at, stale",
    ),
    ("coverage_gaps", "path, reason, observed_at"),
    ("fts", "path, title, headings, body, meta"),
    (
        "text_segments",
        "doc_id, field, seq, text_start, text_end, src_start_line, src_start_col, src_end_line,
         src_end_col, linear",
    ),
    ("anchors", "doc_id, anchor, block_id, line"),
    (
        "links",
        "link_id, src_doc_id, seq, kind, raw_target, target_path, target_anchor, anchor_ok,
         src_start_line, src_start_col, src_end_line, src_end_col",
    ),
];

const CREATE: &str = "
CREATE TABLE index_meta (
  key   TEXT PRIMARY KEY NOT NULL,
  value TEXT NOT NULL
) STRICT, WITHOUT ROWID;

CREATE TABLE documents (
  doc_id           INTEGER PRIMARY KEY,
  path             TEXT NOT NULL UNIQUE,
  fingerprint      TEXT,
  title            TEXT,
  size             INTEGER,
  source           TEXT,
  indexed_at       INTEGER NOT NULL,
  stale            INTEGER NOT NULL DEFAULT 0 CHECK (stale IN (0, 1))
) STRICT;

CREATE TABLE coverage_gaps (
  path        TEXT PRIMARY KEY NOT NULL,
  reason      TEXT NOT NULL CHECK (reason IN
    ('PermissionDenied', 'ReadFailed', 'RuleUnavailable', 'HistoryLagged', 'IndexUnavailable')),
  observed_at INTEGER NOT NULL
) STRICT, WITHOUT ROWID;

CREATE TABLE text_segments (
  doc_id         INTEGER NOT NULL REFERENCES documents(doc_id) ON DELETE CASCADE,
  field          TEXT NOT NULL CHECK (field IN ('title', 'headings', 'body', 'meta')),
  seq            INTEGER NOT NULL,
  text_start     INTEGER NOT NULL,
  text_end       INTEGER NOT NULL,
  src_start_line INTEGER NOT NULL,
  src_start_col  INTEGER NOT NULL,
  src_end_line   INTEGER NOT NULL,
  src_end_col    INTEGER NOT NULL,
  linear         INTEGER NOT NULL CHECK (linear IN (0, 1)),
  PRIMARY KEY (doc_id, field, seq)
) STRICT, WITHOUT ROWID;

CREATE TABLE anchors (
  doc_id   INTEGER NOT NULL REFERENCES documents(doc_id) ON DELETE CASCADE,
  anchor   TEXT NOT NULL,
  block_id INTEGER NOT NULL,
  line     INTEGER NOT NULL,
  PRIMARY KEY (doc_id, anchor)
) STRICT, WITHOUT ROWID;

CREATE TABLE links (
  link_id        INTEGER PRIMARY KEY,
  src_doc_id     INTEGER NOT NULL REFERENCES documents(doc_id) ON DELETE CASCADE,
  seq            INTEGER NOT NULL,
  kind           TEXT NOT NULL CHECK (kind IN
    ('Document', 'Resource', 'External', 'Unresolved')),
  raw_target     TEXT NOT NULL,
  target_path    TEXT,
  target_anchor  TEXT,
  anchor_ok      INTEGER CHECK (anchor_ok IN (0, 1)),
  src_start_line INTEGER NOT NULL,
  src_start_col  INTEGER NOT NULL,
  src_end_line   INTEGER NOT NULL,
  src_end_col    INTEGER NOT NULL
) STRICT;
CREATE INDEX links_by_target ON links(target_path, kind);
CREATE UNIQUE INDEX links_by_source ON links(src_doc_id, seq);
";

/// Keys of `index_meta`.
pub(super) mod meta {
    pub(in crate::index) const INDEX_VERSION: &str = "index_version";
    pub(in crate::index) const BUILT_AT: &str = "built_at";
    pub(in crate::index) const UPDATED_AT: &str = "updated_at";
    pub(in crate::index) const TOKENIZER: &str = "tokenizer";
    pub(in crate::index) const WEIGHTS: &str = "weights";
    pub(in crate::index) const EXTRACT_KEY: &str = "extract_key";
    pub(in crate::index) const COVERAGE_COMPLETE: &str = "coverage_complete";
}

/// Arguments of the tokenizer in the full-text table. The second one of `simple` turns pinyin off.
pub(super) fn tokenizer_name(tokenizer: Tokenizer) -> &'static str {
    match tokenizer {
        Tokenizer::Simple => "simple 0",
        Tokenizer::Trigram => "trigram",
    }
}

/// Makes the tables in an empty database.
pub(super) fn create(connection: &Connection, tokenizer: Tokenizer) -> rusqlite::Result<()> {
    let tokenizer = tokenizer_name(tokenizer);
    connection.execute_batch(CREATE)?;
    connection.execute_batch(&format!(
        "CREATE VIRTUAL TABLE fts USING fts5(
           path, title, headings, body, meta, tokenize = '{tokenizer}'
         );"
    ))?;
    connection.pragma_update(None, "user_version", VERSION)
}

pub(super) fn read_meta(connection: &Connection, key: &str) -> rusqlite::Result<Option<String>> {
    let mut statement = connection.prepare_cached("SELECT value FROM index_meta WHERE key = ?1")?;
    statement.query_row([key], |row| row.get(0)).optional()
}

pub(super) fn write_meta(connection: &Connection, key: &str, value: &str) -> rusqlite::Result<()> {
    connection.execute(
        "INSERT INTO index_meta (key, value) VALUES (?1, ?2)
         ON CONFLICT (key) DO UPDATE SET value = excluded.value",
        [key, value],
    )?;
    Ok(())
}

/// Weights of title, body and path, separated by spaces.
pub(super) fn encode_weights(weights: &IndexWeights) -> String {
    format!("{} {} {}", weights.title, weights.body, weights.path)
}

pub(super) fn decode_weights(text: &str) -> Option<IndexWeights> {
    let mut numbers = text.split(' ').map(|number| {
        let number: Option<f64> = number.parse().ok();
        number.filter(|number| number.is_finite())
    });
    let (title, body, path) = (numbers.next()??, numbers.next()??, numbers.next()??);
    numbers
        .next()
        .is_none()
        .then_some(IndexWeights { title, body, path })
}

const REASONS: [(CoverageReason, &str); 5] = [
    (CoverageReason::PermissionDenied, "PermissionDenied"),
    (CoverageReason::ReadFailed, "ReadFailed"),
    (CoverageReason::RuleUnavailable, "RuleUnavailable"),
    (CoverageReason::HistoryLagged, "HistoryLagged"),
    (CoverageReason::IndexUnavailable, "IndexUnavailable"),
];

pub(super) fn reason_name(reason: CoverageReason) -> &'static str {
    let found = REASONS.iter().find(|(known, _)| *known == reason);
    // Every reason is in the list, as a test makes sure.
    found.map_or("ReadFailed", |(_, name)| name)
}

pub(super) fn parse_reason(name: &str) -> Option<CoverageReason> {
    let found = REASONS.iter().find(|(_, known)| *known == name);
    found.map(|(reason, _)| *reason)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stored_values_come_back() {
        for (reason, name) in REASONS {
            // A new variant has to be added to the list.
            match reason {
                CoverageReason::PermissionDenied
                | CoverageReason::ReadFailed
                | CoverageReason::RuleUnavailable
                | CoverageReason::HistoryLagged
                | CoverageReason::IndexUnavailable => {}
            }
            assert_eq!(reason_name(reason), name);
            assert_eq!(parse_reason(name), Some(reason));
            assert!(CREATE.contains(&format!("'{name}'")));
        }
        assert_eq!(parse_reason("Other"), None);

        let weights = IndexWeights {
            title: 0.1,
            body: 1e-7,
            path: 3.0,
        };
        assert_eq!(decode_weights(&encode_weights(&weights)), Some(weights));
        for invalid in ["", "1 2", "1 2 3 4", "1 2 x", "1 NaN 2"] {
            assert_eq!(decode_weights(invalid), None, "{invalid}");
        }
    }
}
