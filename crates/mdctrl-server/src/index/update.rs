//! Incremental work on the database in use.
//!
//! Changes are written in batches. Each of them is one transaction with one new version, and what
//! was committed stays when a later one fails or is cancelled.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use std::time::Duration;

use mdctrl_protocol::domain::index::{IndexJobResult, IndexStatus, IndexTaskKind};
use mdctrl_protocol::{
    ByteSize, DocumentFingerprint, DocumentPath, IndexVersion, Timestamp, codec,
};
use mdctrl_render::DocModel;
use rusqlite::{Connection, Transaction, TransactionBehavior};

use super::PathTable;
use super::backlog::{Regions, Stored};
use super::batch::{self, Change};
use super::extract::extract;
use super::job::{Halt, Task, index_failed};
use super::links::{self, Resolver};
use super::open::{IndexPlace, IndexStep, Unusable, published};
use super::rebuild::{BATCH_BYTES, BATCH_DOCUMENTS, MAX_REQUESTS, STEPS};
use super::rows::{self, Content};
use super::schema::{encode_weights, meta, read_meta, write_meta};
use super::service::{IndexReport, Retry};
use super::target::{IndexTarget, PathVerdict};
use super::task::{Phase, Published};
use super::writer::Worker;
use crate::dispatch::{JobOutcome, WorkerInbox};
use crate::model::ModelAnswer;
use crate::util::sqlite::{describe, is_damage};
use crate::workspace::Resources;

/// Looking at every file that links lead to takes at most this part of the time.
const CHECK_FACTOR: u32 = 20;
/// How long a transaction waits for the readers where they exclude each other.
const HOLD_LIMIT: Duration = Duration::from_secs(1);

/// Why a piece of work has ended early. The transaction in progress left nothing behind.
#[derive(Debug)]
pub(super) enum UpdateError {
    Cancelled,
    /// The database cannot be used any more.
    Damaged,
    Failed(String),
}

impl From<rusqlite::Error> for UpdateError {
    fn from(error: rusqlite::Error) -> Self {
        if is_damage(&error) {
            Self::Damaged
        } else {
            Self::Failed(describe(&error))
        }
    }
}

impl From<Unusable> for UpdateError {
    fn from(Unusable(reason): Unusable) -> Self {
        Self::Failed(reason)
    }
}

/// What a task has done so far.
#[derive(Default)]
pub(super) struct Run {
    pub written: BTreeSet<DocumentPath>,
    pub removed: BTreeSet<DocumentPath>,
    done: usize,
}

/// Change that is ready to be written, as long as the target is still the same.
struct Prepared {
    path: DocumentPath,
    target: IndexTarget,
    change: Change,
}

impl Worker {
    // Tasks.

    /// Runs a task on the database in use until nothing is left that it can do.
    pub(super) fn update(&mut self, inbox: &WorkerInbox, task: Task, halt: &Halt) {
        if let Some(job) = &task.job {
            job.run();
        }
        self.is_due = true;
        if task.job.is_some() {
            // A client that asks wants to be sure.
            self.next_check = None;
        }
        let mut run = Run::default();
        let result = self.run_batches(inbox, &task, &mut run, halt);
        let result = result.and_then(|()| self.result_of(&task, &run));
        self.requests.clear();
        match result {
            Ok(result) => {
                self.report_rest(inbox);
                self.finish(task, result);
                if self.backlog.is_blocked() {
                    self.report(inbox, IndexReport::Blocked);
                }
            }
            Err(error) => self.fail_update(inbox, Some(task), error, halt),
        }
    }

    fn run_batches(
        &mut self,
        inbox: &WorkerInbox,
        task: &Task,
        run: &mut Run,
        halt: &Halt,
    ) -> Result<(), UpdateError> {
        self.prepare(inbox, halt)?;
        // Changes that arrive later belong to the next task, so that a job comes to an end.
        let scope = match (&task.job, &task.paths) {
            (None, _) => None,
            (Some(_), Some(paths)) => Some(paths.clone()),
            (Some(_), None) => Some(self.backlog.paths()),
        };
        loop {
            let chosen = self.backlog.next(scope.as_ref(), BATCH_DOCUMENTS);
            if chosen.is_empty() && !self.backlog.has_rest() {
                return Ok(());
            }
            self.show_progress(task, run, scope.as_ref());
            let prepared = self.extract_all(inbox, chosen, halt)?;
            self.write_batch(inbox, task, prepared, run, halt)?;
            self.show_progress(task, run, scope.as_ref());
            self.check(halt)?;
            self.prepare(inbox, halt)?;
        }
    }

