//! Index service: `index.status`, the jobs of clients, and what the index thread has to follow.
//!
//! This side numbers the changes, sets the timers and registers builds and the tasks of clients.
//! The thread does the work.

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use mdctrl_core::ErrorReport;
use mdctrl_protocol::domain::index::{
    IndexFailedEvent, IndexRebuildPrimitive, IndexStatus, IndexStatusPrimitive, IndexTaskKind,
    IndexUpdatePrimitive, IndexUpdatedEvent, topics,
};
use mdctrl_protocol::domain::workspace::ScanState;
use mdctrl_protocol::runtime::Accepted;
use mdctrl_protocol::{DocumentPath, ErrorInfo, EventScope, IndexVersion, JobId};

use super::IndexHandle;
use super::backlog::Cut;
use super::gate::Gate;
use super::job::{Job, Task, index_failed};
use super::open::IndexAccess;
use super::target::{IndexTarget, target_of};
use super::task::StatusBoard;
use super::writer::{IndexMessage, IndexQueue, Worker};
use crate::assembly::{ServiceContext, ServiceLinks, ServiceSpec};
use crate::dispatch::{CommandBody, JobTicket, QueryOutput, ServerError, WorkerMessage, internal};
use crate::util::{Clock, IdSource};
use crate::workspace::{Reconcile, SharedState, WorkspaceNews};

const THREAD: &str = "mdctrl-index";
const MINUTE: Duration = Duration::from_secs(60);
/// Pauses after the first, second and later failures to build a database.
const BUILD_PAUSES: [Duration; 3] = [
    MINUTE,
    Duration::from_secs(5 * 60),
    Duration::from_secs(15 * 60),
];
/// Same for failures to update it.
const UPDATE_PAUSES: [Duration; 3] = [
    Duration::from_secs(1),
    Duration::from_secs(5),
    Duration::from_secs(30),
];
/// How long a rebuild waits for a task that is in the way.
const BUSY_PAUSE: Duration = Duration::from_secs(1);
/// Changes are written when no other follows for this time.
const QUIET: Duration = Duration::from_millis(200);
/// Changes that never rest are written after this time.
const LONGEST_WAIT: Duration = Duration::from_secs(1);

