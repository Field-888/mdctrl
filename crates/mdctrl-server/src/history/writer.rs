//! Transactions that record observations.
//!
//! What an observation means is decided by core alone. A transaction contains every row that an
//! observation leads to, together with the key that tells later that it was recorded.

use std::collections::{BTreeMap, BTreeSet};

use mdctrl_core::{
    DocumentObservation, DocumentState, History, HistoryNode, HistoryNodeKind, ObservationContext,
    SeriesPolicy,
};
use mdctrl_protocol::{DocumentPath, DocumentVersion, Timestamp};
use rusqlite::{
    Connection, ErrorCode, OptionalExtension, Transaction, TransactionBehavior, params,
};

use super::ids::NextIds;
use super::open::{HistoryPlace, KnownPath, LaunchBinding, Step, StepHook, known_paths};
use super::replay::{RebuildError, StoredPath, load_changes, load_path, rebuild};
use super::schema::{NO_CHANGE, Named, REFUSED};
use super::{HistoryAck, HistoryInput, HistoryResult, InputSeq, Recorded};
use crate::logging::Log;
use crate::util::sqlite::{describe, is_damage};

/// Histories that stay in memory.
const MAX_HISTORIES: usize = 256;

/// What has to happen before the next attempt.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum Remedy {
    /// Nothing. The connection still works.
    Wait,
    /// The connection is not usable any more.
    Reopen,
    /// The content of the database is contradictory.
    Replace,
    /// One of the inputs can never be recorded.
    Discard,
}

/// A transaction that failed.
#[derive(Debug)]
pub(super) struct WriteFailure {
    pub remedy: Remedy,
    /// The end of the transaction reported the failure, so it may have taken effect.
    pub is_uncertain: bool,
    pub reason: String,
}

impl WriteFailure {
    pub(super) fn new(remedy: Remedy, reason: &str) -> Self {
        Self {
            remedy,
            is_uncertain: false,
            reason: reason.to_owned(),
        }
    }

    fn uncertain(error: rusqlite::Error) -> Self {
        Self {
            is_uncertain: true,
            ..Self::from(error)
        }
    }
}

impl From<rusqlite::Error> for WriteFailure {
    fn from(error: rusqlite::Error) -> Self {
        let remedy = match error.sqlite_error_code() {
            _ if is_damage(&error) => Remedy::Replace,
            Some(ErrorCode::ConstraintViolation | ErrorCode::TooBig) => Remedy::Discard,
            Some(ErrorCode::DiskFull | ErrorCode::DatabaseBusy | ErrorCode::DatabaseLocked) => {
                Remedy::Wait
            }
            _ => Remedy::Reopen,
        };
        Self::new(remedy, &describe(&error))
    }
}

type Outcome<T> = Result<T, WriteFailure>;

/// Histories of the documents that changed last.
#[derive(Default)]
struct Histories {
    entries: BTreeMap<DocumentPath, (u64, History)>,
    last_use: u64,
}

impl Histories {
    fn take(&mut self, path: &DocumentPath) -> Option<History> {
        self.entries.remove(path).map(|(_, history)| history)
    }

    fn put(&mut self, path: &DocumentPath, history: History) {
        self.last_use += 1;
        self.entries.insert(path.clone(), (self.last_use, history));
        if self.entries.len() > MAX_HISTORIES {
            let oldest = self.entries.iter().min_by_key(|(_, (used, _))| *used);
            if let Some(path) = oldest.map(|(path, _)| path.clone()) {
                self.entries.remove(&path);
            }
        }
    }
}

/// Owner of the only connection that writes.
pub(super) struct Writer {
    connection: Connection,
    binding: LaunchBinding,
    policy: SeriesPolicy,
    hook: StepHook,
    log: Log,
    histories: Histories,
    /// Documents whose rows contradict each other. Nothing is added to them.
    blocked: BTreeSet<DocumentPath>,
}

impl Writer {
    pub(super) fn new(
        place: &HistoryPlace,
        connection: Connection,
        binding: LaunchBinding,
        policy: SeriesPolicy,
    ) -> Self {
        Self {
            connection,
            binding,
            policy,
            hook: StepHook::clone(&place.hook),
            log: place.log.clone(),
            histories: Histories::default(),
            blocked: BTreeSet::new(),
        }
    }

