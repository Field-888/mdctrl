//! Building a whole database from the published documents.

use std::collections::VecDeque;
use std::sync::Arc;

use mdctrl_core::DocumentState;
use mdctrl_protocol::domain::index::IndexState;
use mdctrl_protocol::{CoverageReason, IndexVersion};
use mdctrl_render::DocModel;
use rusqlite::{Connection, OptionalExtension, TransactionBehavior};

use super::extract::extract;
use super::links::Resolver;
use super::open::{IndexStep, OpenedIndex, Unusable};
use super::rows::{self, Content};
use super::task::Phase;
use super::writer::{IndexMessage, Worker};
use crate::dispatch::{WorkerInbox, WorkerMessage};
use crate::model::{ModelAnswer, ModelRequest};
use crate::workspace::{
    PublishedDocument, ScanProgress, UnreadableReason, WorkspaceHandle, WorkspaceSnapshot,
};

/// Largest transaction.
const BATCH_DOCUMENTS: usize = 64;
const BATCH_BYTES: u64 = 32 * 1024 * 1024;
/// Models that are requested ahead.
const MAX_REQUESTS: usize = 8;
/// Documents that are looked up in the finished database.
const SAMPLES: usize = 16;
/// Steps of the database engine between two looks at the cancellation.
pub(super) const STEPS: i32 = 10_000;

pub(super) enum BuildError {
    /// The server is about to end.
    Cancelled,
    Failed(String),
}

impl<T: Into<Unusable>> From<T> for BuildError {
    fn from(error: T) -> Self {
        let Unusable(reason) = error.into();
        Self::Failed(reason)
    }
}

/// Document on its way into the database.
struct Item<'a> {
    document: &'a PublishedDocument,
    /// Number of the request for its model, or what is known already.
    material: Result<Material, u64>,
}

enum Material {
    Model(Arc<DocModel>),
    /// There is no content for this reason.
    Gap(CoverageReason),
    /// The content is another one by now.
    Superseded,
}

impl Worker {
    /// Builds a database and puts it in place. The state tells whether it shows the documents as
    /// they are in the snapshot.
    pub(super) fn build(
        &mut self,
        inbox: &WorkerInbox,
        snapshot: &WorkspaceSnapshot,
        workspace: Arc<WorkspaceHandle>,
    ) -> Result<(OpenedIndex, IndexState), BuildError> {
        let result = self.try_build(inbox, snapshot, workspace);
        // An interrupted statement fails like any other.
        if self.cancel.is_cancelled() && result.is_err() {
            return Err(BuildError::Cancelled);
        }
        result
    }

    fn try_build(
        &mut self,
        inbox: &WorkerInbox,
        snapshot: &WorkspaceSnapshot,
        workspace: Arc<WorkspaceHandle>,
    ) -> Result<(OpenedIndex, IndexState), BuildError> {
        let total = snapshot.documents().count();
        self.board.advance(Phase::Extracting, 0, total);
        let place = self.place.clone();
        let (candidate, mut connection) = place.create()?;
        let cancel = self.cancel.clone();
        connection.progress_handler(STEPS, Some(move || cancel.is_cancelled()))?;
        let is_current = self.fill(&mut connection, inbox, snapshot, total)?;
        // Only now it is known which documents and anchors exist.
        let transaction = connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
        Resolver::new(&transaction, workspace, &self.cancel).resolve_all()?;
        transaction.commit()?;

        self.board.advance(Phase::Verifying, total, total);
        (place.hook)(IndexStep::Verify)?;
        verify(&connection, total)?;
        let is_covered = snapshot.is_complete();
        // Clients compare versions, so none is used twice.
        let version = IndexVersion(self.last_version + 1);
        place.seal(&mut connection, version, is_covered)?;
        connection
            .close()
            .map_err(|(_, error)| Unusable::from(error))?;
        if self.cancel.is_cancelled() {
            return Err(BuildError::Cancelled);
        }
        self.board.advance(Phase::Switching, total, total);
        let opened = candidate.install()?;
        let state = if is_current {
            IndexState::Ready
        } else {
            IndexState::Stale
        };
        Ok((opened, state))
    }