/// What the index thread tells.
pub(super) enum IndexReport {
    /// Another version was published, or the last one turned out to be up to date.
    Published {
        status: Box<IndexStatus>,
        /// It is another database.
        is_new: bool,
    },
    /// Work without a result. The status tells it already.
    Failed {
        job_id: Option<JobId>,
        error: ErrorInfo,
        /// What the server has to do later on its own.
        retry: Option<Retry>,
    },
    /// The configuration has another tokenizer than the database. It can be searched until another
    /// one is built.
    OtherTokenizer,
    /// Contents were gone when they were needed. Their changes should follow.
    Blocked,
    /// The database in use cannot be read any more.
    Damaged,
    /// The thread has ended because of a defect.
    Panicked,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum Retry {
    Build,
    Update,
}

impl CommandBody for IndexReport {
    const NAME: &'static str = "index.report";
}

/// Timer: builds the database after a failure, or when another task was in the way.
struct RetryBuild;

impl CommandBody for RetryBuild {
    const NAME: &'static str = "index.retry_build";
}

/// Timer: writes the changes that have arrived.
struct StartUpdate;

impl CommandBody for StartUpdate {
    const NAME: &'static str = "index.start_update";
}

/// Timer: goes on after a failed update.
struct RetryUpdate;

impl CommandBody for RetryUpdate {
    const NAME: &'static str = "index.retry_update";
}

/// The index as other services use it.
pub(crate) struct IndexService {
    /// `None` in inspection.
    pub handle: Option<IndexHandle>,
    status: IndexStatus,
    planner: Option<Planner>,
}

#[cfg(test)]
impl IndexService {
    /// See [`IndexQueue::fence`]. Missing in inspection.
    pub(crate) fn fence(&self) -> Option<Box<dyn Fn()>> {
        self.planner.as_ref().map(|planner| planner.queue.fence())
    }
}

/// Decides when the thread has to do what. Lives on the dispatcher thread.
struct Planner {
    state: SharedState,
    links: ServiceLinks,
    clock: Arc<dyn Clock>,
    ids: Arc<IdSource>,
    board: Arc<StatusBoard>,
    queue: IndexQueue,
    /// Number of the last change or list.
    last_number: u64,
    /// When the first of the changes has arrived that wait for others.
    waiting_since: Option<Instant>,
    /// Failures since the last success.
    failed_builds: usize,
    failed_updates: usize,
}

/// Starts the thread. Without a database, the task that builds one is registered before this
/// returns.
pub(crate) fn start(
    context: &mut ServiceContext,
    state: &SharedState,
) -> Result<IndexService, ErrorReport> {
    let access = context.index.take();
    let access = access.ok_or_else(|| internal("the index was not opened"))?;
    let (place, opened) = match access {
        IndexAccess::Full(place, opened) => (*place, opened.map(|opened| *opened)),
        IndexAccess::Inspect(status) => {
            return Ok(IndexService {
                handle: None,
                status: *status,
                planner: None,
            });
        }
    };
    let clock = Arc::clone(&context.host.clock);
    let published = opened.as_ref().map(|opened| opened.published.clone());
    let is_missing = published.is_none();
    let board = Arc::new(StatusBoard::new(Arc::clone(&clock), published));
    let (inbox, log) = (context.inbox.clone(), context.host.log.clone());
    let gate = Arc::new(Gate::new(move || {
        log.warn("index.db is damaged and is built again");
        inbox.send(WorkerMessage::Command(Box::new(IndexReport::Damaged)));
    }));
    let ids = Arc::clone(&context.ids);
    let (worker, queue) = Worker::new(place, opened, Arc::clone(&gate), Arc::clone(&board), ids);
    let mut planner = Planner {
        state: Rc::clone(state),
        links: context.links.clone(),
        clock,
        ids: Arc::clone(&context.ids),
        board: Arc::clone(&board),
        queue,
        last_number: 0,
        waiting_since: None,
        failed_builds: 0,
        failed_updates: 0,
    };
    context
        .threads
        .spawn_worker(THREAD, context.inbox.clone(), move |inbox| {
            worker.run(inbox);
        })?;
    if is_missing {
        planner.build(MINUTE);
    }
    Ok(IndexService {
        status: board.status(),
        handle: Some(IndexHandle { gate, board }),
        planner: Some(planner),
    })
}

/// Describes the service.
pub(crate) fn service(index: IndexService) -> ServiceSpec {
    let IndexService {
        handle,
        status,
        planner,
    } = index;
    let is_full = planner.is_some();
    let spec = ServiceSpec::new("index", move |scope| {
        scope.query::<IndexStatusPrimitive>(move |_| {
            let current = handle.as_ref().map(IndexHandle::status);
            Ok(QueryOutput::Ready(
                current.unwrap_or_else(|| status.clone()).into(),
            ))
        })?;
        let Some(planner) = planner else {
            return Ok(());
        };
        let planner = Rc::new(RefCell::new(planner));
        let shared = Rc::clone(&planner);
        scope.job::<IndexUpdatePrimitive>(move |request| {
            let (kind, paths) = (IndexTaskKind::Updating, request.payload.paths);
            shared.borrow_mut().start_job(kind, paths, request.ticket)
        })?;
        let shared = Rc::clone(&planner);
        scope.job::<IndexRebuildPrimitive>(move |request| {
            let kind = IndexTaskKind::Rebuilding;
            shared.borrow_mut().start_job(kind, None, request.ticket)
        })?;
        let shared = Rc::clone(&planner);
        scope.command(move |report: IndexReport| {
            shared.borrow_mut().on_report(report);
            Ok(())
        })?;
        let shared = Rc::clone(&planner);
        scope.command(move |_: RetryBuild| {
            shared.borrow_mut().retry_build();
            Ok(())
        })?;
        let shared = Rc::clone(&planner);
        scope.command(move |_: StartUpdate| {
            shared.borrow_mut().start_update();
            Ok(())
        })?;
        let shared = Rc::clone(&planner);
        scope.command(move |_: RetryUpdate| {
            shared.borrow().send(IndexMessage::Start { is_retry: true });
            Ok(())
        })?;
        scope.event(WorkspaceNews::TOPIC, move |news: &WorkspaceNews| {
            planner.borrow_mut().on_news(news);
        })
    })
    .query::<IndexStatusPrimitive>();
    if is_full {
        spec.job::<IndexUpdatePrimitive>()
            .job::<IndexRebuildPrimitive>()
    } else {
        spec
    }
}

impl Planner {
    /// Sends a message that belongs to no client. When the thread has ended, that was reported.
    fn send(&self, message: IndexMessage) {
        let _ = self.queue.send(message);
    }

