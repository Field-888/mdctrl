//! The thread that owns the connection that writes.
//!
//! It does one thing after the other. Messages only change what is left to do, so they can be
//! followed at every safe point of the work on hand.

use std::collections::{BTreeMap, BTreeSet};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::Arc;
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::time::{Duration, Instant};

use mdctrl_core::workspace::{IndexWeights, Tokenizer};
use mdctrl_protocol::domain::index::IndexTaskKind;
use mdctrl_protocol::runtime::JobProgress;
use mdctrl_protocol::{DocumentFingerprint, DocumentPath};
use rusqlite::Connection;

use super::backlog::{Backlog, Cut};
use super::gate::Gate;
use super::job::{Halt, Task, index_failed};
use super::open::{IndexPlace, IndexStep, OpenedIndex, Unusable, is_intact};
use super::rebuild::{BuildError, STEPS};
use super::schema::tokenizer_name;
use super::service::{IndexReport, Retry};
use super::target::IndexTarget;
use super::task::{Phase, Published, StatusBoard};
use super::update::{Run, UpdateError};
use crate::dispatch::{CancelToken, JobOutcome, WorkerInbox, WorkerMessage};
use crate::model::{ModelAnswer, ModelRequest};
use crate::util::IdSource;
use crate::util::sqlite::describe;
use crate::workspace::WorkspaceHandle;

/// How long the end of the thread waits for queries that still read.
const CLOSE_LIMIT: Duration = Duration::from_secs(10);
/// Pause between two looks at the wish of a client to cancel, which sends no message.
const LOOK_PAUSE: Duration = Duration::from_millis(20);

pub(super) enum IndexMessage {
    /// A document is another one. The number tells the order.
    Changed {
        number: u64,
        path: DocumentPath,
        target: IndexTarget,
    },
    /// Files that are no documents may have appeared or disappeared, at or below these paths.
    Files(BTreeSet<DocumentPath>),
    /// A scan has ended. The index has to match this list.
    Reconcile(Cut),
    /// A scan has ended without a list.
    ScanFailed,
    /// Nothing else is expected to change now, so the changes can be written. With `is_retry`, a
    /// pause after a failure is over.
    Start {
        is_retry: bool,
    },
    /// Work that is registered on the status board.
    Task(Box<Task>),
    Weights(IndexWeights),
    /// The number tells the order among the changes.
    Tokenizer {
        number: u64,
        tokenizer: Tokenizer,
    },
    /// The pause after a rebuild that failed or could not start is over.
    RetryRebuild,
    /// The database is damaged. Close and remove it.
    Discard,
    /// Answer to the model request with this number.
    Model {
        request: u64,
        answer: ModelAnswer,
    },
    Stop,
    /// Is answered when everything that the thread has to tell about its work so far was sent.
    #[cfg(test)]
    Fence(std::sync::mpsc::Sender<()>),
}

/// Side of the dispatcher. Dropping it ends the thread at the next safe point.
pub(super) struct IndexQueue {
    sender: Sender<IndexMessage>,
    cancel: CancelToken,
}

impl IndexQueue {
    /// Returns the message when the thread has ended, which was reported.
    pub(super) fn send(&self, message: IndexMessage) -> Result<(), IndexMessage> {
        self.sender.send(message).map_err(|error| error.0)
    }

    /// Returns a function that waits until the reports of the thread have arrived. The status
    /// alone does not tell that, because it changes a moment before.
    #[cfg(test)]
    pub(super) fn fence(&self) -> Box<dyn Fn()> {
        let sender = self.sender.clone();
        Box::new(move || {
            let (done, passed) = channel();
            // A thread that has ended sends nothing more.
            if sender.send(IndexMessage::Fence(done)).is_ok() {
                let result = passed.recv_timeout(Duration::from_secs(20));
                assert_ne!(result, Err(RecvTimeoutError::Timeout), "the index is stuck");
            }
        })
    }
}

impl Drop for IndexQueue {
    fn drop(&mut self) {
        self.cancel.cancel();
        // Wakes the thread.
        let _ = self.send(IndexMessage::Stop);
    }
}

