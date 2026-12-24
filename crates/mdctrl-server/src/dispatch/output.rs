//! What a query handler returns to the dispatcher.
//!
//! Handlers run on the dispatcher thread and must not wait. A handler that needs time returns a
//! task for the query threads, or names the document it has to wait for.

use std::sync::Arc;
use std::time::Instant;

use mdctrl_core::ErrorReport;
use mdctrl_protocol::{DocumentPath, Principal, RequestId, SessionId, Warning};
use mdctrl_render::DocModel;

use super::context::CancelToken;
use super::error::ServerError;
use crate::util::Clock;
use crate::workspace::PublishedDocument;

/// Successful result with the warnings that belong to it.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Answer<T> {
    pub value: T,
    pub warnings: Vec<Warning>,
}

impl<T> From<T> for Answer<T> {
    fn from(value: T) -> Self {
        Self {
            value,
            warnings: Vec::new(),
        }
    }
}

/// Plan for answering a query.
#[cfg_attr(
    not(test),
    expect(dead_code, reason = "views wait and run, SV-05 and SV-06")
)]
pub(crate) enum QueryOutput<T> {
    /// Answered from published state.
    Ready(Answer<T>),
    /// Runs on a query thread with captured immutable inputs.
    Run(QueryTask<T>),
    /// Parked until the document is stable and, if requested, its model is loaded.
    WaitForPath {
        path: DocumentPath,
        need_model: bool,
        resume: Resume<T>,
    },
}

pub(crate) type QueryTask<T> =
    Box<dyn FnOnce(&QueryContext) -> Result<Answer<T>, ErrorReport> + Send>;

/// Continues a parked query on the dispatcher thread.
pub(crate) type Resume<T> = Box<dyn FnOnce(PathReady) -> Result<QueryTask<T>, ErrorReport>>;

/// News that a document has reached a stable state.
#[derive(Clone, Debug)]
pub(crate) struct PathReady {
    pub path: DocumentPath,
    #[expect(dead_code, reason = "read by the document service, SV-05")]
    pub found: Found,
    /// The model is loaded, or there is none to wait for, for example after a deletion.
    pub is_model_settled: bool,
}

/// What is known about a path.
#[derive(Clone, Debug)]
#[expect(dead_code, reason = "sent by the pipeline, SV-05")]
pub(crate) enum Found {
    /// Published document. The model belongs to its version.
    Document {
        document: Arc<PublishedDocument>,
        model: Option<Arc<DocModel>>,
    },
    /// No document was ever seen there.
    Missing,
    /// It cannot be determined whether there is a document.
    Unknown,
    /// The path must not be accessed.
    Rejected,
}

/// Who asked, as far as services need to know.
#[derive(Clone, Debug)]
#[expect(dead_code, reason = "read by views, SV-06")]
pub(crate) struct RequestScope {
    pub session_id: SessionId,
    pub request_id: RequestId,
    pub principal: Principal,
    pub deadline: Instant,
}

/// Lets a running task notice that nobody waits for its result.
pub(crate) struct QueryContext {
    /// Measures the deadline, like the dispatcher does.
    pub clock: Arc<dyn Clock>,
    pub deadline: Instant,
    pub cancel: CancelToken,
}

impl QueryContext {
    /// Fails when the task should stop. Tasks call this between their steps.
    pub(crate) fn check(&self) -> Result<(), ErrorReport> {
        if self.cancel.is_cancelled() {
            return Err(ErrorReport::new(ServerError::Cancelled));
        }
        if self.clock.instant() >= self.deadline {
            return Err(ErrorReport::new(ServerError::Timeout));
        }
        Ok(())
    }
}