    fn next_number(&mut self) -> u64 {
        self.last_number += 1;
        self.last_number
    }

    /// Follows the changes of the workspace. A list comes last, because it contains the others.
    fn on_news(&mut self, news: &WorkspaceNews) {
        for path in news.published() {
            let target = self.target(path);
            let number = self.next_number();
            // Nobody sees an index that claims to be up to date after this.
            self.board.announce(number);
            self.send(IndexMessage::Changed {
                number,
                path: path.clone(),
                target,
            });
        }
        if !news.files().is_empty() {
            self.send(IndexMessage::Files(news.files().clone()));
        }
        if let Some(weights) = news.weights() {
            self.send(IndexMessage::Weights(weights.clone()));
        }
        if let Some(tokenizer) = news.tokenizer() {
            let number = self.next_number();
            // Until the thread has compared it with the database, that one may be of no use.
            self.board.announce(number);
            self.send(IndexMessage::Tokenizer { number, tokenizer });
        }
        if !news.published().is_empty() || !news.files().is_empty() {
            self.plan_update();
        }
        if news.has_scanned() {
            let message = match self.cut() {
                Some(cut) => IndexMessage::Reconcile(cut),
                None => IndexMessage::ScanFailed,
            };
            self.send(message);
        }
    }

    fn target(&self, path: &DocumentPath) -> IndexTarget {
        let state = self.state.borrow();
        let published = state.document(path);
        published.map_or(IndexTarget::Removed, |published| {
            target_of(published, &state.snapshot().progress)
        })
    }

    /// Merges changes that follow each other.
    fn plan_update(&mut self) {
        let now = self.clock.instant();
        let first = *self.waiting_since.get_or_insert(now);
        let at = (now + QUIET).min(first + LONGEST_WAIT);
        self.links.timers.set(at, StartUpdate);
    }

    fn start_update(&mut self) {
        self.waiting_since = None;
        self.send(IndexMessage::Start { is_retry: false });
    }

    /// The documents at this moment. `None` as long as they are not known, and then the thread waits
    /// for the end of a scan.
    fn cut(&mut self) -> Option<Cut> {
        let (snapshot, workspace) = {
            let state = self.state.borrow();
            (state.snapshot(), Arc::clone(state.workspace()))
        };
        let is_known = match snapshot.progress.state {
            ScanState::Ready | ScanState::Incomplete => true,
            ScanState::Scanning | ScanState::Error => false,
        };
        is_known.then(|| Cut {
            through: self.next_number(),
            snapshot,
            workspace,
        })
    }

    /// Same for a task, which needs another scan if the last one has failed.
    fn cut_for_task(&mut self) -> Option<Cut> {
        let cut = self.cut();
        let scan = self.state.borrow().snapshot().progress.state;
        if scan == ScanState::Error {
            self.links.follow_ups.push(Reconcile);
        }
        cut
    }

    // Tasks.

    /// Builds a database without a request, also when there is one already. When another task is in
    /// the way, it is tried again after `pause`.
    fn build(&mut self, pause: Duration) {
        let job_id = self.ids.next_job_id();
        match self.board.begin(IndexTaskKind::Rebuilding, &job_id) {
            Ok(kind) => self.send_build(kind, job_id),
            Err(_) => self.plan_build(pause),
        }
    }

