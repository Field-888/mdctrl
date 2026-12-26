//! Rows of the index.

use std::collections::BTreeMap;

use mdctrl_protocol::domain::index::IndexCoverage;
use mdctrl_protocol::domain::workspace::ScanFailedRegion;
use mdctrl_protocol::{
    ByteSize, CoverageReason, DocumentFingerprint, DocumentPath, IndexVersion, SourcePosition,
    SourceSpan, Timestamp,
};
use rusqlite::types::{Type, Value};
use rusqlite::{Connection, OptionalExtension, Row, params, params_from_iter};

use super::extract::ExtractedDocument;
use super::links;
use super::schema::{parse_reason, reason_name};
use super::target::DocumentRow;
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
/// The rows of both tables have the same number, which is returned. Its links are not resolved.
pub(super) fn insert_document(
    connection: &Connection,
    path: &DocumentPath,
    content: Option<&Content>,
    now: i64,
) -> rusqlite::Result<i64> {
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
    insert_parts(connection, id, path, texts)?;
    Ok(id)
}

/// Replaces the content of a document, which keeps its number. Its links are not resolved.
pub(super) fn update_document(
    connection: &Connection,
    id: i64,
    path: &DocumentPath,
    content: &Content,
    now: i64,
) -> rusqlite::Result<()> {
    let texts = &content.texts;
    let mut update = connection.prepare_cached(
        "UPDATE documents SET fingerprint = ?2, title = ?3, size = ?4, source = ?5,
           indexed_at = ?6, stale = 0 WHERE doc_id = ?1",
    )?;
    update.execute(params![
        id,
        content.fingerprint.as_str(),
        content.title,
        i64::try_from(content.size.0).unwrap_or(i64::MAX),
        texts.source,
        now,
    ])?;
    let mut update = connection.prepare_cached(
        "UPDATE fts SET title = ?2, headings = ?3, body = ?4, meta = ?5 WHERE rowid = ?1",
    )?;
    update.execute(params![
        id,
        texts.title.text,
        texts.headings.text,
        texts.body.text,
        texts.meta.text,
    ])?;
    for sql in [
        "DELETE FROM text_segments WHERE doc_id = ?1",
        "DELETE FROM anchors WHERE doc_id = ?1",
        "DELETE FROM links WHERE src_doc_id = ?1",
    ] {
        connection.prepare_cached(sql)?.execute([id])?;
    }
    insert_parts(connection, id, path, texts)
}

/// Tables with the rows of a document: name, column with its number, and the other columns.
const PARTS: [(&str, &str, &[&str]); 5] = [
    (
        "documents",
        "doc_id",
        &[
            "path",
            "fingerprint",
            "title",
            "size",
            "source",
            "indexed_at",
        ],
    ),
    (
        "fts",
        "rowid",
        &["path", "title", "headings", "body", "meta"],
    ),
    (
        "text_segments",
        "doc_id",
        &[
            "field",
            "seq",
            "text_start",
            "text_end",
            "src_start_line",
            "src_start_col",
            "src_end_line",
            "src_end_col",
            "linear",
        ],
    ),
    ("anchors", "doc_id", &["anchor", "block_id", "line"]),
    (
        "links",
        "src_doc_id",
        &[
            "seq",
            "kind",
            "raw_target",
            "target_path",
            "src_start_line",
            "src_start_col",
            "src_end_line",
            "src_end_col",
        ],
    ),
];

/// Everything that a database contains of one document, on the way into another one.
pub(super) struct StoredDocument {
    /// Rows of each table in [`PARTS`].
    parts: Vec<Vec<Vec<Value>>>,
    pub size: u64,
}