    pub(super) fn set_policy(&mut self, policy: SeriesPolicy) {
        self.policy = policy;
    }

    /// Records observations in one transaction, all of them or none.
    pub(super) fn write(&mut self, inputs: &[HistoryInput]) -> Outcome<Vec<HistoryAck>> {
        let result = self.try_write(inputs);
        if result.is_err() {
            // What is in memory may be ahead of the database now.
            for input in inputs {
                self.histories.take(&input.path);
            }
        }
        result
    }

    fn try_write(&mut self, inputs: &[HistoryInput]) -> Outcome<Vec<HistoryAck>> {
        (self.hook)(Step::Begin)?;
        let mut batch = Batch {
            transaction: self
                .connection
                .transaction_with_behavior(TransactionBehavior::Immediate)?,
            binding: &self.binding,
            policy: &self.policy,
            hook: &self.hook,
            log: &self.log,
            histories: &mut self.histories,
            blocked: &mut self.blocked,
        };
        let mut acks = Vec::with_capacity(inputs.len());
        for input in inputs {
            acks.push(HistoryAck {
                seq: input.seq,
                path: input.path.clone(),
                result: batch.apply(input)?,
            });
        }
        let transaction = batch.transaction;
        (self.hook)(Step::Commit).map_err(WriteFailure::uncertain)?;
        transaction.commit().map_err(WriteFailure::uncertain)?;
        (self.hook)(Step::Committed).map_err(WriteFailure::uncertain)?;
        Ok(acks)
    }

    /// Finds out whether a transaction with these inputs took effect. `None` when it did not.
    pub(super) fn verify(&mut self, inputs: &[HistoryInput]) -> Outcome<Option<Vec<HistoryAck>>> {
        // A transaction of its own, so that all keys are looked up in one state.
        let transaction = self.connection.transaction()?;
        let mut acks = Vec::new();
        for input in inputs {
            if let Some(result) = applied(&transaction, &self.binding, input)? {
                acks.push(HistoryAck {
                    seq: input.seq,
                    path: input.path.clone(),
                    result,
                });
            }
        }
        if acks.is_empty() {
            Ok(None)
        } else if acks.len() == inputs.len() {
            Ok(Some(acks))
        } else {
            let reason = "a transaction was recorded in part";
            Err(WriteFailure::new(Remedy::Replace, reason))
        }
    }

    /// Notes when documents were seen the last time. Documents without a record are left out.
    pub(super) fn touch(&mut self, touches: &BTreeMap<DocumentPath, Timestamp>) -> Outcome<()> {
        (self.hook)(Step::Begin)?;
        let transaction = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        for (path, at) in touches {
            (self.hook)(Step::Write)?;
            set_observed(&transaction, path, millis(at)?)?;
        }
        (self.hook)(Step::Commit)?;
        Ok(transaction.commit()?)
    }

    /// Reads the last recorded state of every document.
    pub(super) fn known(&self) -> Outcome<Vec<KnownPath>> {
        Ok(known_paths(&self.connection, &self.log)?)
    }

    pub(super) fn close(self) -> rusqlite::Result<()> {
        self.connection.close().map_err(|(_, error)| error)
    }
}

/// One transaction and what it needs.
struct Batch<'a> {
    transaction: Transaction<'a>,
    binding: &'a LaunchBinding,
    policy: &'a SeriesPolicy,
    hook: &'a StepHook,
    log: &'a Log,
    histories: &'a mut Histories,
    blocked: &'a mut BTreeSet<DocumentPath>,
}