    /// Writes every document. Returns whether all of them still had the content of the snapshot.
    fn fill(
        &mut self,
        connection: &mut Connection,
        inbox: &WorkerInbox,
        snapshot: &WorkspaceSnapshot,
        total: usize,
    ) -> Result<bool, BuildError> {
        let progress = snapshot.progress.as_ref();
        let now = self.place.clock.now().unix_millis().unwrap_or_default();
        let mut documents = snapshot.documents();
        let mut items: VecDeque<Item<'_>> = VecDeque::new();
        let mut is_current = true;
        let mut done = 0;
        loop {
            let transaction =
                connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
            let (mut count, mut bytes) = (0, 0);
            while count < BATCH_DOCUMENTS && bytes < BATCH_BYTES {
                while items.len() < MAX_REQUESTS
                    && let Some(document) = documents.next()
                {
                    items.push_back(self.begin(inbox, document, progress));
                }
                let Some(item) = items.front_mut() else {
                    break;
                };
                let material = match &item.material {
                    Ok(_) => items.pop_front().and_then(|item| {
                        let document = item.document;
                        item.material.ok().map(|material| (document, material))
                    }),
                    Err(_) => {
                        self.receive(&mut items)?;
                        continue;
                    }
                };
                let Some((document, material)) = material else {
                    break;
                };
                if self.cancel.is_cancelled() {
                    return Err(BuildError::Cancelled);
                }
                (self.place.hook)(IndexStep::Write)?;
                is_current &= !matches!(material, Material::Superseded);
                bytes += self.write(&transaction, document, material, now)?;
                count += 1;
                done += 1;
                self.board.advance(Phase::Extracting, done, total);
            }
            if count == 0 {
                for (path, reason) in &progress.failed_regions {
                    rows::insert_gap(&transaction, path, *reason, now)?;
                }
                transaction.commit()?;
                return Ok(is_current);
            }
            transaction.commit()?;
        }
    }

    /// Decides what is known about a document, or asks for its model.
    fn begin<'a>(
        &mut self,
        inbox: &WorkerInbox,
        document: &'a PublishedDocument,
        progress: &ScanProgress,
    ) -> Item<'a> {
        let material = match (gap(document, progress), document.document.version()) {
            (Some(reason), _) => Ok(Material::Gap(reason)),
            (None, None) => Ok(Material::Gap(CoverageReason::ReadFailed)),
            (None, Some(version)) => {
                self.last_request += 1;
                let (request, sender) = (self.last_request, self.sender.clone());
                let path = document.document.path().clone();
                let fingerprint = version.fingerprint.clone();
                let message = ModelRequest::new(path, fingerprint, move |answer| {
                    // Fails only when the thread has ended.
                    let _ = sender.send(IndexMessage::Model { request, answer });
                });
                // A request that is not accepted is dropped, and that is an answer as well.
                inbox.send(WorkerMessage::Command(Box::new(message)));
                Err(request)
            }
        };
        Item { document, material }
    }

    /// Waits for the next answer.
    fn receive(&mut self, items: &mut VecDeque<Item<'_>>) -> Result<(), BuildError> {
        match self.receiver.recv() {
            Ok(IndexMessage::Model { request, answer }) => {
                let mut items = items.iter_mut();
                let item = items.find(|item| matches!(item.material, Err(id) if id == request));
                // Answers to a build that has failed belong to nobody.
                if let Some(item) = item {
                    item.material = Ok(match answer {
                        ModelAnswer::Ready(model) => Material::Model(model),
                        ModelAnswer::Failed => Material::Gap(CoverageReason::ReadFailed),
                        ModelAnswer::Superseded => Material::Superseded,
                    });
                }
                Ok(())
            }
            // The dispatcher starts no second build, and there is no other database.
            Ok(IndexMessage::Build { .. } | IndexMessage::Discard) => Ok(()),
            Ok(IndexMessage::Stop) | Err(_) => {
                self.cancel.cancel();
                Err(BuildError::Cancelled)
            }
        }
    }

    /// Writes one document and returns the size of its source.
    fn write(
        &self,
        connection: &Connection,
        published: &PublishedDocument,
        material: Material,
        now: i64,
    ) -> Result<u64, BuildError> {
        let document = &published.document;
        let path = document.path();
        let gap = match material {
            Material::Model(model) => {
                let version = document.version();
                match (extract(&model), version) {
                    (Ok(texts), Some(version)) => {
                        for defect in &texts.defects {
                            let log = self.place.log.for_path(path);
                            log.error(&format!("a link of {path} is not indexed: {defect}"));
                        }
                        let size = document.size().unwrap_or_default();
                        let content = Content {
                            fingerprint: version.fingerprint.clone(),
                            size,
                            title: model.metadata.title.clone(),
                            texts,
                        };
                        rows::insert_document(connection, path, Some(&content), now)?;
                        return Ok(size.0);
                    }
                    (result, _) => {
                        // One document with a defect does not keep the others out of the index.
                        let reason = result.err().map(|error| error.to_string());
                        let reason = reason.unwrap_or_default();
                        let log = self.place.log.for_path(path);
                        log.error(&format!("the texts of {path} cannot be found: {reason}"));
                        Some(CoverageReason::ReadFailed)
                    }
                }
            }
            Material::Gap(reason) => Some(reason),
            Material::Superseded => None,
        };
        rows::insert_document(connection, path, None, now)?;
        if let Some(reason) = gap {
            rows::insert_gap(connection, path, reason, now)?;
        }
        Ok(0)
    }
}