pub(super) struct Worker {
    pub(super) place: IndexPlace,
    pub(super) board: Arc<StatusBoard>,
    pub(super) gate: Arc<Gate>,
    ids: Arc<IdSource>,
    sender: Sender<IndexMessage>,
    receiver: Receiver<IndexMessage>,
    pub(super) cancel: CancelToken,
    /// Stays open as long as there are readers, because it has recovered the database for them.
    pub(super) connection: Option<Connection>,
    /// Newest version that was published since the start.
    pub(super) last_version: u64,
    /// Of the database.
    tokenizer: Option<String>,

    last_request: u64,
    /// Requests of the work on hand, with their answers. Others belong to nobody.
    pub(super) requests: BTreeMap<u64, Option<ModelAnswer>>,

    pub(super) backlog: Backlog,
    /// Newest list, until it was compared with the database.
    pub(super) cut: Option<Cut>,
    /// Access to the files. Missing until the first list was compared with this database, and until
    /// then nothing is written on its own.
    pub(super) workspace: Option<Arc<WorkspaceHandle>>,
    /// Paths from hints that were not looked at yet.
    pub(super) hinted: BTreeSet<DocumentPath>,
    /// All files that links lead to have to be looked at.
    pub(super) must_check_files: bool,
    pub(super) next_check: Option<Instant>,
    /// The database may have other weights.
    pub(super) must_set_weights: bool,

    /// Registered task that has not started.
    pub(super) task: Option<Box<Task>>,
    has_scan_failed: bool,
    /// A list has left [`Self::cut`] for the build that is running.
    is_building: bool,
    /// The dispatcher knows that another tokenizer is needed.
    has_asked: bool,
    /// The changes so far can be written.
    pub(super) is_due: bool,
    /// Something has failed, so nothing is written until the pause is over.
    pub(super) is_paused: bool,
    pub(super) must_discard: bool,
}