impl StoredDocument {
    /// `None` when the document is not indexed.
    pub(super) fn read(
        connection: &Connection,
        path: &DocumentPath,
    ) -> rusqlite::Result<Option<Self>> {
        let sql = "SELECT doc_id, coalesce(size, 0) FROM documents WHERE path = ?1";
        let mut statement = connection.prepare_cached(sql)?;
        let found = statement.query_row([path.as_str()], |row| {
            Ok((row.get::<_, i64>(0)?, row.get::<_, i64>(1)?))
        });
        let Some((id, size)) = found.optional()? else {
            return Ok(None);
        };
        let mut parts = Vec::new();
        for (table, key, columns) in PARTS {
            let names = columns.join(", ");
            let sql = format!("SELECT {names} FROM {table} WHERE {key} = ?1");
            let mut statement = connection.prepare_cached(&sql)?;
            let rows = statement.query_map([id], |row| {
                (0..columns.len()).map(|column| row.get(column)).collect()
            })?;
            parts.push(rows.collect::<Result<_, _>>()?);
        }
        Ok(Some(Self {
            parts,
            size: u64::try_from(size).unwrap_or_default(),
        }))
    }

    /// Adds the document to a database that does not have it. It counts as out of date there, and
    /// its links have to be resolved again.
    pub(super) fn insert(self, connection: &Connection) -> rusqlite::Result<()> {
        let mut id = Value::Null;
        for ((table, key, columns), rows) in PARTS.into_iter().zip(self.parts) {
            let names = columns.join(", ");
            let places = ", ?".repeat(columns.len());
            let sql = format!("INSERT INTO {table} ({key}, {names}) VALUES (?{places})");
            let mut insert = connection.prepare_cached(&sql)?;
            for row in rows {
                insert.execute(params_from_iter([id.clone()].into_iter().chain(row)))?;
            }
            // The first table gives the document its number.
            if id == Value::Null {
                let number = connection.last_insert_rowid();
                mark(connection, number, true)?;
                id = Value::Integer(number);
            }
        }
        Ok(())
    }
}

/// Notes whether the content of a document is out of date.
pub(super) fn mark(connection: &Connection, id: i64, is_stale: bool) -> rusqlite::Result<()> {
    let sql = "UPDATE documents SET stale = ?2 WHERE doc_id = ?1";
    let mut update = connection.prepare_cached(sql)?;
    update.execute(params![id, is_stale])?;
    Ok(())
}

/// Removes a document with everything that was taken out of it.
pub(super) fn remove_document(connection: &Connection, id: i64) -> rusqlite::Result<()> {
    // No foreign key leads from the full-text table to the document.
    for sql in [
        "DELETE FROM fts WHERE rowid = ?1",
        "DELETE FROM documents WHERE doc_id = ?1",
    ] {
        connection.prepare_cached(sql)?.execute([id])?;
    }
    Ok(())
}

