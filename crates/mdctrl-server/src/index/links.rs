//! Links between documents: their rows, their resolution and the questions about them.
//!
//! A row keeps the path that its target names, also when nothing exists there. So the links that a
//! change concerns are found without reading the documents that contain them.

use std::cell::RefCell;
use std::sync::Arc;

use mdctrl_core::{ErrorReport, LinkKind};
use mdctrl_protocol::domain::common::LinkKind as WireLinkKind;
use mdctrl_protocol::domain::document::{Backlink, DocumentBacklinks, DocumentLink, DocumentLinks};
use mdctrl_protocol::{AnchorId, DocumentFingerprint, DocumentPath, PageInfo, PageRequest};
use mdctrl_render::LinkSyntax;
use rusqlite::types::Type;
use rusqlite::{Connection, OptionalExtension, Params, Row, ffi, named_params, params};

use super::IndexSnapshot;
use super::gate::failed;
use super::job::Halt;
use super::rows;
use crate::workspace::{
    LinkSource, Resources, TargetEvidence, TargetPath, WorkspaceHandle, resolve_link,
    resolve_target, shown_target,
};

fn kind_name(kind: LinkKind) -> &'static str {
    match kind {
        LinkKind::Document => "Document",
        LinkKind::Resource => "Resource",
        LinkKind::External => "External",
        LinkKind::Unresolved => "Unresolved",
    }
}

fn parse_kind(name: &str) -> Option<WireLinkKind> {
    Some(match name {
        "Document" => WireLinkKind::Document,
        "Resource" => WireLinkKind::Resource,
        "External" => WireLinkKind::External,
        "Unresolved" => WireLinkKind::Unresolved,
        _ => return None,
    })
}

/// Adds the links of a document that has none. Those that lead to a path count as broken until a
/// [`Resolver`] has looked at them.
pub(super) fn insert(
    connection: &Connection,
    id: i64,
    source: &DocumentPath,
    links: &[LinkSource],
) -> rusqlite::Result<()> {
    let mut insert = connection.prepare_cached(
        "INSERT INTO links (src_doc_id, seq, kind, raw_target, target_path,
           src_start_line, src_start_col, src_end_line, src_end_col)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
    )?;
    for (number, link) in (0_i64..).zip(links) {
        let (kind, path) = match resolve_target(source, link) {
            TargetPath::External => (LinkKind::External, None),
            TargetPath::Rejected(_) => (LinkKind::Unresolved, None),
            TargetPath::SameDocument => (LinkKind::Unresolved, Some(source.clone())),
            TargetPath::Workspace(path) => (LinkKind::Unresolved, Some(path)),
        };
        let (start, end) = (link.source_span.start(), link.source_span.end());
        insert.execute(params![
            id,
            number,
            kind_name(kind),
            link.raw_target,
            path.as_ref().map(DocumentPath::as_str),
            start.line(),
            start.column(),
            end.line(),
            end.column(),
        ])?;
    }
    Ok(())
}

/// Decides about stored links by what the database and the workspace contain. Used for one
/// transaction, because it remembers which files exist.
pub(super) struct Resolver<'a> {
    evidence: Evidence<'a>,
    halt: &'a Halt,
}

struct Evidence<'a> {
    connection: &'a Connection,
    resources: Resources,
    /// First error of a statement. The answers after it mean nothing.
    failure: RefCell<Option<rusqlite::Error>>,
}

impl Evidence<'_> {
    fn ask<T: Default>(&self, answer: rusqlite::Result<T>) -> T {
        answer.unwrap_or_else(|error| {
            self.failure.borrow_mut().get_or_insert(error);
            T::default()
        })
    }
}

impl TargetEvidence for Evidence<'_> {
    fn has_document(&self, path: &DocumentPath) -> bool {
        self.ask(is_indexed(self.connection, path))
    }

    fn has_resource(&self, path: &DocumentPath) -> bool {
        self.resources.has(path)
    }

    fn has_anchor(&self, path: &DocumentPath, anchor: &AnchorId) -> Option<bool> {
        let anchor: &str = anchor.as_ref();
        let answer = || {
            // Without a fingerprint the document has no content, or one that other rules have read.
            let mut statement = self.connection.prepare_cached(
                "SELECT EXISTS (SELECT 1 FROM anchors AS a
                                WHERE a.doc_id = d.doc_id AND a.anchor = ?2)
                 FROM documents AS d WHERE d.path = ?1 AND d.fingerprint IS NOT NULL",
            )?;
            let found = statement.query_row([path.as_str(), anchor], |row| row.get(0));
            found.optional()
        };
        self.ask(answer())
    }
}

/// Link as it is stored, with the document that contains it.
struct Stored {
    id: i64,
    source: DocumentPath,
    link: LinkSource,
}

const STORED: &str = "
SELECT l.link_id, d.path, l.raw_target,
       l.src_start_line, l.src_start_col, l.src_end_line, l.src_end_col
FROM links AS l JOIN documents AS d ON d.doc_id = l.src_doc_id";

