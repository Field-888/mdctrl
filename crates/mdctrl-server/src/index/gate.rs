//! Connections of the readers.
//!
//! A reader borrows a connection for one read transaction. It sees the table of paths that belongs
//! to the version in the database, although both are published one after the other.

use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use mdctrl_core::ErrorReport;
use mdctrl_protocol::domain::index::{IndexState, errors};
use rusqlite::{Connection, TransactionBehavior};

use super::schema::{decode_weights, meta, read_meta};
use super::{IndexSnapshot, PathTable};
use crate::dispatch::{QueryContext, ServerError, internal};
use crate::util::sqlite::{describe, is_damage};

/// How long a reader sleeps before it looks at its deadline again.
const PAUSE: Duration = Duration::from_millis(20);
/// Steps of the database engine between two looks at the deadline, much less than a millisecond.
const STEPS: i32 = 1_000;

#[derive(Default)]
struct Inner {
    /// Connections that nobody uses.
    idle: Vec<Connection>,
    readers: usize,
    /// Missing as long as there is no database to read.
    paths: Option<Arc<PathTable>>,
    /// Number of databases so far.
    generation: u64,
    /// Readers have to wait, because the writer needs the file for itself.
    is_held: bool,
}

pub(super) struct Gate {
    inner: Mutex<Inner>,
    changed: Condvar,
    /// Runs once for a database that turns out to be damaged.
    on_damage: Box<dyn Fn() + Send + Sync>,
}

/// Borrowed connection. Goes back when it is dropped, also after a panic.
struct Reader<'a> {
    gate: &'a Gate,
    connection: Option<Connection>,
    paths: Arc<PathTable>,
    generation: u64,
}

/// Time in which nobody reads.
pub(super) struct Held<'a>(&'a Gate);

impl Drop for Held<'_> {
    fn drop(&mut self) {
        self.0.inner().is_held = false;
        self.0.changed.notify_all();
    }
}

impl Drop for Reader<'_> {
    fn drop(&mut self) {
        let mut inner = self.gate.inner();
        inner.readers -= 1;
        // After the gate was closed, the connection ends here.
        // So does one of a database that was replaced.
        if inner.paths.is_some() && inner.generation == self.generation {
            inner.idle.extend(self.connection.take());
        }
        drop(inner);
        self.gate.changed.notify_all();
    }
}

impl Gate {
    /// `on_damage` must not wait.
    pub(super) fn new(on_damage: impl Fn() + Send + Sync + 'static) -> Self {
        Self {
            inner: Mutex::default(),
            changed: Condvar::new(),
            on_damage: Box::new(on_damage),
        }
    }

    /// Reports that the database in use is damaged. Nobody can read it any more.
    pub(super) fn report_damage(&self) {
        let generation = self.inner().generation;
        self.damaged(generation);
    }

    fn damaged(&self, generation: u64) {
        let mut inner = self.inner();
        // A late reader can still have the one before.
        let is_news = inner.generation == generation && inner.paths.is_some();
        if is_news {
            inner.paths = None;
            inner.idle.clear();
        }
        drop(inner);
        if is_news {
            (self.on_damage)();
        }
    }

    fn inner(&self) -> MutexGuard<'_, Inner> {
        // Every change is complete before anything can panic.
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Lets readers in. There must be at least one connection.
    pub(super) fn open(&self, connections: Vec<Connection>, paths: Arc<PathTable>) {
        let mut inner = self.inner();
        inner.idle = connections;
        inner.paths = Some(paths);
        inner.generation += 1;
        drop(inner);
        self.changed.notify_all();
    }

    /// Replaces the table of paths after a transaction was committed. A database that turned out to
    /// be damaged stays closed.
    pub(super) fn publish(&self, paths: Arc<PathTable>) {
        let mut inner = self.inner();
        if inner.paths.is_some() {
            inner.paths = Some(paths);
        }
        drop(inner);
        self.changed.notify_all();
    }