    fn show_progress(&self, task: &Task, run: &Run, scope: Option<&BTreeSet<DocumentPath>>) {
        let total = run.done + self.backlog.count(scope);
        self.advance(task, Phase::Extracting, run.done, total);
    }

    /// Counts what has become of the documents that a job is about.
    pub(super) fn result_of(&self, task: &Task, run: &Run) -> Result<IndexJobResult, UpdateError> {
        let status = self.board.status();
        let mut result = IndexJobResult {
            state: status.state,
            index_version: status.index_version,
            updated: 0,
            skipped: 0,
            errors: 0,
            coverage: status.coverage,
        };
        let (Some(_), Some(connection)) = (&task.job, &self.connection) else {
            return Ok(result);
        };
        let rows = rows::documents(connection)?;
        let everything = || rows.keys().cloned().collect();
        for path in &task.paths.clone().unwrap_or_else(everything) {
            let count = match rows.get(path) {
                _ if run.written.contains(path) => &mut result.updated,
                Some(row) if !row.is_stale => &mut result.skipped,
                None if run.removed.contains(path) => continue,
                _ => &mut result.errors,
            };
            *count += 1;
        }
        Ok(result)
    }

    /// Ends a task that has succeeded. The state is that of the end.
    pub(super) fn finish(&self, task: Task, mut result: IndexJobResult) {
        self.board.end(&task.job_id);
        if let Some(job) = task.job {
            let status = self.board.status();
            result.state = status.state;
            result.index_version = status.index_version;
            result.coverage = status.coverage;
            job.finish(match codec::encode_value(&result) {
                Ok(value) => JobOutcome::Succeeded(value),
                Err(_) => JobOutcome::Failed(index_failed("the result cannot be encoded")),
            });
        }
    }

    /// Ends a task, or work without one, that did not succeed.
    pub(super) fn fail_update(
        &mut self,
        inbox: &WorkerInbox,
        task: Option<Task>,
        error: UpdateError,
        halt: &Halt,
    ) {
        let job_id = task.as_ref().map(|task| task.job_id.clone());
        // An interrupted statement fails like any other.
        let error = if halt.is_cancelled() {
            UpdateError::Cancelled
        } else {
            error
        };
        let reason = match error {
            UpdateError::Cancelled => {
                if let Some(job_id) = &job_id {
                    self.board.end(job_id);
                }
                if let Some(job) = task.and_then(|task| task.job) {
                    job.finish(JobOutcome::Cancelled);
                }
                return;
            }
            UpdateError::Damaged => "index.db is damaged".to_owned(),
            UpdateError::Failed(ref reason) => reason.clone(),
        };
        // Nothing goes on before the dispatcher says so.
        self.is_paused = true;
        self.place
            .log
            .error(&format!("the index was not updated: {reason}"));
        let failure = index_failed(&reason);
        if matches!(error, UpdateError::Damaged) {
            // Another database is built, which is a task of its own.
            self.gate.report_damage();
        } else {
            self.board.fail(job_id.as_ref(), failure.clone());
            let report = IndexReport::Failed {
                job_id,
                error: failure.clone(),
                retry: Some(Retry::Update),
            };
            self.report(inbox, report);
        }
        if let Some(job) = task.and_then(|task| task.job) {
            job.finish(JobOutcome::Failed(failure));
        }
    }

    pub(super) fn check(&self, halt: &Halt) -> Result<(), UpdateError> {
        if halt.is_cancelled() {
            return Err(UpdateError::Cancelled);
        }
        if self.must_discard {
            return Err(UpdateError::Damaged);
        }
        Ok(())
    }

    // Finding out what is left.

