//! The thread that owns the connection that writes.

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::Arc;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::Duration;

use mdctrl_protocol::JobId;
use mdctrl_protocol::domain::index::{IndexState, IndexStatus};
use rusqlite::Connection;

use super::gate::Gate;
use super::open::{IndexPlace, OpenedIndex};
use super::rebuild::BuildError;
use super::service::IndexReport;
use super::task::StatusBoard;
use crate::dispatch::{CancelToken, WorkerInbox, WorkerMessage};
use crate::model::ModelAnswer;
use crate::util::sqlite::describe;
use crate::workspace::WorkspaceSnapshot;

/// How long the end of the thread waits for queries that still read.
const CLOSE_LIMIT: Duration = Duration::from_secs(10);

pub(super) enum IndexMessage {
    /// Build a database from these documents. There is none that can be read.
    Build {
        job_id: JobId,
        snapshot: WorkspaceSnapshot,
    },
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
        };
        if let Some(opened) = opened {
            worker.open(opened);
        }
        (worker, queue)
    }

    fn open(&mut self, opened: OpenedIndex) {
        self.connection = Some(opened.writer);
        self.gate.open(opened.readers, opened.paths);
    }

    pub(super) fn run(mut self, inbox: &WorkerInbox) {
        let ended = catch_unwind(AssertUnwindSafe(|| self.work(inbox)));
        if ended.is_err() {
            self.place
                .log
                .error("the index thread panicked, the index is not updated until the next start");
            let report = IndexReport::Panicked;
            inbox.send(WorkerMessage::Command(Box::new(report)));
        }
        self.gate.close(CLOSE_LIMIT);
        if let Some(Err((_, error))) = self.connection.take().map(Connection::close) {
            let reason = describe(&error);
            self.place
                .log
                .error(&format!("cannot close index.db: {reason}"));
        }
    }

    fn work(&mut self, inbox: &WorkerInbox) {
        while let Ok(message) = self.receiver.recv() {
            let (job_id, snapshot) = match message {
                IndexMessage::Build { job_id, snapshot } => (job_id, snapshot),
                // Belongs to a build that has failed.
                IndexMessage::Model { .. } => continue,
                IndexMessage::Stop => return,
            };
            let report = match self.build(inbox, &snapshot) {
                Ok((opened, state)) => IndexReport::Built(Box::new(self.publish(opened, state))),
                Err(BuildError::Cancelled) => return,
                Err(BuildError::Failed(reason)) => IndexReport::Failed { job_id, reason },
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