    fn plan_build(&self, pause: Duration) {
        let at = self.clock.instant() + pause;
        self.links.timers.set(at, RetryBuild);
    }

    fn send_build(&mut self, kind: IndexTaskKind, job_id: JobId) {
        let cut = self.cut_for_task();
        self.send(IndexMessage::Task(Box::new(Task {
            job_id,
            kind,
            job: None,
            paths: None,
            cut,
        })));
    }

    fn retry_build(&mut self) {
        if self.board.status().index_version == IndexVersion(0) {
            // A client may be building it, and may still change its mind.
            self.build(MINUTE);
        } else {
            // Only the thread knows whether that is still necessary.
            self.send(IndexMessage::RetryRebuild);
        }
    }

    /// Starts the task of a client.
    fn start_job(
        &mut self,
        kind: IndexTaskKind,
        paths: Option<Vec<DocumentPath>>,
        ticket: JobTicket,
    ) -> Result<Accepted, ErrorReport> {
        let job_id = ticket.job_id.clone();
        let kind = self.board.begin(kind, &job_id).map_err(|running| {
            ErrorReport::new(ServerError::IndexBusy {
                kind: running.kind,
                job_id: running.job_id,
            })
        })?;
        let task = Task {
            job_id: job_id.clone(),
            kind,
            job: Some(Job::new(ticket)),
            paths: paths.map(|paths| paths.into_iter().collect()),
            cut: self.cut_for_task(),
        };
        if let Err(message) = self.queue.send(IndexMessage::Task(Box::new(task))) {
            self.board.end(&job_id);
            if let IndexMessage::Task(task) = message
                && let Some(job) = task.job
            {
                job.reject();
            }
            return Err(ErrorReport::new(ServerError::IndexFailed {
                reason: "the index thread has ended".to_owned(),
            }));
        }
        Ok(Accepted { job_id })
    }

    // Reports.

    fn on_report(&mut self, report: IndexReport) {
        match report {
            IndexReport::Published { status, is_new } => {
                if is_new {
                    self.failed_builds = 0;
                }
                self.failed_updates = 0;
                let event = IndexUpdatedEvent {
                    index_version: status.index_version,
                    state: status.state,
                    coverage: status.coverage,
                    updated_at: status.updated_at,
                };
                let events = &self.links.events;
                events.publish(topics::UPDATED, EventScope::Workspace, &event);
            }
            IndexReport::Failed {
                job_id,
                error,
                retry,
            } => {
                match retry {
                    Some(Retry::Build) => {
                        let pause = pause(&BUILD_PAUSES, &mut self.failed_builds);
                        self.plan_build(pause);
                    }
                    Some(Retry::Update) => self.plan_retry(),
                    None => {}
                }
                self.publish_failure(job_id, error);
            }
            IndexReport::OtherTokenizer => self.build(BUSY_PAUSE),
            IndexReport::Blocked => self.plan_retry(),
            IndexReport::Damaged => {
                let job_id = self.ids.next_job_id();
                // Nobody sees a missing index without a task.
                self.board.lose(Some(&job_id));
                self.send(IndexMessage::Discard);
                self.send_build(IndexTaskKind::Building, job_id);
            }
            IndexReport::Panicked => {
                let job_id = self.board.status().task.map(|task| task.job_id);
                let error = index_failed("the index thread ended unexpectedly");
                self.board.lose(None);
                self.board.fail(None, error.clone());
                self.publish_failure(job_id, error);
            }
        }
    }

    fn plan_retry(&mut self) {
        let pause = pause(&UPDATE_PAUSES, &mut self.failed_updates);
        self.links
            .timers
            .set(self.clock.instant() + pause, RetryUpdate);
    }

    fn publish_failure(&self, job_id: Option<JobId>, error: ErrorInfo) {
        let event = IndexFailedEvent { job_id, error };
        let events = &self.links.events;
        events.publish(topics::FAILED, EventScope::Workspace, &event);
    }
}

/// Pause after another failure.
fn pause(pauses: &[Duration; 3], failures: &mut usize) -> Duration {
    let pause = pauses[(*failures).min(pauses.len() - 1)];
    *failures += 1;
    pause
}
