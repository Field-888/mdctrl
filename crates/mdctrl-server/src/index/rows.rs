//! Rows of the index.

use mdctrl_protocol::domain::index::IndexCoverage;
use mdctrl_protocol::domain::workspace::ScanFailedRegion;
use mdctrl_protocol::{
    ByteSize, CoverageReason, DocumentFingerprint, DocumentPath, IndexVersion, Timestamp,
};
use rusqlite::{Connection, params};

use super::extract::ExtractedDocument;
use super::schema::{parse_reason, reason_name};
use super::text::FieldText;
use super::{PathEntry, PathTable};

/// Content of a document with the facts that belong to it.
pub(super) struct Content {
    pub fingerprint: DocumentFingerprint,
    pub size: ByteSize,
    pub title: Option<String>,
    pub texts: ExtractedDocument,
}

/// Adds a document that is not in the index yet. Without a content it can be found by its path
/// only, and it counts as out of date.
///
/// The rows of both tables have the same number.
pub(super) fn insert_document(
    connection: &Connection,
    path: &DocumentPath,
    content: Option<&Content>,
    now: i64,
) -> rusqlite::Result<()> {
    let mut insert = connection.prepare_cached(
        "INSERT INTO documents (path, fingerprint, title, size, source, indexed_at, stale)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
    )?;
    insert.execute(params![
        path.as_str(),
        content.map(|content| content.fingerprint.as_str()),
        content.and_then(|content| content.title.as_deref()),
        content.map(|content| i64::try_from(content.size.0).unwrap_or(i64::MAX)),
        content.map(|content| &content.texts.source),
        now,
        content.is_none(),
    ])?;
    let id = connection.last_insert_rowid();
    let empty = ExtractedDocument::default();
    let texts = content.map_or(&empty, |content| &content.texts);
    let mut insert = connection.prepare_cached(
        "INSERT INTO fts (rowid, path, title, headings, body, meta)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
    )?;
    insert.execute(params![
        id,
        path.as_str(),
        texts.title.text,
        texts.headings.text,
        texts.body.text,
        texts.meta.text,
    ])?;
    for (name, field) in [
        ("title", &texts.title),
        ("headings", &texts.headings),
        ("body", &texts.body),
        ("meta", &texts.meta),
    ] {
        insert_segments(connection, id, name, field)?;
    }
    Ok(())
}

fn insert_segments(
    connection: &Connection,
    id: i64,
    name: &str,
    field: &FieldText,
) -> rusqlite::Result<()> {
    let mut insert = connection.prepare_cached(
        "INSERT INTO text_segments (doc_id, field, seq, text_start, text_end,
           src_start_line, src_start_col, src_end_line, src_end_col, linear)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
    )?;
    for (number, segment) in (0_i64..).zip(&field.segments) {
        let (start, end) = (segment.source.start(), segment.source.end());
        insert.execute(params![
            id,
            name,
            number,
            segment.text.start,
            segment.text.end,
            start.line(),
            start.column(),
            end.line(),
            end.column(),
            segment.is_linear,
        ])?;
    }
    Ok(())
}

/// Notes that a region is not indexed. The first reason of a region stays.
pub(super) fn insert_gap(
    connection: &Connection,
    path: &DocumentPath,
    reason: CoverageReason,
    now: i64,
) -> rusqlite::Result<()> {
    let mut insert = connection.prepare_cached(
        "INSERT INTO coverage_gaps (path, reason, observed_at) VALUES (?1, ?2, ?3)
         ON CONFLICT (path) DO NOTHING",
    )?;
    insert.execute(params![path.as_str(), reason_name(reason), now])?;
    Ok(())
}

pub(super) fn count(connection: &Connection) -> rusqlite::Result<u64> {
    let count: i64 =
        connection.query_row("SELECT count(*) FROM documents", [], |row| row.get(0))?;
    Ok(u64::try_from(count).unwrap_or_default())
}

/// Reads the regions that are not indexed. `is_covered` tells whether the scan before was complete.
pub(super) fn coverage(
    connection: &Connection,
    is_covered: bool,
    updated_at: Timestamp,
) -> rusqlite::Result<IndexCoverage> {
    let mut statement =
        connection.prepare("SELECT path, reason FROM coverage_gaps ORDER BY path")?;
    let mut rows = statement.query([])?;
    let mut failed_regions = Vec::new();
    let mut is_empty = true;
    while let Some(row) = rows.next()? {
        is_empty = false;
        let (path, reason): (String, String) = row.try_into()?;
        if let (Ok(path), Some(reason)) = (DocumentPath::new(path), parse_reason(&reason)) {
            failed_regions.push(ScanFailedRegion { path, reason });
        }
    }
    Ok(IndexCoverage {
        complete: is_covered && is_empty,
        failed_regions,
        updated_at,
    })
}

pub(super) fn path_table(
    connection: &Connection,
    version: IndexVersion,
) -> rusqlite::Result<PathTable> {
    let mut statement = connection.prepare("SELECT path, title FROM documents ORDER BY path")?;
    let mut rows = statement.query([])?;
    let mut entries = Vec::new();
    while let Some(row) = rows.next()? {
        let (path, title): (String, _) = row.try_into()?;
        if let Ok(path) = DocumentPath::new(path) {
            entries.push(PathEntry { path, title });
        }
    }
    Ok(PathTable { version, entries })
}
