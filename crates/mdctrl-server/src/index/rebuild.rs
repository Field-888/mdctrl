//! Building a whole database from the published documents.
//!
//! The one in use stays as it is until the new one is complete. Documents that cannot be read now
//! are taken over from it.

use std::collections::{BTreeMap, VecDeque};
use std::sync::Arc;

use mdctrl_core::workspace::Tokenizer;
use mdctrl_protocol::{CoverageReason, DocumentFingerprint, DocumentPath};
use mdctrl_render::DocModel;
use rusqlite::{Connection, OptionalExtension, TransactionBehavior};

use super::backlog::Cut;
use super::job::{Halt, Task};
use super::links::Resolver;
use super::open::{IndexStep, Unusable};
use super::rows::{self, StoredDocument};
use super::target::IndexTarget;
use super::task::{Phase, Published};
use super::update::{UpdateError, content};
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
    /// The configuration has another tokenizer by now, so the new database is of no use.
    OtherTokenizer,
    /// The database in use cannot be used any more.
    Damaged,
    Failed(String),
}

/// Error of the database in use.
impl From<UpdateError> for BuildError {
    fn from(error: UpdateError) -> Self {
        match error {
            UpdateError::Cancelled => Self::Cancelled,
            UpdateError::Damaged => Self::Damaged,
            UpdateError::Failed(reason) => Self::Failed(reason),
        }
    }
}

impl<T: Into<Unusable>> From<T> for BuildError {
    fn from(error: T) -> Self {
        let Unusable(reason) = error.into();
        Self::Failed(reason)
    }
}

/// Document on its way into the database.
struct Item {
    path: DocumentPath,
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
    /// What the database in use has, because of this gap. Without a gap, the content is another one
    /// by now, and its change follows.
    Old(Option<CoverageReason>),
}

impl Worker {
    /// Builds a database with the documents of `cut` and puts it in place.
    pub(super) fn build(
        &mut self,
        inbox: &WorkerInbox,
        task: &Task,
        cut: &Cut,
        halt: &Halt,
    ) -> Result<Published, BuildError> {
        let result = self.try_build(inbox, task, cut, halt);
        self.requests.clear();
        match result {
            // An interrupted statement fails like any other.
            Err(BuildError::Failed(_)) if halt.is_cancelled() => Err(BuildError::Cancelled),
            result => result,
        }
    }

    fn try_build(
        &mut self,
        inbox: &WorkerInbox,
        task: &Task,
        cut: &Cut,
        halt: &Halt,
    ) -> Result<Published, BuildError> {
        // Has the tokenizer of this moment, whatever arrives later.
        let place = self.place.clone();
        let (candidate, mut connection) = place.create()?;
        let stop = halt.clone();
        connection.progress_handler(STEPS, Some(move || stop.is_cancelled()))?;
        let total = self.fill(&mut connection, inbox, task, cut, halt)?;
        // Only now it is known which documents and anchors exist.
        let transaction = connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
        Resolver::new(&transaction, Arc::clone(&cut.workspace), halt).resolve_all()?;
        transaction.commit()?;

        self.advance(task, Phase::Verifying, total, total);
        (place.hook)(IndexStep::Verify)?;
        verify(&connection, total)?;
        connection
            .close()
            .map_err(|(_, error)| Unusable::from(error))?;
        self.advance(task, Phase::Switching, total, total);
        self.switch(inbox, &candidate, cut.snapshot.is_complete(), halt)
    }

    /// Safe point of a build. Follows what has arrived, but only weights change the database in
    /// use. Everything else waits until the build has ended.
    pub(super) fn pass(
        &mut self,
        inbox: &WorkerInbox,
        tokenizer: Tokenizer,
        halt: &Halt,
    ) -> Result<(), BuildError> {
        self.receive_all();
        self.check(halt)?;
        if self.place.tokenizer != tokenizer {
            return Err(BuildError::OtherTokenizer);
        }
        Ok(self.set_weights(inbox)?)
    }