impl Worker {
    /// Lets the readers of an existing database in.
    pub(super) fn new(
        place: IndexPlace,
        opened: Option<OpenedIndex>,
        gate: Arc<Gate>,
        board: Arc<StatusBoard>,
        ids: Arc<IdSource>,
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
            ids,
            sender,
            receiver,
            cancel: queue.cancel.clone(),
            connection: None,
            last_version: 0,
            tokenizer: None,
            last_request: 0,
            requests: BTreeMap::new(),
            backlog: Backlog::default(),
            cut: None,
            workspace: None,
            hinted: BTreeSet::new(),
            must_check_files: false,
            next_check: None,
            must_set_weights: true,
            task: None,
            has_scan_failed: false,
            is_building: false,
            has_asked: false,
            is_due: false,
            is_paused: false,
            must_discard: false,
        };
        if let Some(opened) = opened {
            worker.open(opened);
        }
        (worker, queue)
    }

    pub(super) fn open(&mut self, opened: OpenedIndex) -> Published {
        self.last_version = opened.published.version.0;
        self.tokenizer = opened.tokenizer;
        self.connection = Some(opened.writer);
        self.gate.open(opened.readers, opened.paths);
        opened.published
    }

    pub(super) fn run(mut self, inbox: &WorkerInbox) {
        let ended = catch_unwind(AssertUnwindSafe(|| self.work(inbox)));
        // After that, no reader reports damage to a thread that has ended.
        self.close();
        if ended.is_err() {
            self.place
                .log
                .error("the index thread panicked, the index is not updated until the next start");
            self.report(inbox, IndexReport::Panicked);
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

    pub(super) fn report(&self, inbox: &WorkerInbox, report: IndexReport) {
        inbox.send(WorkerMessage::Command(Box::new(report)));
    }

    // Messages.

    /// Follows a message. That never takes long and never touches the database.
    fn follow(&mut self, message: IndexMessage) {
        match message {
            IndexMessage::Changed {
                number,
                path,
                target,
            } => self.backlog.change(number, path, target),
            IndexMessage::Files(paths) => self.hinted.extend(paths),
            IndexMessage::Reconcile(cut) => self.keep(cut),
            IndexMessage::ScanFailed => self.has_scan_failed = self.task.is_some(),
            IndexMessage::Start { is_retry } => {
                self.is_due = true;
                if is_retry {
                    self.is_paused = false;
                    self.backlog.unblock();
                }
            }
            IndexMessage::Task(task) => {
                self.has_scan_failed = false;
                // Replaces a task only when its database is lost, and then its job fails.
                self.task = Some(task);
            }
            IndexMessage::Weights(weights) => {
                self.place.weights = weights;
                self.must_set_weights = true;
            }
            IndexMessage::Tokenizer { number, tokenizer } => {
                self.backlog.see(number);
                self.place.tokenizer = tokenizer;
                self.has_asked = false;
            }
            IndexMessage::RetryRebuild => self.has_asked = false,
            IndexMessage::Discard => self.must_discard = true,
            IndexMessage::Model { request, answer } => {
                if let Some(found) = self.requests.get_mut(&request) {
                    *found = Some(answer);
                }
            }
            IndexMessage::Stop => self.cancel.cancel(),
            #[cfg(test)]
            IndexMessage::Fence(done) => {
                let _ = done.send(());
            }
        }
    }

    /// Keeps a list until it is compared with the database, unless there is a newer one.
    fn keep(&mut self, cut: Cut) {
        self.cut = Some(cut.newer(self.cut.take()));
    }

    /// Follows every message that has arrived.
    pub(super) fn receive_all(&mut self) {
        while let Ok(message) = self.receiver.try_recv() {
            self.follow(message);
        }
    }

    /// Waits for the next message, or until the work has to stop.
    pub(super) fn receive(&mut self, halt: &Halt) {
        while !halt.is_cancelled() {
            let received = if halt.has_client() {
                self.receiver.recv_timeout(LOOK_PAUSE)
            } else {
                let received = self.receiver.recv();
                received.map_err(|_| RecvTimeoutError::Disconnected)
            };
            match received {
                Ok(message) => return self.follow(message),
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => self.cancel.cancel(),
            }
        }
    }

    /// Waits for the next message, but only for a moment and not beyond `end`.
    pub(super) fn receive_until(&mut self, end: Instant) {
        let limit = end.saturating_duration_since(Instant::now());
        if let Ok(message) = self.receiver.recv_timeout(limit.min(LOOK_PAUSE)) {
            self.follow(message);
        }
    }

    /// Asks for the model of a content. The answer arrives as a message.
    pub(super) fn request_model(
        &mut self,
        inbox: &WorkerInbox,
        path: &DocumentPath,
        fingerprint: &DocumentFingerprint,
    ) -> u64 {
        self.last_request += 1;
        let (request, sender) = (self.last_request, self.sender.clone());
        self.requests.insert(request, None);
        let message = ModelRequest::new(path.clone(), fingerprint.clone(), move |answer| {
            // Fails only when the thread has ended.
            let _ = sender.send(IndexMessage::Model { request, answer });
        });
        // A request that is not accepted is dropped, and that is an answer as well.
        inbox.send(WorkerMessage::Command(Box::new(message)));
        request
    }

    pub(super) fn has_answer(&self, request: u64) -> bool {
        self.requests.get(&request).is_some_and(Option::is_some)
    }

    pub(super) fn take_answer(&mut self, request: u64) -> Option<ModelAnswer> {
        let answer = self.requests.get_mut(&request)?.take()?;
        self.requests.remove(&request);
        Some(answer)
    }

    // Work.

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
            // The order to replace it is on its way.
            self.is_paused = true;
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
        loop {
            self.receive_all();
            if self.cancel.is_cancelled() {
                return;
            }
            if self.must_discard {
                self.discard();
            }
            let has_worked = if self.task.is_some() {
                self.start_task(inbox)
            } else {
                // A task can arrive meanwhile, and no other message would follow.
                self.go_on(inbox) || self.task.is_some()
            };
            if !has_worked {
                let job = self.task.as_ref().and_then(|task| task.job.as_ref());
                let halt = Halt::new(&self.cancel, job);
                self.receive(&halt);
            }
        }
    }

    fn discard(&mut self) {
        self.must_discard = false;
        self.close();
        self.workspace = None;
        self.is_paused = false;
        if let Err(Unusable(reason)) = self.place.discard() {
            // The next database replaces it.
            self.place
                .log
                .warn(&format!("cannot remove the damaged index.db: {reason}"));
        }
    }

    /// Starts the registered task if the documents are known. Returns whether something was done.
    fn start_task(&mut self, inbox: &WorkerInbox) -> bool {
        let Some(mut task) = self.task.take() else {
            return false;
        };
        let halt = Halt::new(&self.cancel, task.job.as_ref());
        if let Some(cut) = task.cut.take() {
            self.keep(cut);
        }
        let cut = self.cut.take();
        let is_update = task.kind == IndexTaskKind::Updating;
        match cut {
            _ if halt.is_cancelled() => {
                self.cut = cut;
                self.fail_update(inbox, Some(*task), UpdateError::Cancelled, &halt);
            }
            // The configuration has changed back before this has started.
            Some(cut) if task.is_for_tokenizer() && !self.needs_rebuild() => {
                self.cut = Some(cut);
                self.board.end(&task.job_id);
            }
            Some(cut) if !is_update => self.run_build(inbox, *task, cut, &halt),
            Some(cut) => {
                self.cut = Some(cut);
                self.is_paused = false;
                self.backlog.unblock();
                if self.connection.is_some() {
                    self.update(inbox, *task, &halt);
                } else {
                    // Lost meanwhile, and another one is about to be built.
                    self.fail_update(inbox, Some(*task), UpdateError::Damaged, &halt);
                }
            }
            None if self.has_scan_failed => {
                // Without the documents, an empty index would claim that there are none.
                let reason = "the documents could not be listed".to_owned();
                if is_update {
                    self.fail_update(inbox, Some(*task), UpdateError::Failed(reason), &halt);
                } else {
                    self.fail_build(inbox, *task, &reason);
                }
            }
            None => {
                self.task = Some(task);
                return false;
            }
        }
        true
    }

    /// Follows the changes without a request. Returns whether something was written.
    fn go_on(&mut self, inbox: &WorkerInbox) -> bool {
        if self.connection.is_none() {
            return false;
        }
        if self.needs_rebuild() && !self.has_asked {
            self.has_asked = true;
            self.report(inbox, IndexReport::OtherTokenizer);
        }
        if self.is_paused {
            return false;
        }
        let halt = Halt::new(&self.cancel, None);
        if let Err(error) = self.prepare(inbox, &halt) {
            self.fail_update(inbox, None, error, &halt);
            return true;
        }
        self.report_rest(inbox);
        if self.workspace.is_none() || !self.is_due {
            return false;
        }
        if !self.backlog.has_work() {
            self.is_due = false;
            return false;
        }
        let kind = IndexTaskKind::Updating;
        let job_id = self.ids.next_job_id();
        // Otherwise a client was faster, and its task is on the way.
        let is_registered = self.board.begin(kind, &job_id).is_ok();
        if is_registered {
            let task = Task {
                job_id,
                kind,
                job: None,
                paths: None,
                cut: None,
            };
            self.update(inbox, task, &halt);
        }
        is_registered
    }

    /// Number of the last change, if the index matches everything up to it.
    pub(super) fn settled(&self) -> Option<u64> {
        let is_settled = self.workspace.is_some()
            && self.cut.is_none()
            && !self.is_building
            && !self.must_set_weights
            && !self.needs_rebuild()
            && self.backlog.is_settled();
        is_settled.then(|| self.backlog.seen())
    }

    /// Returns whether the texts are cut into words in another way than the configuration wants.
    pub(super) fn needs_rebuild(&self) -> bool {
        let wanted = tokenizer_name(self.place.tokenizer);
        self.connection.is_some() && self.tokenizer.as_deref() != Some(wanted)
    }

    pub(super) fn advance(&self, task: &Task, phase: Phase, done: usize, total: usize) {
        let progress = self.board.advance(&task.job_id, phase, done, total);
        if let Some(job) = &task.job {
            job.advance(JobProgress {
                done: progress.done,
                total: progress.total,
                message: progress.phase,
            });
        }
    }

    // Building.

    /// Makes a new database, also when there is one already. That one is in use until the end, and
    /// stays in use after a failure.
    fn run_build(&mut self, inbox: &WorkerInbox, task: Task, mut cut: Cut, halt: &Halt) {
        let log = self.place.log.for_job(&task.job_id);
        let started = Instant::now();
        if let Some(job) = &task.job {
            job.run();
        }
        self.has_asked = false;
        self.is_building = true;
        let built = loop {
            match self.build(inbox, &task, &cut, halt) {
                // It starts again with everything that is known by now.
                Err(BuildError::OtherTokenizer) => cut = cut.newer(self.cut.take()),
                built => break built,
            }
        };
        self.is_building = false;
        let published = match built {
            Ok(published) => published,
            Err(error) => {
                // The list still counts for the database in use, and for a later build.
                self.keep(cut);
                return match error {
                    BuildError::Damaged => {
                        self.fail_update(inbox, Some(task), UpdateError::Damaged, halt);
                    }
                    BuildError::Failed(reason) => {
                        log.error(&format!("the index was not built: {reason}"));
                        self.fail_build(inbox, task, &reason);
                    }
                    BuildError::Cancelled | BuildError::OtherTokenizer => {
                        self.fail_update(inbox, Some(task), UpdateError::Cancelled, halt);
                    }
                };
            }
        };
        self.is_paused = false;
        let documents = published.documents;
        let caught_up = self.catch_up(cut);
        let has_files = self.must_check_files || !self.hinted.is_empty();
        let settled = self.settled().filter(|_| caught_up.is_ok() && !has_files);
        if task.job.is_none() {
            self.board.end(&task.job_id);
        }
        let status = Box::new(self.board.commit(published, settled));
        let what = format!("the index of {documents} documents is built");
        log.info_after(&what, started.elapsed());
        let is_new = true;
        self.report(inbox, IndexReport::Published { status, is_new });
        self.place.finish_switch();
        // Everything in a new database was written now.
        let result = caught_up.and_then(|()| {
            let mut result = self.result_of(&task, &Run::default())?;
            result.updated = std::mem::take(&mut result.skipped);
            Ok(result)
        });
        match result {
            Ok(result) => self.finish(task, result),
            Err(error) => self.fail_update(inbox, Some(task), error, halt),
        }
    }

    /// Finds out what has changed since the list was made that the database was built from. A
    /// newer list replaces it, and changes that are newer than both come last.
    fn catch_up(&mut self, built_from: Cut) -> Result<(), UpdateError> {
        self.receive_all();
        let through = built_from.through;
        self.keep(built_from);
        // The links were resolved a moment ago, so only what a newer list says about files counts.
        let is_newer = self.cut.as_ref().is_some_and(|cut| cut.through > through);
        self.backlog.finish_rest();
        self.compare()?;
        self.must_check_files = is_newer;
        // The configuration may have changed since the database was created.
        self.must_set_weights = self.has_other_weights()?;
        Ok(())
    }

    fn fail_build(&mut self, inbox: &WorkerInbox, task: Task, reason: &str) {
        let error = index_failed(reason);
        self.board.fail(Some(&task.job_id), error.clone());
        // What a client wanted is not repeated, unless the server needs it as well.
        let is_needed = self.connection.is_none() || self.needs_rebuild();
        self.has_asked = is_needed;
        let report = IndexReport::Failed {
            job_id: Some(task.job_id),
            error: error.clone(),
            retry: is_needed.then_some(Retry::Build),
        };
        self.report(inbox, report);
        if let Some(job) = task.job {
            job.finish(JobOutcome::Failed(error));
        }
    }
}
