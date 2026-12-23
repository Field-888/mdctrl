//! Requests, replies and jobs on their way through the dispatcher.

use std::fmt;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Instant;

use mdctrl_protocol::runtime::JobProgress;
use mdctrl_protocol::{
    ErrorInfo, JobId, Principal, Reply, RequestId, SessionId, Value, WireRequest,
};

use super::error::{ServerError, internal, report_to_error_info};

/// Facts about a request that the transport has already checked.
#[cfg_attr(
    not(test),
    expect(dead_code, reason = "read by the dispatcher loop, SV-03")
)]
pub(crate) struct DispatchContext {
    pub session_id: SessionId,
    pub request_id: RequestId,
    pub principal: Principal,
    /// Computed once by the transport. Only the dispatcher measures it.
    pub deadline: Instant,
    /// Present only for `Execution::Job` primitives.
    pub job: Option<JobTicket>,
}

/// Receives the reply of one request. Must not block or call back into `ServerCore`.
pub(crate) trait ReplySink: Send {
    /// Called exactly once after `ServerCore::dispatch` returned `Ok`.
    fn complete(self: Box<Self>, reply: Reply<Value>);
}

/// Cancellation flag shared with a running job.
#[derive(Clone, Debug, Default)]
pub(crate) struct CancelToken(Arc<AtomicBool>);

impl CancelToken {
    /// Requests cancellation. The job decides when it can stop.
    pub(crate) fn cancel(&self) {
        self.0.store(true, Ordering::Release);
    }

    /// Returns whether cancellation was requested.
    #[cfg_attr(not(test), expect(dead_code, reason = "read by index jobs, SV-12"))]
    pub(crate) fn is_cancelled(&self) -> bool {
        self.0.load(Ordering::Acquire)
    }
}

/// Lets the index service report on a job that the transport registered.
#[derive(Clone)]
#[cfg_attr(not(test), expect(dead_code, reason = "read by index jobs, SV-12"))]
pub(crate) struct JobTicket {
    pub job_id: JobId,
    pub cancel: CancelToken,
    pub sink: Arc<dyn JobSink>,
}

/// Receives job progress. Calls may arrive before the `Accepted` reply.
#[cfg_attr(not(test), expect(dead_code, reason = "called by index jobs, SV-12"))]
pub(crate) trait JobSink: Send + Sync {
    /// The job left the queue.
    fn running(&self);
    /// The job made progress.
    fn progress(&self, progress: JobProgress);
    /// The job ended. Called exactly once per accepted job.
    fn finish(&self, outcome: JobOutcome);
}

/// Final state of a job.
#[derive(Clone, Debug, PartialEq)]
#[cfg_attr(not(test), expect(dead_code, reason = "built by index jobs, SV-12"))]
pub(crate) enum JobOutcome {
    Succeeded(Value),
    Failed(ErrorInfo),
    Cancelled,
}

/// Accepted request. Dropping it without a reply completes it with `internal`.
pub(crate) struct RequestMessage {
    #[cfg_attr(
        not(test),
        expect(dead_code, reason = "read by the dispatcher loop, SV-03")
    )]
    pub request: WireRequest,
    #[cfg_attr(
        not(test),
        expect(dead_code, reason = "read by the dispatcher loop, SV-03")
    )]
    pub context: DispatchContext,
    reply: ReplyGuard,
}

#[cfg_attr(
    not(test),
    expect(dead_code, reason = "called by the transport and SV-03")
)]
impl RequestMessage {
    pub(super) fn new(
        request: WireRequest,
        context: DispatchContext,
        sink: Box<dyn ReplySink>,
    ) -> Self {
        Self {
            request,
            context,
            reply: ReplyGuard(Some(sink)),
        }
    }

    /// Answers the request.
    pub(crate) fn complete(mut self, reply: Reply<Value>) {
        self.reply.complete(reply);
    }

    /// Gives up the request without a reply, because `dispatch` reports the failure itself.
    pub(super) fn reject(mut self) {
        self.reply.0 = None;
    }
}

impl fmt::Debug for RequestMessage {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("RequestMessage")
            .finish_non_exhaustive()
    }
}

struct ReplyGuard(Option<Box<dyn ReplySink>>);

impl ReplyGuard {
    fn complete(&mut self, reply: Reply<Value>) {
        if let Some(sink) = self.0.take() {
            sink.complete(reply);
        }
    }
}

impl Drop for ReplyGuard {
    fn drop(&mut self) {
        if self.0.is_some() {
            let report = internal("the request was dropped without a reply");
            self.complete(Reply::failure(report_to_error_info(report)));
        }
    }
}

impl From<ServerError> for Reply<Value> {
    fn from(error: ServerError) -> Self {
        Self::failure(report_to_error_info(mdctrl_core::ErrorReport::new(error)))
    }
}
