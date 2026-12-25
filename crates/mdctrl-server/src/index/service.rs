//! Index service: starts builds, reports what became of them, and `index.status`.

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use mdctrl_core::ErrorReport;
use mdctrl_protocol::domain::index::{
    IndexFailedEvent, IndexStatus, IndexStatusPrimitive, IndexTaskKind, IndexUpdatedEvent, topics,
};
use mdctrl_protocol::domain::workspace::ScanState;
use mdctrl_protocol::{EventScope, JobId};

use super::IndexHandle;
use super::gate::Gate;
use super::open::IndexAccess;
use super::task::StatusBoard;
use super::writer::{IndexMessage, IndexQueue, Worker};
use crate::assembly::{ServiceContext, ServiceLinks, ServiceSpec};
use crate::dispatch::{
    CommandBody, QueryOutput, ServerError, WorkerMessage, internal, report_to_error_info,
};
use crate::util::{Clock, IdSource};
use crate::workspace::{Reconcile, ScanCompleted, SharedState};

const THREAD: &str = "mdctrl-index";
/// Pauses after the first, second and later failures, in minutes.
const PAUSES: [u64; 3] = [1, 5, 15];

/// What became of a build, reported by the index thread.
pub(super) enum IndexReport {
    /// Published already.
    Built(Box<IndexStatus>),
    Failed {
        job_id: JobId,
        reason: String,
    },
    /// The database in use cannot be read any more.
    Damaged,
    /// The thread has ended because of a defect.
    Panicked,
}

impl CommandBody for IndexReport {
    const NAME: &'static str = "index.report";
}

/// Timer: builds the database after a failure.
struct RetryBuild;

impl CommandBody for RetryBuild {
    const NAME: &'static str = "index.retry_build";
}

/// The index as other services use it.
pub(crate) struct IndexService {
    /// `None` in inspection.
    pub handle: Option<IndexHandle>,
    status: IndexStatus,
    builder: Option<Builder>,
}

/// Decides when a database is built. Lives on the dispatcher thread.
struct Builder {
    state: SharedState,
    links: ServiceLinks,
    clock: Arc<dyn Clock>,
    ids: Arc<IdSource>,
    board: Arc<StatusBoard>,
    queue: IndexQueue,
    /// Task that waits for the end of a scan.
    waiting: Option<JobId>,
    /// Failures since the start.
    failures: usize,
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
                builder: None,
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
    let (worker, queue) = Worker::new(place, opened, Arc::clone(&gate), Arc::clone(&board));
    let mut builder = Builder {
        state: Rc::clone(state),
        links: context.links.clone(),
        clock,
        ids: Arc::clone(&context.ids),
        board: Arc::clone(&board),
        queue,
        waiting: None,
        failures: 0,
    };
    context
        .threads
        .spawn_worker(THREAD, context.inbox.clone(), move |inbox| {
            worker.run(inbox);
        })?;
    if is_missing {
        builder.begin();
    }
    Ok(IndexService {
        status: board.status(),
        handle: Some(IndexHandle { gate, board }),
        builder: Some(builder),
    })
}

/// Describes the service.
pub(crate) fn service(index: IndexService) -> ServiceSpec {
    let IndexService {
        handle,
        status,
        builder,
    } = index;
    ServiceSpec::new("index", move |scope| {
        scope.query::<IndexStatusPrimitive>(move |_| {
            let current = handle.as_ref().map(IndexHandle::status);
            Ok(QueryOutput::Ready(
                current.unwrap_or_else(|| status.clone()).into(),
            ))
        })?;
        let Some(builder) = builder else {
            return Ok(());
        };
        let builder = Rc::new(RefCell::new(builder));
        let shared = Rc::clone(&builder);
        scope.command(move |report: IndexReport| {
            shared.borrow_mut().on_report(report);
            Ok(())
        })?;
        let shared = Rc::clone(&builder);
        scope.command(move |_: RetryBuild| {
            shared.borrow_mut().begin();
            Ok(())
        })?;
        scope.event(ScanCompleted::TOPIC, move |_: &ScanCompleted| {
            builder.borrow_mut().on_scan_completed();
        })
    })
    .query::<IndexStatusPrimitive>()
}

impl Builder {
    /// Registers a task and starts it as soon as the documents are known.
    fn begin(&mut self) {
        let job_id = self.ids.next_job_id();
        self.board.begin(IndexTaskKind::Building, job_id.clone());
        self.build(job_id);
    }

    /// Starts a registered task as soon as the documents are known.
    fn build(&mut self, job_id: JobId) {
        let scan = self.state.borrow().snapshot().progress.state;
        self.waiting = Some(job_id);
        match scan {
            // The first one is running.
            ScanState::Scanning => {}
            ScanState::Error => self.links.follow_ups.push(Reconcile),
            ScanState::Ready | ScanState::Incomplete => self.on_scan_completed(),
        }
    }

    fn on_scan_completed(&mut self) {
        let Some(job_id) = self.waiting.take() else {
            return;
        };
        let snapshot = self.state.borrow().snapshot();
        if snapshot.progress.state == ScanState::Error {
            // Without the documents, an empty index would claim that there are none.
            return self.fail(Some(job_id), "the documents could not be listed", true);
        }
        let workspace = Arc::clone(self.state.borrow().workspace());
        self.queue.send(IndexMessage::Build {
            job_id,
            snapshot,
            workspace,
        });
    }

    fn on_report(&mut self, report: IndexReport) {
        match report {
            IndexReport::Built(status) => {
                self.failures = 0;
                let event = IndexUpdatedEvent {
                    index_version: status.index_version,
                    state: status.state,
                    coverage: status.coverage,
                    updated_at: status.updated_at,
                };
                let events = &self.links.events;
                events.publish(topics::UPDATED, EventScope::Workspace, &event);
            }
            IndexReport::Failed { job_id, reason } => self.fail(Some(job_id), &reason, true),
            IndexReport::Damaged => {
                let job_id = self.ids.next_job_id();
                // Nobody sees a missing index without a task.
                self.board.lose(Some(job_id.clone()));
                self.queue.send(IndexMessage::Discard);
                self.build(job_id);
            }
            IndexReport::Panicked => {
                let task = self.board.status().task;
                self.board.lose(None);
                let job_id = task.map(|task| task.job_id);
                self.fail(job_id, "the index thread ended unexpectedly", false);
            }
        }
    }

    fn fail(&mut self, job_id: Option<JobId>, reason: &str, can_retry: bool) {
        let error = report_to_error_info(ErrorReport::new(ServerError::IndexFailed {
            reason: reason.to_owned(),
        }));
        self.board.fail(error.clone());
        if can_retry {
            let pause = PAUSES[self.failures.min(PAUSES.len() - 1)];
            self.failures += 1;
            let at: Instant = self.clock.instant() + Duration::from_secs(pause * 60);
            self.links.timers.set(at, RetryBuild);
        }
        let event = IndexFailedEvent { job_id, error };
        let events = &self.links.events;
        events.publish(topics::FAILED, EventScope::Workspace, &event);
    }
}