    /// Keeps readers out until the result is dropped, and waits for those that are reading, at most
    /// for `limit`. Without a write-ahead log, readers and the writer exclude each other.
    pub(super) fn hold(&self, limit: Duration) -> Held<'_> {
        let mut inner = self.inner();
        inner.is_held = true;
        let waited = self
            .changed
            .wait_timeout_while(inner, limit, |inner| inner.readers > 0);
        drop(waited);
        Held(self)
    }

    /// Same for work with the files: closes the connections of the readers as well. `None` when
    /// somebody still reads after `limit`, and then readers are let in again.
    pub(super) fn vacate(&self, limit: Duration) -> Option<Held<'_>> {
        let held = self.hold(limit);
        let mut inner = self.inner();
        if inner.readers > 0 {
            return None;
        }
        inner.idle.clear();
        drop(inner);
        Some(held)
    }

    /// Returns whether there is a database that nobody has reported as damaged.
    pub(super) fn is_open(&self) -> bool {
        self.inner().paths.is_some()
    }

    /// Lets nobody in any more and waits for the readers, at most for `limit`.
    pub(super) fn close(&self, limit: Duration) {
        let mut inner = self.inner();
        inner.paths = None;
        inner.idle.clear();
        let waited = self
            .changed
            .wait_timeout_while(inner, limit, |inner| inner.readers > 0);
        drop(waited);
    }

    /// Runs `read` on a snapshot, or returns `None` when there is no database.
    pub(super) fn read<T>(
        &self,
        context: &QueryContext,
        read: impl FnOnce(&IndexSnapshot<'_>) -> Result<T, ErrorReport>,
    ) -> Result<Option<T>, ErrorReport> {
        let mut read = Some(read);
        loop {
            context.check()?;
            let Some(mut reader) = self.borrow(context)? else {
                return Ok(None);
            };
            if let Some(value) = self.attempt(context, &mut reader, &mut read)? {
                return Ok(Some(value));
            }
            // Another version was committed and is about to be published.
            drop(reader);
            let waited = self.changed.wait_timeout(self.inner(), PAUSE);
            drop(waited);
        }
    }

    /// Same without waiting for anybody. `None` also when no connection is free, or when another
    /// version is about to be published.
    pub(super) fn try_read<T>(
        &self,
        context: &QueryContext,
        read: impl FnOnce(&IndexSnapshot<'_>) -> Result<T, ErrorReport>,
    ) -> Option<Result<T, ErrorReport>> {
        let mut reader = self.take(&mut self.inner())?;
        self.attempt(context, &mut reader, &mut Some(read))
            .transpose()
    }

    /// Runs `read` and takes it, unless the database has another version than the table of paths.
    fn attempt<T, F: FnOnce(&IndexSnapshot<'_>) -> Result<T, ErrorReport>>(
        &self,
        context: &QueryContext,
        reader: &mut Reader<'_>,
        read: &mut Option<F>,
    ) -> Result<Option<T>, ErrorReport> {
        let paths = Arc::clone(&reader.paths);
        let Some(connection) = &mut reader.connection else {
            return Ok(None);
        };
        let (clock, cancel) = (Arc::clone(&context.clock), context.cancel.clone());
        let deadline = context.deadline;
        let is_late = move || cancel.is_cancelled() || clock.instant() >= deadline;
        connection
            .progress_handler(STEPS, Some(is_late))
            .map_err(failed)?;
        let result = snapshot(connection, paths).and_then(|snapshot| {
            let Some(snapshot) = snapshot else {
                return Ok(None);
            };
            read.take().map(|read| read(&snapshot)).transpose()
        });
        connection
            .progress_handler(0, None::<fn() -> bool>)
            .map_err(failed)?;
        result.or_else(|report| {
            // An interrupted statement fails like any other.
            context.check()?;
            if report.primary().code() == errors::UNAVAILABLE {
                self.damaged(reader.generation);
            }
            Err(report)
        })
    }

    /// Waits for a connection.
    fn borrow(&self, context: &QueryContext) -> Result<Option<Reader<'_>>, ErrorReport> {
        let mut inner = self.inner();
        loop {
            let reader = self.take(&mut inner);
            if reader.is_some() || inner.paths.is_none() {
                return Ok(reader);
            }
            let waited = self.changed.wait_timeout(inner, PAUSE);
            inner = waited.unwrap_or_else(PoisonError::into_inner).0;
            context.check()?;
        }
    }

    /// Takes a free connection and the table that was published last.
    fn take(&self, inner: &mut Inner) -> Option<Reader<'_>> {
        if inner.is_held {
            return None;
        }
        let paths = inner.paths.clone()?;
        let connection = inner.idle.pop()?;
        inner.readers += 1;
        Some(Reader {
            gate: self,
            connection: Some(connection),
            paths,
            generation: inner.generation,
        })
    }
}

/// Starts a read transaction. `None` when the database has another version than the table.
fn snapshot(
    connection: &mut Connection,
    paths: Arc<PathTable>,
) -> Result<Option<IndexSnapshot<'_>>, ErrorReport> {
    let transaction = connection
        .transaction_with_behavior(TransactionBehavior::Deferred)
        .map_err(failed)?;
    // The first statement decides which version the transaction sees.
    let version = read_meta(&transaction, meta::INDEX_VERSION).map_err(failed)?;
    if version != Some(paths.version.0.to_string()) {
        return Ok(None);
    }
    let weights = read_meta(&transaction, meta::WEIGHTS).map_err(failed)?;
    let weights = weights.and_then(|text| decode_weights(&text));
    let weights = weights.ok_or_else(|| internal("the index has no weights"))?;
    Ok(Some(IndexSnapshot {
        transaction,
        version: paths.version,
        weights,
        paths,
    }))
}

/// Error of a statement, without paths and values. A damaged database cannot be used any more.
pub(super) fn failed(error: rusqlite::Error) -> ErrorReport {
    if is_damage(&error) {
        return ErrorReport::new(ServerError::IndexUnavailable {
            state: IndexState::Missing,
        });
    }
    internal(format!("cannot read the index: {}", describe(&error)))
}