/// Adds the rows that belong to a document, which must not have any.
fn insert_parts(
    connection: &Connection,
    id: i64,
    path: &DocumentPath,
    texts: &ExtractedDocument,
) -> rusqlite::Result<()> {
    for (name, field) in [
        ("title", &texts.title),
        ("headings", &texts.headings),
        ("body", &texts.body),
        ("meta", &texts.meta),
    ] {
        insert_segments(connection, id, name, field)?;
    }
    let mut insert = connection.prepare_cached(
        "INSERT INTO anchors (doc_id, anchor, block_id, line) VALUES (?1, ?2, ?3, ?4)",
    )?;
    for anchor in &texts.anchors {
        let text: &str = anchor.anchor.as_ref();
        insert.execute(params![id, text, anchor.block.0, anchor.line])?;
    }
    links::insert(connection, id, path, &texts.links)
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

/// Reads the line and the column in two columns that follow each other.
pub(super) fn position(row: &Row<'_>, column: usize) -> rusqlite::Result<SourcePosition> {
    let position = SourcePosition::new(row.get(column)?, row.get(column + 1)?);
    position.map_err(|error| invalid(column, Type::Integer, error))
}

/// Reads start and end from four columns that follow each other.
pub(super) fn span(row: &Row<'_>, column: usize) -> rusqlite::Result<SourceSpan> {
    let span = SourceSpan::new(position(row, column)?, position(row, column + 2)?);
    span.map_err(|error| invalid(column + 2, Type::Integer, error))
}

pub(super) fn path(row: &Row<'_>, column: usize) -> rusqlite::Result<DocumentPath> {
    let path = DocumentPath::new(row.get::<_, String>(column)?);
    path.map_err(|error| invalid(column, Type::Text, error))
}

pub(super) fn invalid(
    column: usize,
    kind: Type,
    error: impl Into<Box<dyn std::error::Error + Send + Sync>>,
) -> rusqlite::Error {
    rusqlite::Error::FromSqlConversionFailure(column, kind, error.into())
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

/// Notes why a document is not indexed, whatever was known before.
pub(super) fn set_gap(
    connection: &Connection,
    path: &DocumentPath,
    reason: CoverageReason,
    now: i64,
) -> rusqlite::Result<()> {
    remove_gap(connection, path)?;
    insert_gap(connection, path, reason, now)
}

pub(super) fn remove_gap(connection: &Connection, path: &DocumentPath) -> rusqlite::Result<()> {
    let sql = "DELETE FROM coverage_gaps WHERE path = ?1";
    connection.prepare_cached(sql)?.execute([path.as_str()])?;
    Ok(())
}

/// Replaces the regions that are no documents.
pub(super) fn replace_regions(
    connection: &Connection,
    regions: &BTreeMap<DocumentPath, CoverageReason>,
    now: i64,
) -> rusqlite::Result<()> {
    connection.execute(
        "DELETE FROM coverage_gaps WHERE path NOT IN (SELECT path FROM documents)",
        [],
    )?;
    for (path, reason) in regions {
        insert_gap(connection, path, *reason, now)?;
    }
    Ok(())
}

const ROW: &str = "SELECT path, fingerprint, stale FROM documents";

fn document_row(row: &Row<'_>) -> rusqlite::Result<DocumentRow> {
    let fingerprint: Option<String> = row.get(1)?;
    Ok(DocumentRow {
        // One that cannot be read equals no other.
        fingerprint: fingerprint.and_then(|text| DocumentFingerprint::new(text).ok()),
        is_stale: row.get(2)?,
    })
}

/// Reads what [`judge`](super::target::judge) needs to know about a path.
pub(super) fn state(
    connection: &Connection,
    path: &DocumentPath,
) -> rusqlite::Result<(Option<DocumentRow>, Option<CoverageReason>)> {
    let mut statement = connection.prepare_cached(&format!("{ROW} WHERE path = ?1"))?;
    let row = statement.query_row([path.as_str()], document_row);
    let sql = "SELECT reason FROM coverage_gaps WHERE path = ?1";
    let mut statement = connection.prepare_cached(sql)?;
    let gap = statement.query_row([path.as_str()], |row| row.get::<_, String>(0));
    let gap = gap.optional()?.and_then(|reason| parse_reason(&reason));
    Ok((row.optional()?, gap))
}

/// Same for every document. A path that is not valid belongs to nobody.
pub(super) fn documents(
    connection: &Connection,
) -> rusqlite::Result<BTreeMap<DocumentPath, DocumentRow>> {
    let mut statement = connection.prepare(ROW)?;
    let mut rows = statement.query([])?;
    let mut found = BTreeMap::new();
    while let Some(row) = rows.next()? {
        if let Ok(path) = DocumentPath::new(row.get::<_, String>(0)?) {
            found.insert(path, document_row(row)?);
        }
    }
    Ok(found)
}

/// Reads every region and document that is not indexed.
pub(super) fn gaps(
    connection: &Connection,
) -> rusqlite::Result<BTreeMap<DocumentPath, CoverageReason>> {
    let mut statement =
        connection.prepare("SELECT path, reason FROM coverage_gaps ORDER BY path")?;
    let mut rows = statement.query([])?;
    let mut found = BTreeMap::new();
    while let Some(row) = rows.next()? {
        let (path, reason): (String, String) = row.try_into()?;
        if let (Ok(path), Some(reason)) = (DocumentPath::new(path), parse_reason(&reason)) {
            found.insert(path, reason);
        }
    }
    Ok(found)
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
    let regions = gaps(connection)?.into_iter();
    let failed_regions: Vec<_> = regions
        .map(|(path, reason)| ScanFailedRegion { path, reason })
        .collect();
    let sql = "SELECT EXISTS (SELECT 1 FROM coverage_gaps)";
    let has_gap: bool = connection.query_row(sql, [], |row| row.get(0))?;
    Ok(IndexCoverage {
        complete: is_covered && !has_gap,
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
