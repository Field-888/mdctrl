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
    status: Mutex<IndexStatus>,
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
        Self {
            clock,
            status: Mutex::new(IndexStatus {
                state,
                task: None,
                index_version: published.version,
                documents: published.documents,
                updated_at,
                coverage: published.coverage,
                last_error: None,
            }),
        }
    }

    fn lock(&self) -> MutexGuard<'_, IndexStatus> {
        // Every change is complete before anything can panic.
        self.status.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn change(&self, change: impl FnOnce(&mut IndexStatus)) {
        let now = self.clock.now();
        let mut status = self.lock();
        change(&mut status);
        status.updated_at = now;
    }

    pub(super) fn status(&self) -> IndexStatus {
        self.lock().clone()
    }

    /// Registers a task that waits for a scan.
    pub(super) fn begin(&self, kind: IndexTaskKind, job_id: JobId) {
        self.change(|status| {
            status.task = Some(IndexTask {
                kind,
                job_id,
                progress: progress(Phase::Scanning, 0, None),
            });
        });
    }

    pub(super) fn advance(&self, phase: Phase, done: usize, total: usize) {
        self.change(|status| {
            if let Some(task) = &mut status.task {
                task.progress = progress(phase, done, Some(total));
            }
        });
    }

    /// Ends the task with a new version.
    pub(super) fn complete(&self, state: IndexState, published: Published) {
        self.change(|status| {
            status.state = state;
            status.task = None;
            status.index_version = published.version;
            status.documents = published.documents;
            status.coverage = published.coverage;
            status.last_error = None;
        });
    }

    /// The database cannot be read any more. `task` builds another one, if there is one.
    pub(super) fn lose(&self, task: Option<JobId>) {
        self.change(|status| {
            status.state = IndexState::Missing;
            status.task = task.map(|job_id| IndexTask {
                kind: IndexTaskKind::Building,
                job_id,
                progress: progress(Phase::Scanning, 0, None),
            });
            status.index_version = IndexVersion(0);
            status.documents = 0;
            status.coverage.complete = false;
            status.coverage.failed_regions.clear();
        });
    }

    /// Ends the task, if there is one. What could be read before still can.
    pub(super) fn fail(&self, error: ErrorInfo) {
        self.change(|status| {
            if status.index_version == IndexVersion(0) {
                status.state = IndexState::Error;
            }
            status.task = None;
            status.last_error = Some(error);
        });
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