impl Batch<'_> {
    fn apply(&mut self, input: &HistoryInput) -> Outcome<HistoryResult> {
        if let Some(result) = applied(&self.transaction, self.binding, input)? {
            return Ok(result);
        }
        let result = if self.blocked.contains(&input.path) {
            HistoryResult::Refused
        } else {
            match self.record(input) {
                Ok(change) => HistoryResult::Committed(change),
                Err(RecordError::Rebuild(reason)) => {
                    self.log.for_path(&input.path).error(&format!(
                        "the history of {} is not continued: {reason}",
                        input.path
                    ));
                    self.blocked.insert(input.path.clone());
                    HistoryResult::Refused
                }
                Err(RecordError::Write(failure)) => return Err(failure),
            }
        };
        let kind = match &result {
            HistoryResult::Committed(Some(change)) => change.kind.name(),
            HistoryResult::Committed(None) => NO_CHANGE,
            HistoryResult::Refused | HistoryResult::Lagged => REFUSED,
        };
        (self.hook)(Step::Write)?;
        self.transaction
            .prepare_cached(
                "INSERT INTO applied_inputs (input_key, kind, applied_at) VALUES (?1, ?2, ?3)",
            )?
            .execute(params![
                input_key(self.binding, input.seq),
                kind,
                millis(&input.observed_at)?,
            ])?;
        Ok(result)
    }

    fn record(&mut self, input: &HistoryInput) -> Result<Option<Recorded>, RecordError> {
        let stored = load_path(&self.transaction, &input.path)?;
        let at = millis(&input.observed_at)?;
        if stored.as_ref().is_some_and(|stored| is_same(stored, input)) {
            (self.hook)(Step::Write)?;
            set_observed(&self.transaction, &input.path, at)?;
            return Ok(None);
        }
        let mut history = match (self.histories.take(&input.path), &stored) {
            (Some(history), _) => history,
            (None, Some(stored)) => {
                let changes = load_changes(&self.transaction, &input.path)?;
                rebuild(&input.path, &changes, stored)?
            }
            (None, None) => {
                self.insert_path(input, at)?;
                History::new()
            }
        };
        let (node_seq, change_seq) = (self.next_seq("nodes")?, self.next_seq("changes")?);
        let mut ids = NextIds::new(&self.binding.id_era, node_seq, change_seq)
            .map_err(|error| WriteFailure::new(Remedy::Discard, &error.to_string()))?;
        let context = ObservationContext {
            series: self.policy,
            provenance_id: None,
        };
        let outcome = history.observe(&input.observation(), &context, &mut ids);
        let tree = history.tree(&input.path);
        let node = tree.and_then(|tree| tree.nodes().last());
        let mut change = None;
        let mut current = stored.and_then(|stored| stored.node).map(|(seq, _)| seq);
        if let Some(node) = node.filter(|_| outcome.change_id.is_some()) {
            if outcome.created_node {
                self.insert_node(node, node_seq, current)?;
                current = Some(node_seq);
            } else {
                self.extend_node(node, current)?;
            }
            let last = node.changes().last();
            let kind = last.map_or(HistoryNodeKind::Modified, |last| last.kind);
            self.insert_change(input, kind, change_seq, current, &ids)?;
            change = Some(Recorded {
                kind,
                node_id: node.id().clone(),
                is_new_node: outcome.created_node,
                observed_at: input.observed_at.clone(),
            });
        }
        // Without a content, the last readable version stays with the run that read it.
        let is_readable = input.state == DocumentState::Present;
        let version = self.version(input.version.as_ref())?;
        (self.hook)(Step::Write)?;
        self.transaction
            .prepare_cached(
                "UPDATE paths SET last_observed_at = ?2,
                   last_changed_at = CASE WHEN ?3 THEN ?2 ELSE last_changed_at END,
                   current_state = ?4, current_node = ?5,
                   fingerprint = CASE WHEN ?9 THEN ?6 ELSE fingerprint END,
                   revision = CASE WHEN ?9 THEN ?7 ELSE revision END,
                   launch_seq = CASE WHEN ?9 THEN ?8 ELSE launch_seq END
                 WHERE path = ?1",
            )?
            .execute(params![
                input.path.as_str(),
                at,
                change.is_some(),
                outcome.head.state.name(),
                current,
                version.0,
                version.1,
                version.2,
                is_readable,
            ])?;
        self.histories.put(&input.path, history);
        Ok(change)
    }

    /// Number that the next row of a table gets. Nobody else writes, so it stays valid.
    fn next_seq(&self, table: &str) -> Outcome<i64> {
        let last: Option<i64> = self
            .transaction
            .prepare_cached("SELECT seq FROM sqlite_sequence WHERE name = ?1")?
            .query_row([table], |row| row.get(0))
            .optional()?;
        let next = last.unwrap_or_default().checked_add(1);
        next.ok_or_else(|| WriteFailure::new(Remedy::Discard, "the row numbers are used up"))
    }

    /// Columns `fingerprint`, `revision` and `launch_seq` of a version of this run.
    fn version(&self, version: Option<&DocumentVersion>) -> Outcome<VersionColumns> {
        let Some(version) = version else {
            return Ok((None, None, None));
        };
        let revision = integer(version.revision.0)?;
        let fingerprint = version.fingerprint.as_str().to_owned();
        Ok((
            Some(fingerprint),
            Some(revision),
            Some(self.binding.launch_seq),
        ))
    }

    fn insert_path(&self, input: &HistoryInput, at: i64) -> Outcome<()> {
        (self.hook)(Step::Write)?;
        self.transaction
            .prepare_cached(
                "INSERT INTO paths
                   (path, first_seen_at, last_observed_at, last_changed_at, current_state)
                 VALUES (?1, ?2, ?2, ?2, ?3)",
            )?
            .execute(params![input.path.as_str(), at, input.state.name()])?;
        Ok(())
    }

    fn insert_node(&self, node: &HistoryNode, seq: i64, parent: Option<i64>) -> Outcome<()> {
        let version = self.version(node.version())?;
        let started_at = millis(node.started_at())?;
        (self.hook)(Step::Write)?;
        self.transaction
            .prepare_cached(
                "INSERT INTO nodes
                   (seq, id, path, role, kind, state, fingerprint, revision, launch_seq,
                    started_at, ended_at, last_change_at, change_count, status)
                 VALUES (?1, ?2, ?3, 'Observation', ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?9, ?11,
                         'Active')",
            )?
            .execute(params![
                seq,
                node.id().as_ref(),
                node.path().as_str(),
                node.kind().map(Named::name),
                node.state().map(Named::name),
                version.0,
                version.1,
                version.2,
                started_at,
                node.ended_at().map(millis).transpose()?,
                node.change_count(),
            ])?;
        if let Some(parent) = parent {
            (self.hook)(Step::Write)?;
            self.transaction
                .prepare_cached("INSERT INTO node_parents (child, parent, ord) VALUES (?1, ?2, 0)")?
                .execute([seq, parent])?;
        }
        Ok(())
    }

    fn extend_node(&self, node: &HistoryNode, seq: Option<i64>) -> Outcome<()> {
        let version = self.version(node.version())?;
        (self.hook)(Step::Write)?;
        self.transaction
            .prepare_cached(
                "UPDATE nodes SET fingerprint = ?2, revision = ?3, launch_seq = ?4,
                   ended_at = ?5, last_change_at = ?5, change_count = ?6 WHERE seq = ?1",
            )?
            .execute(params![
                seq,
                version.0,
                version.1,
                version.2,
                node.ended_at().map(millis).transpose()?,
                node.change_count(),
            ])?;
        Ok(())
    }

    fn insert_change(
        &self,
        input: &HistoryInput,
        kind: HistoryNodeKind,
        seq: i64,
        node: Option<i64>,
        ids: &NextIds,
    ) -> Outcome<()> {
        let version = self.version(input.version.as_ref())?;
        (self.hook)(Step::Write)?;
        self.transaction
            .prepare_cached(
                "INSERT INTO changes
                   (seq, id, node, path, kind, observed_at, fingerprint, revision, launch_seq,
                    size, source)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
            )?
            .execute(params![
                seq,
                ids.change_id.as_ref(),
                node,
                input.path.as_str(),
                kind.name(),
                millis(&input.observed_at)?,
                version.0,
                version.1,
                version.2,
                input.size.map(|size| integer(size.0)).transpose()?,
                input.source.name(),
            ])?;
        Ok(())
    }
}