    /// Follows the messages that have arrived, and finds out what is left to do.
    pub(super) fn prepare(&mut self, inbox: &WorkerInbox, halt: &Halt) -> Result<(), UpdateError> {
        (self.place.hook)(IndexStep::Follow)?;
        self.receive_all();
        self.check(halt)?;
        self.set_weights(inbox)?;
        self.compare()?;
        if self.is_due {
            self.look_at_files(halt)?;
        }
        self.judge()?;
        if !self.backlog.is_settled() || self.needs_rebuild() {
            self.board.doubt();
        }
        Ok(())
    }

    /// Compares the newest list of the workspace with the database, if there is one. The files that
    /// links lead to are looked at next.
    pub(super) fn compare(&mut self) -> Result<(), UpdateError> {
        // The next database is built from the newest list, and is compared with it afterwards.
        let task = self.task.as_ref();
        if task.is_some_and(|task| task.kind != IndexTaskKind::Updating) {
            return Ok(());
        }
        let (Some(connection), Some(cut)) = (&self.connection, &self.cut) else {
            return Ok(());
        };
        let stored = Stored {
            rows: rows::documents(connection)?,
            gaps: rows::gaps(connection)?,
            is_covered: read_meta(connection, meta::COVERAGE_COMPLETE)?.as_deref() == Some("1"),
        };
        self.backlog.compare(cut, &stored);
        self.workspace = Some(Arc::clone(&cut.workspace));
        self.cut = None;
        self.must_check_files = true;
        self.is_due = true;
        Ok(())
    }

    fn judge(&mut self) -> Result<(), UpdateError> {
        let Some(connection) = &self.connection else {
            return Ok(());
        };
        Ok(self.backlog.judge(|path| rows::state(connection, path))?)
    }

    /// Finds the files that have appeared or disappeared for the links to them.
    fn look_at_files(&mut self, halt: &Halt) -> Result<(), UpdateError> {
        let (Some(connection), Some(workspace)) = (&self.connection, &self.workspace) else {
            return Ok(());
        };
        let now = self.place.clock.instant();
        // One that comes too early is made up for by the next work after the pause.
        let is_check = self.must_check_files && self.next_check.is_none_or(|at| now >= at);
        if !is_check && self.hinted.is_empty() {
            return Ok(());
        }
        (self.place.hook)(IndexStep::Links)?;
        let mut found = Vec::new();
        if is_check {
            found = links::files(connection, None)?;
        } else {
            for path in &self.hinted {
                found.extend(links::files(connection, Some(path))?);
            }
        }
        let resources = Resources::new(Arc::clone(workspace));
        for (path, is_known, is_known_by_any) in found {
            if halt.is_cancelled() {
                return Err(UpdateError::Cancelled);
            }
            let exists = resources.has(&path);
            if (is_known, is_known_by_any) != (exists, exists) {
                self.backlog.add_file(path);
            }
        }
        // Only now, so that an early end loses nothing.
        self.hinted.clear();
        if is_check {
            self.must_check_files = false;
            let end = self.place.clock.instant();
            self.next_check = Some(end + (end - now) * CHECK_FACTOR);
        }
        Ok(())
    }

    // Batches.