fn stored(row: &Row<'_>) -> rusqlite::Result<Stored> {
    let raw_target: String = row.get(2)?;
    let anchor = raw_target.split_once('#').map(|(_, anchor)| anchor);
    let anchor = anchor.filter(|anchor| !anchor.is_empty());
    Ok(Stored {
        id: row.get(0)?,
        source: rows::path(row, 1)?,
        link: LinkSource {
            anchor: anchor.map(str::to_owned),
            raw_target,
            // Only addresses are read in another way, and they never lead to a path.
            syntax: LinkSyntax::Inline,
            source_span: rows::span(row, 3)?,
        },
    })
}

impl<'a> Resolver<'a> {
    pub(super) fn new(
        connection: &'a Connection,
        workspace: Arc<WorkspaceHandle>,
        halt: &'a Halt,
    ) -> Self {
        Self {
            evidence: Evidence {
                connection,
                resources: Resources::new(workspace),
                failure: RefCell::default(),
            },
            halt,
        }
    }

    /// Resolves every link of the database.
    pub(super) fn resolve_all(&self) -> rusqlite::Result<()> {
        let sql = "SELECT DISTINCT src_doc_id FROM links WHERE target_path IS NOT NULL";
        let mut statement = self.evidence.connection.prepare(sql)?;
        let sources = statement.query_map([], |row| row.get(0))?;
        let sources: Vec<i64> = sources.collect::<Result<_, _>>()?;
        sources.into_iter().try_for_each(|id| self.resolve_from(id))
    }

    /// Resolves the links that a document contains.
    pub(super) fn resolve_from(&self, id: i64) -> rusqlite::Result<()> {
        let condition = "WHERE l.src_doc_id = ?1 AND l.target_path IS NOT NULL";
        self.resolve(condition, [id])
    }

    /// Resolves the links that name this path.
    pub(super) fn resolve_to(&self, path: &DocumentPath) -> rusqlite::Result<()> {
        self.resolve("WHERE l.target_path = ?1", [path.as_str()])
    }

    fn resolve(&self, condition: &str, parameters: impl Params) -> rusqlite::Result<()> {
        let connection = self.evidence.connection;
        let mut statement = connection.prepare_cached(&format!("{STORED} {condition}"))?;
        // Read completely first, because the updates change the order in which they are found.
        let links = statement.query_map(parameters, stored)?;
        let links: Vec<_> = links.collect::<Result<_, _>>()?;
        let mut update = connection.prepare_cached(
            "UPDATE links SET kind = ?2, target_anchor = ?3, anchor_ok = ?4 WHERE link_id = ?1",
        )?;
        for Stored { id, source, link } in links {
            // Looking for a file can take long.
            if self.halt.is_cancelled() {
                let error = ffi::Error::new(ffi::SQLITE_INTERRUPT);
                return Err(rusqlite::Error::SqliteFailure(error, None));
            }
            let found = resolve_link(&source, &link, &self.evidence);
            if let Some(error) = self.evidence.failure.take() {
                return Err(error);
            }
            let anchor: Option<&str> = found.anchor.as_ref().map(AsRef::as_ref);
            let kind = kind_name(found.link.kind);
            update.execute(params![id, kind, anchor, found.anchor_exists])?;
        }
        Ok(())
    }
}

/// Files that links lead to and that are no documents, each with whether all links and whether any
/// link says that it exists. With `below`, only this path and those below it.
pub(super) fn files(
    connection: &Connection,
    below: Option<&DocumentPath>,
) -> rusqlite::Result<Vec<(DocumentPath, bool, bool)>> {
    // The character after `/` ends the paths below a directory.
    let condition = match below {
        Some(_) => {
            "(l.target_path = ?1 OR (l.target_path > ?1 || '/' AND l.target_path < ?1 || '0'))"
        }
        None => "l.target_path IS NOT NULL AND ?1 IS NULL",
    };
    let mut statement = connection.prepare_cached(&format!(
        "SELECT l.target_path, min(l.kind = 'Resource'), max(l.kind = 'Resource')
         FROM links AS l WHERE {condition}
           AND NOT EXISTS (SELECT 1 FROM documents AS d WHERE d.path = l.target_path)
         GROUP BY l.target_path"
    ))?;
    let found = statement.query_map([below.map(DocumentPath::as_str)], |row| {
        Ok((rows::path(row, 0)?, row.get(1)?, row.get(2)?))
    })?;
    found.collect()
}

/// Returns whether the index knows a document, also when it has no content of it.
pub(super) fn is_indexed(connection: &Connection, path: &DocumentPath) -> rusqlite::Result<bool> {
    let sql = "SELECT EXISTS (SELECT 1 FROM documents WHERE path = ?1)";
    let mut statement = connection.prepare_cached(sql)?;
    statement.query_row([path.as_str()], |row| row.get(0))
}