/// Why a document has no content that can be indexed.
fn gap(published: &PublishedDocument, progress: &ScanProgress) -> Option<CoverageReason> {
    match published.document.state() {
        DocumentState::Present => published
            .parse
            .is_err()
            .then_some(CoverageReason::ReadFailed),
        DocumentState::Unreadable => Some(match published.unreadable {
            Some(UnreadableReason::PermissionDenied) => CoverageReason::PermissionDenied,
            _ => CoverageReason::ReadFailed,
        }),
        DocumentState::Unknown | DocumentState::Deleted => {
            let mut region = Some(published.document.path().clone());
            while let Some(path) = region {
                // Without its rules a directory can still be read.
                let reason = progress.failed_regions.get(&path);
                match reason.filter(|reason| **reason != CoverageReason::RuleUnavailable) {
                    Some(reason) => return Some(*reason),
                    None => region = path.parent(),
                }
            }
            Some(CoverageReason::ReadFailed)
        }
    }
}

/// Checks a finished database before anybody can see it.
fn verify(connection: &Connection, total: usize) -> Result<(), Unusable> {
    let fail = |what: &str| Err(Unusable(format!("the new database is damaged: {what}")));
    let verdict: String =
        connection.query_row("PRAGMA integrity_check(1)", [], |row| row.get(0))?;
    if verdict != "ok" {
        return fail("integrity check");
    }
    connection.execute(
        "INSERT INTO fts (fts, rank) VALUES ('integrity-check', 1)",
        [],
    )?;
    let is_invalid = connection
        .query_row("PRAGMA foreign_key_check", [], |_| Ok(()))
        .optional()?;
    if is_invalid.is_some() {
        return fail("foreign keys");
    }
    let texts: i64 = connection.query_row("SELECT count(*) FROM fts", [], |row| row.get(0))?;
    let matching: i64 = connection.query_row(
        "SELECT count(*) FROM documents JOIN fts ON fts.rowid = documents.doc_id
         WHERE fts.path = documents.path",
        [],
        |row| row.get(0),
    )?;
    let expected = i64::try_from(total).unwrap_or(i64::MAX);
    if (texts, matching) != (expected, expected) {
        return fail("number of documents");
    }
    let step = total.div_ceil(SAMPLES).max(1);
    let mut sample =
        connection.prepare("SELECT path FROM documents WHERE doc_id % ?1 = 0 ORDER BY doc_id")?;
    let step = i64::try_from(step).unwrap_or(i64::MAX);
    let paths = sample.query_map([step], |row| row.get::<_, String>(0))?;
    let mut search = connection.prepare(
        "SELECT count(*) FROM fts JOIN documents ON documents.doc_id = fts.rowid
         WHERE fts MATCH ?1 AND documents.path = ?2",
    )?;
    for path in paths {
        let path = path?;
        let query = format!("path : \"{}\"", path.replace('"', "\"\""));
        let found: i64 = search.query_row([&query, &path], |row| row.get(0))?;
        if found != 1 {
            return fail("full-text search");
        }
    }
    Ok(())
}
