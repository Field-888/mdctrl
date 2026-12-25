//! Building a whole database from the published documents.

use std::collections::VecDeque;
use std::sync::Arc;

use mdctrl_protocol::{CoverageReason, DocumentFingerprint, DocumentPath, IndexVersion};
use mdctrl_render::DocModel;
use rusqlite::{Connection, OptionalExtension, TransactionBehavior};

use super::backlog::Cut;
use super::job::{Halt, Task};
use super::links::Resolver;
use super::open::{IndexStep, OpenedIndex, Unusable};
use super::rows;
use super::target::{IndexTarget, target_of};
use super::task::Phase;
use super::update::content;
use super::writer::Worker;
use crate::dispatch::WorkerInbox;
use crate::model::ModelAnswer;

/// Largest transaction.
pub(super) const BATCH_DOCUMENTS: usize = 64;
pub(super) const BATCH_BYTES: u64 = 32 * 1024 * 1024;
/// Models that are requested ahead.
pub(super) const MAX_REQUESTS: usize = 8;
/// Documents that are looked up in the finished database.
const SAMPLES: usize = 16;
/// Steps of the database engine between two looks at the cancellation.
pub(super) const STEPS: i32 = 10_000;

pub(super) enum BuildError {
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
    path: &'a DocumentPath,
    material: Material,
}

enum Material {
    /// The model was requested with this number.
    Requested(u64, DocumentFingerprint),
    /// There is no content for this reason.
    Gap(CoverageReason),
}

/// What is written for a document.
enum Written {
    Model(DocumentFingerprint, Arc<DocModel>),
    Gap(CoverageReason),
    /// The content is another one by now. Its change follows.
    Superseded,
}

impl Worker {
    /// Builds a database with the documents of `cut` and puts it in place.
    pub(super) fn build(
        &mut self,
        inbox: &WorkerInbox,
        task: &Task,
        cut: &Cut,
        halt: &Halt,
    ) -> Result<OpenedIndex, BuildError> {
        let result = self.try_build(inbox, task, cut, halt);
        self.requests.clear();
        // An interrupted statement fails like any other.
        if halt.is_cancelled() && result.is_err() {
            return Err(BuildError::Cancelled);
        }
        result
    }

    fn try_build(
        &mut self,
        inbox: &WorkerInbox,
        task: &Task,
        cut: &Cut,
        halt: &Halt,
    ) -> Result<OpenedIndex, BuildError> {
        let total = cut.snapshot.documents().count();
        self.advance(task, Phase::Extracting, 0, total);
        let place = self.place.clone();
        let (candidate, mut connection) = place.create()?;
        let stop = halt.clone();
        connection.progress_handler(STEPS, Some(move || stop.is_cancelled()))?;
        self.fill(&mut connection, inbox, task, cut, halt)?;
        // Only now it is known which documents and anchors exist.
        let transaction = connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
        Resolver::new(&transaction, Arc::clone(&cut.workspace), halt).resolve_all()?;
        transaction.commit()?;

        self.advance(task, Phase::Verifying, total, total);
        (place.hook)(IndexStep::Verify)?;
        verify(&connection, total)?;
        // Clients compare versions, so none is used twice.
        let version = IndexVersion(self.last_version + 1);
        place.seal(&mut connection, version, cut.snapshot.is_complete())?;
        connection
            .close()
            .map_err(|(_, error)| Unusable::from(error))?;
        if halt.is_cancelled() {
            return Err(BuildError::Cancelled);
        }
        self.advance(task, Phase::Switching, total, total);
        Ok(candidate.install()?)
    }

    /// Writes every document.
    fn fill(
        &mut self,
        connection: &mut Connection,
        inbox: &WorkerInbox,
        task: &Task,
        cut: &Cut,
        halt: &Halt,
    ) -> Result<(), BuildError> {
        let progress = cut.snapshot.progress.as_ref();
        let now = self.place.clock.now().unix_millis().unwrap_or_default();
        let total = cut.snapshot.documents().count();
        let mut documents = cut.snapshot.documents();
        let mut items: VecDeque<Item<'_>> = VecDeque::new();
        let mut done = 0;
        loop {
            let transaction =
                connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
            let (mut count, mut bytes) = (0, 0);
            while count < BATCH_DOCUMENTS && bytes < BATCH_BYTES {
                while items.len() < MAX_REQUESTS
                    && let Some(published) = documents.next()
                {
                    let path = published.document.path();
                    let material = match target_of(published, progress) {
                        IndexTarget::Readable(fingerprint) => {
                            let request = self.request_model(inbox, path, &fingerprint);
                            Material::Requested(request, fingerprint)
                        }
                        IndexTarget::Unavailable(reason) => Material::Gap(reason),
                        // The list has no such documents.
                        IndexTarget::Removed => continue,
                    };
                    items.push_back(Item { path, material });
                }
                let Some(item) = items.front() else {
                    break;
                };
                let written = match &item.material {
                    Material::Gap(reason) => Written::Gap(*reason),
                    Material::Requested(request, fingerprint) => match self.take_answer(*request) {
                        Some(ModelAnswer::Ready(model)) => {
                            Written::Model(fingerprint.clone(), model)
                        }
                        Some(ModelAnswer::Failed) => {
                            let failed = fingerprint.clone();
                            self.backlog.remember_failure(item.path, failed);
                            Written::Gap(CoverageReason::ReadFailed)
                        }
                        Some(ModelAnswer::Superseded) => Written::Superseded,
                        None => {
                            self.receive(halt);
                            if halt.is_cancelled() {
                                return Err(BuildError::Cancelled);
                            }
                            continue;
                        }
                    },
                };
                let path = item.path;
                items.pop_front();
                if halt.is_cancelled() {
                    return Err(BuildError::Cancelled);
                }
                (self.place.hook)(IndexStep::Write)?;
                bytes += self.write(&transaction, path, written, now)?;
                count += 1;
                done += 1;
                self.advance(task, Phase::Extracting, done, total);
            }
            if count == 0 {
                for (path, reason) in &progress.failed_regions {
                    rows::insert_gap(&transaction, path, *reason, now)?;
                }
                transaction.commit()?;
                return Ok(());
            }
            transaction.commit()?;
        }
    }

    /// Writes one document and returns the size of its source.
    fn write(
        &mut self,
        connection: &Connection,
        path: &DocumentPath,
        written: Written,
        now: i64,
    ) -> Result<u64, BuildError> {
        let gap = match written {
            Written::Model(fingerprint, model) => {
                if let Some(content) = content(&self.place, path, fingerprint.clone(), &model) {
                    rows::insert_document(connection, path, Some(&content), now)?;
                    return Ok(content.size.0);
                }
                // One document with a defect does not keep the others out of the index.
                self.backlog.remember_failure(path, fingerprint);
                Some(CoverageReason::ReadFailed)
            }
            Written::Gap(reason) => Some(reason),
            Written::Superseded => None,
        };
        rows::insert_document(connection, path, None, now)?;
        if let Some(reason) = gap {
            rows::insert_gap(connection, path, reason, now)?;
        }
        Ok(0)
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