impl IndexSnapshot<'_> {
    /// Returns whether the index knows a document, also when it has no content of it.
    pub(crate) fn has_document(&self, path: &DocumentPath) -> Result<bool, ErrorReport> {
        is_indexed(&self.transaction, path).map_err(failed)
    }

    /// Returns whether this content of a document has an anchor. `None` when the index has another
    /// content or none.
    pub(crate) fn has_anchor(
        &self,
        path: &DocumentPath,
        fingerprint: &DocumentFingerprint,
        anchor: &AnchorId,
    ) -> Result<Option<bool>, ErrorReport> {
        let anchor: &str = anchor.as_ref();
        let answer = || {
            let mut statement = self.transaction.prepare_cached(
                "SELECT EXISTS (SELECT 1 FROM anchors AS a
                                WHERE a.doc_id = d.doc_id AND a.anchor = ?3)
                 FROM documents AS d WHERE d.path = ?1 AND d.fingerprint = ?2",
            )?;
            let parameters = [path.as_str(), fingerprint.as_str(), anchor];
            let found = statement.query_row(parameters, |row| row.get(0));
            found.optional()
        };
        answer().map_err(failed)
    }

    /// Links of a document in the order of its source, also broken ones.
    pub(crate) fn links(
        &self,
        path: &DocumentPath,
        page: PageRequest,
    ) -> Result<DocumentLinks, ErrorReport> {
        let source = "FROM links AS l JOIN documents AS d ON d.doc_id = l.src_doc_id
                      WHERE d.path = :path";
        let columns = "l.src_start_line, l.src_start_col, l.src_end_line, l.src_end_col,
                       l.raw_target, l.kind, l.target_path, l.target_anchor";
        let (links, page) = self.page(columns, source, "l.seq", path, page, outgoing)?;
        Ok(DocumentLinks {
            links,
            page,
            index_version: self.version,
        })
    }

    /// Links that lead to a document, by the path and the order of their sources.
    pub(crate) fn backlinks(
        &self,
        path: &DocumentPath,
        page: PageRequest,
    ) -> Result<DocumentBacklinks, ErrorReport> {
        let source = "FROM links AS l JOIN documents AS d ON d.doc_id = l.src_doc_id
                      WHERE l.target_path = :path AND l.kind = 'Document'";
        let columns = "l.src_start_line, l.src_start_col, l.src_end_line, l.src_end_col,
                       d.path, l.target_anchor";
        let (backlinks, page) = self.page(columns, source, "d.path, l.seq", path, page, |row| {
            Ok(Backlink {
                source: rows::path(row, 4)?,
                source_span: rows::span(row, 0)?,
                anchor: anchor(row, 5)?,
            })
        })?;
        Ok(DocumentBacklinks {
            backlinks,
            page,
            index_version: self.version,
        })
    }

    /// Reads one page of the links that `source` selects for a path.
    fn page<T>(
        &self,
        columns: &str,
        source: &str,
        order: &str,
        path: &DocumentPath,
        page: PageRequest,
        read: impl FnMut(&Row<'_>) -> rusqlite::Result<T>,
    ) -> Result<(Vec<T>, PageInfo), ErrorReport> {
        let answer = || {
            let sql = format!("SELECT count(*) {source}");
            let mut statement = self.transaction.prepare_cached(&sql)?;
            let parameters = named_params! { ":path": path.as_str() };
            let total: i64 = statement.query_row(parameters, |row| row.get(0))?;
            let sql =
                format!("SELECT {columns} {source} ORDER BY {order} LIMIT :limit OFFSET :offset");
            let mut statement = self.transaction.prepare_cached(&sql)?;
            let parameters = named_params! {
                ":path": path.as_str(),
                ":limit": page.limit,
                ":offset": page.offset,
            };
            let found = statement.query_map(parameters, read)?;
            let found: Vec<T> = found.collect::<Result<_, _>>()?;
            let total = u64::try_from(total).unwrap_or_default();
            let count = u64::try_from(found.len()).unwrap_or(u64::MAX);
            let info = PageInfo {
                truncated: u64::from(page.offset).saturating_add(count) < total,
                total: Some(total),
            };
            Ok((found, info))
        };
        answer().map_err(failed)
    }
}

/// A broken link does not tell where it would lead.
fn outgoing(row: &Row<'_>) -> rusqlite::Result<DocumentLink> {
    let kind = parse_kind(row.get_ref(5)?.as_str()?);
    let kind = kind.ok_or_else(|| rows::invalid(5, Type::Text, "unknown kind of a link"))?;
    let has_path = matches!(kind, WireLinkKind::Document | WireLinkKind::Resource);
    Ok(DocumentLink {
        target: shown_target(row.get(4)?, kind == WireLinkKind::External),
        kind,
        anchor: match kind {
            WireLinkKind::Document => anchor(row, 7)?,
            _ => None,
        },
        source_span: rows::span(row, 0)?,
        resolved_path: has_path.then(|| rows::path(row, 6)).transpose()?,
    })
}

fn anchor(row: &Row<'_>, column: usize) -> rusqlite::Result<Option<AnchorId>> {
    let anchor: Option<String> = row.get(column)?;
    let anchor = anchor.map(AnchorId::new).transpose();
    anchor.map_err(|error| rows::invalid(column, Type::Text, error))
}