    /// Gets the texts of the documents that need them. Those that are gone meanwhile are left out.
    fn extract_all(
        &mut self,
        inbox: &WorkerInbox,
        chosen: Vec<(DocumentPath, IndexTarget, PathVerdict)>,
        halt: &Halt,
    ) -> Result<Vec<Prepared>, UpdateError> {
        let mut chosen = chosen.into_iter();
        let mut prepared = Vec::new();
        let mut waiting: BTreeMap<u64, (DocumentPath, DocumentFingerprint)> = BTreeMap::new();
        let mut bytes = 0;
        loop {
            while waiting.len() < MAX_REQUESTS && bytes < BATCH_BYTES {
                let Some((path, target, verdict)) = chosen.next() else {
                    break;
                };
                let change = match (&target, verdict) {
                    (IndexTarget::Readable(fingerprint), PathVerdict::Apply) => {
                        let request = self.request_model(inbox, &path, fingerprint);
                        waiting.insert(request, (path, fingerprint.clone()));
                        continue;
                    }
                    (IndexTarget::Readable(_), _) => Change::Refresh,
                    (IndexTarget::Unavailable(reason), _) => Change::Keep(*reason),
                    (IndexTarget::Removed, _) => Change::Remove,
                };
                prepared.push(Prepared {
                    path,
                    target,
                    change,
                });
            }
            if waiting.is_empty() {
                return Ok(prepared);
            }
            self.receive(halt);
            self.check(halt)?;
            let answered: Vec<_> = waiting
                .extract_if(.., |request, _| self.has_answer(*request))
                .collect();
            for (request, (path, fingerprint)) in answered {
                self.check(halt)?;
                let target = IndexTarget::Readable(fingerprint.clone());
                let content = match self.take_answer(request) {
                    Some(ModelAnswer::Ready(model)) => {
                        (self.place.hook)(IndexStep::Extract)?;
                        content(&self.place, &path, fingerprint.clone(), &model)
                    }
                    Some(ModelAnswer::Failed) => None,
                    Some(ModelAnswer::Superseded) | None => {
                        self.backlog.block(&path, &target);
                        continue;
                    }
                };
                let Some(content) = content else {
                    // The next batch writes the gap.
                    self.backlog.fail(&path, fingerprint);
                    continue;
                };
                bytes += content.size.0;
                prepared.push(Prepared {
                    path,
                    target,
                    change: Change::Write(Box::new(content)),
                });
            }
        }
    }

    /// Writes what still counts in one transaction and shows it to everybody.
    fn write_batch(
        &mut self,
        inbox: &WorkerInbox,
        task: &Task,
        mut prepared: Vec<Prepared>,
        run: &mut Run,
        halt: &Halt,
    ) -> Result<(), UpdateError> {
        // What has arrived meanwhile can replace or remove what was prepared.
        self.receive_all();
        self.check(halt)?;
        self.compare()?;
        prepared.retain(|found| self.backlog.is_wanted(&found.path, &found.target));
        let (files, regions) = self.backlog.rest();
        let Some(workspace) = self.workspace.clone() else {
            return Ok(());
        };
        if prepared.is_empty() && !self.backlog.has_rest() {
            return Ok(());
        }
        let mut targets = Vec::new();
        let mut changes = Vec::new();
        for Prepared {
            path,
            target,
            change,
        } in prepared
        {
            targets.push((path.clone(), target));
            changes.push((path, change));
        }
        let hook = Arc::clone(&self.place.hook);
        let published = self.commit(halt, |transaction, now| {
            hook(IndexStep::Write)?;
            let resolver = Resolver::new(transaction, workspace, halt);
            batch::apply(transaction, &resolver, &changes, &files, now)?;
            if let Some(Regions { failed, is_covered }) = &regions {
                rows::replace_regions(transaction, failed, now)?;
                let is_covered = if *is_covered { "1" } else { "0" };
                write_meta(transaction, meta::COVERAGE_COMPLETE, is_covered)?;
            }
            Ok(())
        })?;
        self.backlog.finish_rest();
        run.done += changes.len();
        for (path, change) in changes {
            self.backlog.written(&path);
            run.written.remove(&path);
            run.removed.remove(&path);
            match change {
                Change::Write(_) => drop(run.written.insert(path)),
                Change::Remove => drop(run.removed.insert(path)),
                Change::Refresh | Change::Keep(_) => {}
            }
        }
        let judged = self.judge();
        for (path, target) in &targets {
            if judged.is_ok() && self.backlog.is_wanted(path, target) {
                // A defect must not lead to one version after the other.
                let log = self.place.log.for_path(path);
                log.error(&format!("{path} is still out of date after it was written"));
                self.backlog.block(path, target);
            }
        }
        self.show(inbox, published, task.job.is_none().then_some(task));
        judged
    }

