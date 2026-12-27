//! Changes of some documents in one transaction, with the links that they concern.

use std::collections::BTreeSet;

use mdctrl_protocol::{CoverageReason, DocumentPath};
use rusqlite::{Connection, OptionalExtension};

use super::extract::ExtractedDocument;
use super::links::Resolver;
use super::rows::{self, Content};

/// What becomes of a document.
pub(super) enum Change {
    /// It has this content now.
    Write(Box<Content>),
    /// It still has the content that is indexed.
    Refresh,
    /// It exists, but its present content is not known for this reason. The old one stays and is
    /// out of date.
    Keep(CoverageReason),
    Remove,
}

/// What the links to a document depend on.
struct Before {
    id: i64,
    /// `None` when they are not known, because there is no content or other rules have read it.
    anchors: Option<BTreeSet<String>>,
}

/// Applies the changes, with at most one for each path. `files` are other paths where something may
/// have appeared or disappeared.
///
/// The links are the same as if all of them were resolved again.
pub(super) fn apply(
    connection: &Connection,
    resolver: &Resolver<'_>,
    changes: &[(DocumentPath, Change)],
    files: &[DocumentPath],
    now: i64,
) -> rusqlite::Result<()> {
    let mut concerned: BTreeSet<_> = files.iter().collect();
    let mut written = Vec::new();
    // The links wait until every document is written, so documents can refer to each other.
    for (path, change) in changes {
        match change {
            Change::Keep(reason) => rows::set_gap(connection, path, *reason, now)?,
            _ => rows::remove_gap(connection, path)?,
        }
        let is_concerned = match (change, read(connection, path)?) {
            (Change::Write(content), None) => {
                written.push(rows::insert_document(connection, path, Some(content), now)?);
                true
            }
            (Change::Write(content), Some(before)) => {
                rows::update_document(connection, before.id, path, content, now)?;
                written.push(before.id);
                before.anchors != Some(anchors(&content.texts))
            }
            (Change::Refresh, Some(before)) => {
                rows::mark(connection, before.id, false)?;
                false
            }
            (Change::Keep(_), None) => {
                rows::insert_document(connection, path, None, now)?;
                true
            }
            (Change::Keep(_), Some(before)) => {
                rows::mark(connection, before.id, true)?;
                false
            }
            (Change::Refresh | Change::Remove, None) => false,
            (Change::Remove, Some(before)) => {
                rows::remove_document(connection, before.id)?;
                true
            }
        };
        if is_concerned {
            concerned.insert(path);
        }
    }
    for id in written {
        resolver.resolve_from(id)?;
    }
    concerned
        .into_iter()
        .try_for_each(|path| resolver.resolve_to(path))
}

fn anchors(texts: &ExtractedDocument) -> BTreeSet<String> {
    let anchors = texts.anchors.iter();
    anchors.map(|found| found.anchor.to_string()).collect()
}

fn read(connection: &Connection, path: &DocumentPath) -> rusqlite::Result<Option<Before>> {
    let sql = "SELECT doc_id, fingerprint IS NOT NULL FROM documents WHERE path = ?1";
    let mut statement = connection.prepare_cached(sql)?;
    let found = statement.query_row([path.as_str()], |row| {
        Ok((row.get::<_, i64>(0)?, row.get::<_, bool>(1)?))
    });
    let Some((id, is_known)) = found.optional()? else {
        return Ok(None);
    };
    let mut statement =
        connection.prepare_cached("SELECT anchor FROM anchors WHERE doc_id = ?1")?;
    let anchors = statement.query_map([id], |row| row.get(0))?;
    let anchors: BTreeSet<String> = anchors.collect::<Result<_, _>>()?;
    Ok(Some(Before {
        id,
        anchors: is_known.then_some(anchors),
    }))
}