type VersionColumns = (Option<String>, Option<i64>, Option<i64>);

/// Why one observation was not recorded.
enum RecordError {
    /// The rows of the document cannot be continued. Other documents are not affected.
    Rebuild(&'static str),
    Write(WriteFailure),
}

impl From<RebuildError> for RecordError {
    fn from(error: RebuildError) -> Self {
        match error {
            RebuildError::Invalid(reason) => Self::Rebuild(reason),
            RebuildError::Sqlite(error) => Self::Write(error.into()),
        }
    }
}

impl From<WriteFailure> for RecordError {
    fn from(failure: WriteFailure) -> Self {
        Self::Write(failure)
    }
}

impl From<rusqlite::Error> for RecordError {
    fn from(error: rusqlite::Error) -> Self {
        Self::Write(error.into())
    }
}

/// Returns whether an observation says nothing new. A gap has no content to compare.
pub(super) fn is_same(stored: &StoredPath, input: &HistoryInput) -> bool {
    let fingerprint = |version: &Option<DocumentVersion>| {
        let version = version.as_ref();
        version.map(|version| version.fingerprint.clone())
    };
    stored.state == input.state
        && (input.state != DocumentState::Present
            || fingerprint(&stored.version) == fingerprint(&input.version))
}

/// Looks up what an input led to. `None` when it was not recorded.
fn applied(
    connection: &Connection,
    binding: &LaunchBinding,
    input: &HistoryInput,
) -> Outcome<Option<HistoryResult>> {
    let kind: Option<String> = connection
        .prepare_cached("SELECT kind FROM applied_inputs WHERE input_key = ?1")?
        .query_row([input_key(binding, input.seq)], |row| row.get(0))
        .optional()?;
    let Some(kind) = kind else {
        return Ok(None);
    };
    match kind.as_str() {
        NO_CHANGE => return Ok(Some(HistoryResult::Committed(None))),
        REFUSED => return Ok(Some(HistoryResult::Refused)),
        _ => {}
    }
    let damaged = || WriteFailure::new(Remedy::Replace, "a recorded change is missing");
    let found: Option<(String, bool)> = connection
        .prepare_cached(
            "SELECT n.id, c.seq = (SELECT MIN(seq) FROM changes WHERE node = n.seq)
             FROM changes c JOIN nodes n ON n.seq = c.node
             WHERE c.path = ?1 AND c.observed_at = ?2 AND c.kind = ?3
             ORDER BY c.seq DESC LIMIT 1",
        )?
        .query_row(
            params![input.path.as_str(), millis(&input.observed_at)?, kind],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()?;
    let (node_id, is_new_node) = found.ok_or_else(damaged)?;
    Ok(Some(HistoryResult::Committed(Some(Recorded {
        kind: HistoryNodeKind::parse(&kind).ok_or_else(damaged)?,
        node_id: node_id.try_into().map_err(|_| damaged())?,
        is_new_node,
        observed_at: input.observed_at.clone(),
    }))))
}

/// Key of an input. The same for every attempt in one process run and one database.
fn input_key(binding: &LaunchBinding, seq: InputSeq) -> String {
    format!("{}-{}", binding.launch_seq, seq.0)
}

fn set_observed(connection: &Connection, path: &DocumentPath, at: i64) -> rusqlite::Result<()> {
    connection
        .prepare_cached("UPDATE paths SET last_observed_at = ?2 WHERE path = ?1")?
        .execute(params![path.as_str(), at])?;
    Ok(())
}

fn millis(at: &Timestamp) -> Outcome<i64> {
    at.unix_millis()
        .map_err(|error| WriteFailure::new(Remedy::Discard, &error.to_string()))
}

fn integer(value: u64) -> Outcome<i64> {
    i64::try_from(value)
        .map_err(|_| WriteFailure::new(Remedy::Discard, "a number is too large for the database"))
}

impl HistoryInput {
    fn observation(&self) -> DocumentObservation {
        DocumentObservation {
            path: self.path.clone(),
            state: self.state,
            version: self.version.clone(),
            size: self.size,
            modified_at: None,
            metadata: None,
            observed_at: self.observed_at.clone(),
            source: self.source,
        }
    }
}

#[cfg(test)]
#[path = "writer_tests.rs"]
mod tests;
