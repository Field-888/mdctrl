//! State of the index as clients see it.
//!
//! Everything in it is replaced under one lock, so nobody sees parts of two moments.

use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use mdctrl_protocol::domain::index::{
    IndexCoverage, IndexState, IndexStatus, IndexTask, IndexTaskKind, IndexTaskProgress,
};
use mdctrl_protocol::{ErrorInfo, IndexVersion, JobId};

use crate::util::Clock;

/// Parts of a task, in this order.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum Phase {
    Scanning,
    Extracting,
    Verifying,
    Switching,
}

impl Phase {
    fn name(self) -> &'static str {
        match self {
            Self::Scanning => "scanning",
            Self::Extracting => "extracting",
            Self::Verifying => "verifying",
            Self::Switching => "switching",
        }
    }
}

/// What is known about a readable database.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Published {
    pub version: IndexVersion,
    pub documents: u64,
    pub coverage: IndexCoverage,
}

pub(super) struct StatusBoard {
    clock: Arc<dyn Clock>,
    inner: Mutex<Inner>,
}

struct Inner {
    status: IndexStatus,
    /// Number of the newest change that was announced.
    newest: u64,
}

impl StatusBoard {
    /// Starts without a task. An existing database is out of date until it was compared.
    pub(super) fn new(clock: Arc<dyn Clock>, published: Option<Published>) -> Self {
        let updated_at = clock.now();
        let (state, published) = match published {
            Some(published) => (IndexState::Stale, published),
            None => {
                let nothing = Published {
                    version: IndexVersion(0),
                    documents: 0,
                    coverage: IndexCoverage {
                        complete: false,
                        failed_regions: Vec::new(),
                        updated_at: updated_at.clone(),
                    },
                };
                (IndexState::Missing, nothing)
            }
        };
        let status = IndexStatus {
            state,
            task: None,
            index_version: published.version,
            documents: published.documents,
            updated_at,
            coverage: published.coverage,
            last_error: None,
        };
        Self {
            clock,
            inner: Mutex::new(Inner { status, newest: 0 }),
        }
    }

    fn lock(&self) -> MutexGuard<'_, Inner> {
        // Every change is complete before anything can panic.
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn change<R>(&self, change: impl FnOnce(&mut Inner) -> R) -> R {
        let now = self.clock.now();
        let mut inner = self.lock();
        let result = change(&mut inner);
        inner.status.updated_at = now;
        result
    }

    pub(super) fn status(&self) -> IndexStatus {
        self.lock().status.clone()
    }

    /// Registers a task, unless there is one already, which is returned.
    pub(super) fn begin(&self, kind: IndexTaskKind, job_id: &JobId) -> Result<(), IndexTask> {
        self.change(|inner| inner.begin(kind, job_id))
    }

    /// Same for a client that wants the index to be up to date. Without a database that means to
    /// build one.
    pub(super) fn begin_update(&self, job_id: &JobId) -> Result<IndexTaskKind, IndexTask> {
        self.change(|inner| {
            let kind = if inner.has_database() {
                IndexTaskKind::Updating
            } else {
                IndexTaskKind::Building
            };
            inner.begin(kind, job_id).map(|()| kind)
        })
    }

    pub(super) fn advance(
        &self,
        job_id: &JobId,
        phase: Phase,
        done: usize,
        total: usize,
    ) -> IndexTaskProgress {
        let progress = progress(phase, done, Some(total));
        self.change(|inner| {
            let task = inner.status.task.as_mut();
            if let Some(task) = task.filter(|task| task.job_id == *job_id) {
                task.progress = progress.clone();
            }
        });
        progress
    }

    /// Notes that a change with this number is on its way to the index.
    pub(super) fn announce(&self, number: u64) {
        self.change(|inner| {
            inner.newest = number;
            inner.doubt();
        });
    }

    /// Notes that something is left to do.
    pub(super) fn doubt(&self) {
        self.change(Inner::doubt);
    }

    /// Shows a new version. With `settled`, nothing is left to do up to this change.
    pub(super) fn commit(&self, published: Published, settled: Option<u64>) -> IndexStatus {
        self.change(|inner| {
            let status = &mut inner.status;
            status.index_version = published.version;
            status.documents = published.documents;
            status.coverage = published.coverage;
            status.last_error = None;
            status.state = IndexState::Stale;
            inner.settle(settled);
            inner.status.clone()
        })
    }

    /// Notes that nothing is left to do up to this change. Returns the status if that is news.
    pub(super) fn rest(&self, settled: u64) -> Option<IndexStatus> {
        self.change(|inner| {
            let is_news = inner.settle(Some(settled));
            is_news.then(|| inner.status.clone())
        })
    }

    /// Ends the task.
    pub(super) fn end(&self, job_id: &JobId) {
        self.change(|inner| inner.end(Some(job_id)));
    }

    /// The database cannot be read any more. `task` builds another one, if there is one.
    pub(super) fn lose(&self, task: Option<&JobId>) {
        self.change(|inner| {
            let status = &mut inner.status;
            status.state = IndexState::Missing;
            status.task = task.map(|job_id| new_task(IndexTaskKind::Building, job_id));
            status.index_version = IndexVersion(0);
            status.documents = 0;
            status.coverage.complete = false;
            status.coverage.failed_regions.clear();
        });
    }

    /// Notes a failure and ends the task that it belongs to. What could be read before still can.
    pub(super) fn fail(&self, job_id: Option<&JobId>, error: ErrorInfo) {
        self.change(|inner| {
            inner.end(job_id);
            if !inner.has_database() {
                inner.status.state = IndexState::Error;
            }
            inner.status.last_error = Some(error);
        });
    }
}

impl Inner {
    fn has_database(&self) -> bool {
        self.status.index_version != IndexVersion(0)
    }

    fn begin(&mut self, kind: IndexTaskKind, job_id: &JobId) -> Result<(), IndexTask> {
        if let Some(task) = &self.status.task {
            return Err(task.clone());
        }
        self.status.task = Some(new_task(kind, job_id));
        Ok(())
    }

    fn end(&mut self, job_id: Option<&JobId>) {
        let task = self.status.task.as_ref();
        if task.map(|task| &task.job_id) == job_id {
            self.status.task = None;
        }
    }

    fn doubt(&mut self) {
        if self.status.state == IndexState::Ready {
            self.status.state = IndexState::Stale;
        }
    }

    /// Returns whether the state has changed. It has not when a later change is on its way.
    fn settle(&mut self, settled: Option<u64>) -> bool {
        let is_settled = settled.is_some_and(|number| number >= self.newest);
        let is_news = is_settled && self.status.state == IndexState::Stale;
        if is_news {
            self.status.state = IndexState::Ready;
            self.status.last_error = None;
        }
        is_news
    }
}

fn new_task(kind: IndexTaskKind, job_id: &JobId) -> IndexTask {
    IndexTask {
        kind,
        job_id: job_id.clone(),
        progress: progress(Phase::Scanning, 0, None),
    }
}

fn progress(phase: Phase, done: usize, total: Option<usize>) -> IndexTaskProgress {
    let count = |number: usize| u64::try_from(number).unwrap_or(u64::MAX);
    IndexTaskProgress {
        done: count(done),
        total: total.map(count),
        phase: Some(phase.name().to_owned()),
    }
}