    /// Runs `write` in a transaction that leads to the next version, and shows the paths of that
    /// version to the readers.
    fn commit(
        &mut self,
        halt: &Halt,
        write: impl FnOnce(&Transaction<'_>, i64) -> Result<(), UpdateError>,
    ) -> Result<Published, UpdateError> {
        let Some(connection) = &mut self.connection else {
            return Err(UpdateError::Damaged);
        };
        // Clients compare versions, so none is used twice.
        let version = IndexVersion(self.last_version + 1);
        let stop = halt.clone();
        connection.progress_handler(STEPS, Some(move || stop.is_cancelled()))?;
        let held = (!self.place.has_shared_memory).then(|| self.gate.hold(HOLD_LIMIT));
        let result = transact(connection, &self.place, version, write);
        drop(held);
        connection.progress_handler(0, None::<fn() -> bool>)?;
        let (published, paths) = result?;
        self.last_version = version.0;
        // Nothing can fail any more.
        let _ = (self.place.hook)(IndexStep::Committed);
        self.gate.publish(Arc::new(paths));
        let _ = (self.place.hook)(IndexStep::Published);
        Ok(published)
    }

    /// Shows the state after a commit. A task of the server ends together with what was left.
    fn show(&self, inbox: &WorkerInbox, published: Published, automatic: Option<&Task>) {
        let settled = self.settled();
        if let Some(task) = automatic.filter(|_| settled.is_some()) {
            self.board.end(&task.job_id);
        }
        self.report_version(inbox, self.board.commit(published, settled));
    }

    pub(super) fn has_other_weights(&self) -> Result<bool, UpdateError> {
        let Some(connection) = &self.connection else {
            return Ok(false);
        };
        let weights = encode_weights(&self.place.weights);
        Ok(read_meta(connection, meta::WEIGHTS)?.as_ref() != Some(&weights))
    }

    /// Tells everybody when nothing is left to do.
    pub(super) fn report_rest(&self, inbox: &WorkerInbox) {
        if let Some(status) = self.settled().and_then(|number| self.board.rest(number)) {
            self.report_version(inbox, status);
        }
    }

    fn report_version(&self, inbox: &WorkerInbox, status: IndexStatus) {
        let (status, is_new) = (Box::new(status), false);
        self.report(inbox, IndexReport::Published { status, is_new });
    }

    /// Brings the weights in the database into line with the configuration. The texts stay as they
    /// are, and results with these weights belong to another version.
    pub(super) fn set_weights(&mut self, inbox: &WorkerInbox) -> Result<(), UpdateError> {
        if self.connection.is_none() || !self.must_set_weights {
            return Ok(());
        }
        if self.has_other_weights()? {
            let weights = encode_weights(&self.place.weights);
            // Too small to be cancelled by a client.
            let halt = Halt::new(&self.cancel, None);
            let published = self.commit(&halt, |transaction, _| {
                Ok(write_meta(transaction, meta::WEIGHTS, &weights)?)
            })?;
            self.must_set_weights = false;
            self.show(inbox, published, None);
        }
        self.must_set_weights = false;
        Ok(())
    }
}

fn transact(
    connection: &mut Connection,
    place: &IndexPlace,
    version: IndexVersion,
    write: impl FnOnce(&Transaction<'_>, i64) -> Result<(), UpdateError>,
) -> Result<(Published, PathTable), UpdateError> {
    let now: Timestamp = place.clock.now();
    let transaction = connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
    write(&transaction, now.unix_millis().unwrap_or_default())?;
    write_meta(&transaction, meta::INDEX_VERSION, &version.0.to_string())?;
    write_meta(&transaction, meta::UPDATED_AT, now.as_str())?;
    let published = published(&transaction)?;
    let paths = rows::path_table(&transaction, version)?;
    (place.hook)(IndexStep::Commit)?;
    transaction.commit()?;
    Ok((published, paths))
}

/// Takes the texts out of a document. `None` when that is not possible, which concerns only this
/// document.
pub(super) fn content(
    place: &IndexPlace,
    path: &DocumentPath,
    fingerprint: DocumentFingerprint,
    model: &DocModel,
) -> Option<Content> {
    let log = place.log.for_path(path);
    let texts = match extract(model) {
        Ok(texts) => texts,
        Err(error) => {
            log.error(&format!("the texts of {path} cannot be found: {error}"));
            return None;
        }
    };
    for defect in &texts.defects {
        log.error(&format!("a link of {path} is not indexed: {defect}"));
    }
    let size = u64::try_from(model.source_map.as_str().len()).unwrap_or(u64::MAX);
    Some(Content {
        fingerprint,
        size: ByteSize(size),
        title: model.metadata.title.clone(),
        texts,
    })
}
