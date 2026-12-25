//! The thread that owns the connection that writes.

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::Arc;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::{Duration, Instant};

use mdctrl_protocol::JobId;
use mdctrl_protocol::domain::index::{IndexState, IndexStatus};
use rusqlite::Connection;

use super::gate::Gate;
use super::open::{IndexPlace, IndexStep, OpenedIndex, Unusable, is_intact};
use super::rebuild::{BuildError, STEPS};
use super::service::IndexReport;
use super::task::StatusBoard;
use crate::dispatch::{CancelToken, WorkerInbox, WorkerMessage};
use crate::model::ModelAnswer;
use crate::util::sqlite::describe;
use crate::workspace::{WorkspaceHandle, WorkspaceSnapshot};

/// How long the end of the thread waits for queries that still read.
const CLOSE_LIMIT: Duration = Duration::from_secs(10);

pub(super) enum IndexMessage {
    /// Build a database from these documents. There is none that can be read.
    Build {
        job_id: JobId,
        snapshot: WorkspaceSnapshot,
        /// Access to the files that links lead to.
        workspace: Arc<WorkspaceHandle>,
    },
    /// The database is damaged. Close and remove it.
    Discard,
    /// Answer to the model request with this number.
    Model {
        request: u64,
        answer: ModelAnswer,
    },
    Stop,
}

/// Side of the dispatcher. Dropping it ends the thread at the next safe point.
pub(super) struct IndexQueue {
    sender: Sender<IndexMessage>,
    cancel: CancelToken,
}

impl IndexQueue {
    pub(super) fn send(&self, message: IndexMessage) {
        // Fails only after a panic of the thread, which was reported.
        let _ = self.sender.send(message);
    }
}

impl Drop for IndexQueue {
    fn drop(&mut self) {
        self.cancel.cancel();
        self.send(IndexMessage::Stop);
    }
}

pub(super) struct Worker {
    pub(super) place: IndexPlace,
    pub(super) board: Arc<StatusBoard>,
    gate: Arc<Gate>,
    pub(super) sender: Sender<IndexMessage>,
    pub(super) receiver: Receiver<IndexMessage>,
    pub(super) cancel: CancelToken,
    /// Stays open as long as there are readers, because it has recovered the database for them.
    connection: Option<Connection>,
    pub(super) last_request: u64,
    /// Newest version that was published since the start.
    pub(super) last_version: u64,
}

impl Worker {
    /// Lets the readers of an existing database in.
    pub(super) fn new(
        place: IndexPlace,
        opened: Option<OpenedIndex>,
        gate: Arc<Gate>,
        board: Arc<StatusBoard>,
    ) -> (Self, IndexQueue) {
        let (sender, receiver) = channel();
        let queue = IndexQueue {
            sender: sender.clone(),
            cancel: CancelToken::default(),
        };
        let mut worker = Self {
            place,
            board,
            gate,
            sender,
            receiver,
            cancel: queue.cancel.clone(),
            connection: None,
            last_request: 0,
            last_version: 0,
        };
        if let Some(opened) = opened {
            worker.open(opened);
        }
        (worker, queue)
    }

    fn open(&mut self, opened: OpenedIndex) {
        self.last_version = opened.published.version.0;
        self.connection = Some(opened.writer);
        self.gate.open(opened.readers, opened.paths);
    }

    pub(super) fn run(mut self, inbox: &WorkerInbox) {
        let ended = catch_unwind(AssertUnwindSafe(|| self.work(inbox)));
        // After that, no reader reports damage to a thread that has ended.
        self.close();
        if ended.is_err() {
            self.place
                .log
                .error("the index thread panicked, the index is not updated until the next start");
            let report = IndexReport::Panicked;
            inbox.send(WorkerMessage::Command(Box::new(report)));
        }
    }

    fn close(&mut self) {
        self.gate.close(CLOSE_LIMIT);
        if let Some(Err((_, error))) = self.connection.take().map(Connection::close) {
            let reason = describe(&error);
            self.place
                .log
                .error(&format!("cannot close index.db: {reason}"));
        }
    }

    /// Reads the whole database once. The start of the server did not wait for that.
    fn examine(&mut self) -> rusqlite::Result<()> {
        let Some(connection) = &mut self.connection else {
            return Ok(());
        };
        (self.place.hook)(IndexStep::Examine)?;
        let cancel = self.cancel.clone();
        connection.progress_handler(STEPS, Some(move || cancel.is_cancelled()))?;
        let is_intact = is_intact(connection);
        connection.progress_handler(0, None::<fn() -> bool>)?;
        if !is_intact? {
            self.gate.report_damage();
        }
        Ok(())
    }

    fn work(&mut self, inbox: &WorkerInbox) {
        if let Err(error) = self.examine()
            && !self.cancel.is_cancelled()
        {
            let reason = describe(&error);
            self.place
                .log
                .warn(&format!("cannot check index.db: {reason}"));
        }
        while let Ok(message) = self.receiver.recv() {
            let (job_id, snapshot, workspace) = match message {
                IndexMessage::Build {
                    job_id,
                    snapshot,
                    workspace,
                } => (job_id, snapshot, workspace),
                // Belongs to a build that has failed.
                IndexMessage::Model { .. } => continue,
                IndexMessage::Discard => {
                    self.close();
                    if let Err(Unusable(reason)) = self.place.discard() {
                        // The next database replaces it.
                        self.place
                            .log
                            .warn(&format!("cannot remove the damaged index.db: {reason}"));
                    }
                    continue;
                }
                IndexMessage::Stop => return,
            };
            let log = self.place.log.for_job(&job_id);
            let started = Instant::now();
            let report = match self.build(inbox, &snapshot, workspace) {
                Ok((opened, state)) => {
                    let status = self.publish(opened, state);
                    let what = format!("the index of {} documents is built", status.documents);
                    log.info_after(&what, started.elapsed());
                    IndexReport::Built(Box::new(status))
                }
                Err(BuildError::Cancelled) => return,
                Err(BuildError::Failed(reason)) => {
                    log.error(&format!("the index was not built: {reason}"));
                    IndexReport::Failed { job_id, reason }
                }
            };
            inbox.send(WorkerMessage::Command(Box::new(report)));
        }
    }

    /// Shows a new database to everybody, first the content and then the state.
    fn publish(&mut self, opened: OpenedIndex, state: IndexState) -> IndexStatus {
        let published = opened.published.clone();
        self.open(opened);
        self.board.complete(state, published);
        self.board.status()
    }
}