    /// Writes every document and returns their number.
    fn fill(
        &mut self,
        connection: &mut Connection,
        inbox: &WorkerInbox,
        task: &Task,
        cut: &Cut,
        halt: &Halt,
    ) -> Result<usize, BuildError> {
        let tokenizer = self.place.tokenizer;
        let known = match &self.connection {
            Some(active) => rows::documents(active).map_err(UpdateError::from)?,
            None => BTreeMap::new(),
        };
        let mut targets = cut.targets(known.keys());
        let regions = cut.regions(&targets);
        targets.retain(|_, target| *target != IndexTarget::Removed);
        let total = targets.len();
        self.advance(task, Phase::Extracting, 0, total);
        let now = self.place.clock.now().unix_millis().unwrap_or_default();
        let mut targets = targets.into_iter();
        let mut items: VecDeque<Item> = VecDeque::new();
        let mut done = 0;
        loop {
            let transaction =
                connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
            let (mut count, mut bytes) = (0, 0);
            while count < BATCH_DOCUMENTS && bytes < BATCH_BYTES {
                while items.len() < MAX_REQUESTS
                    && let Some((path, target)) = targets.next()
                {
                    let material = match target {
                        IndexTarget::Readable(fingerprint) => {
                            let request = self.request_model(inbox, &path, &fingerprint);
                            Material::Requested(request, fingerprint)
                        }
                        IndexTarget::Unavailable(reason) => Material::Gap(reason),
                        // Left out above.
                        IndexTarget::Removed => continue,
                    };
                    items.push_back(Item { path, material });
                }
                let Some(Item { path, material }) = items.pop_front() else {
                    break;
                };
                let written = match material {
                    Material::Gap(reason) => Written::Old(Some(reason)),
                    Material::Requested(request, fingerprint) => match self.take_answer(request) {
                        Some(ModelAnswer::Ready(model)) => Written::Model(fingerprint, model),
                        Some(ModelAnswer::Failed) => {
                            self.backlog.remember_failure(&path, fingerprint);
                            Written::Old(Some(CoverageReason::ReadFailed))
                        }
                        Some(ModelAnswer::Superseded) => Written::Old(None),
                        None => {
                            let material = Material::Requested(request, fingerprint);
                            items.push_front(Item { path, material });
                            self.receive(halt);
                            self.pass(inbox, tokenizer, halt)?;
                            continue;
                        }
                    },
                };
                (self.place.hook)(IndexStep::Write)?;
                self.pass(inbox, tokenizer, halt)?;
                bytes += self.write(&transaction, &path, written, now)?;
                count += 1;
                done += 1;
                self.advance(task, Phase::Extracting, done, total);
            }
            if count == 0 {
                for (path, reason) in &regions.failed {
                    rows::insert_gap(&transaction, path, *reason, now)?;
                }
                transaction.commit()?;
                return Ok(total);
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
                    self.backlog.forget_failure(path);
                    rows::insert_document(connection, path, Some(&content), now)?;
                    return Ok(content.size.0);
                }
                // One document with a defect does not keep the others out of the index.
                self.backlog.remember_failure(path, fingerprint);
                Some(CoverageReason::ReadFailed)
            }
            Written::Old(gap) => gap,
        };
        if let Some(reason) = gap {
            rows::insert_gap(connection, path, reason, now)?;
        }
        let old = match &self.connection {
            Some(active) => StoredDocument::read(active, path).map_err(UpdateError::from)?,
            None => None,
        };
        let Some(old) = old else {
            rows::insert_document(connection, path, None, now)?;
            return Ok(0);
        };
        let size = old.size;
        old.insert(connection)?;
        Ok(size)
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
    let is_astray: bool = connection.query_row(
        "SELECT EXISTS (SELECT 1 FROM links AS l WHERE l.kind = 'Document'
           AND NOT EXISTS (SELECT 1 FROM documents AS d WHERE d.path = l.target_path))",
        [],
        |row| row.get(0),
    )?;
    if is_astray {
        return fail("links");
    }
    find_samples(connection, total)
}

/// Looks up some of the `total` documents by their texts.
pub(super) fn find_samples(connection: &Connection, total: usize) -> Result<(), Unusable> {
    let fail = |what: &str| Err(Unusable(format!("the new database is damaged: {what}")));
    let step = i64::try_from(total.div_ceil(SAMPLES).max(1)).unwrap_or(i64::MAX);
    let mut sample =
        connection.prepare("SELECT path FROM documents WHERE doc_id % ?1 = 0 ORDER BY doc_id")?;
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
