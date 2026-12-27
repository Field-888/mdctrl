//! Boundary between the interface and the server connection.
//!
//! These types never reach the wire. The adapter maps them to protocol requests and events.

use std::time::Duration;

use mdctrl_protocol::domain::document::{
    DocumentBacklinks, DocumentChangedEvent, DocumentLinks, DocumentListReply, DocumentListRequest,
    DocumentMetadata, DocumentOutline, DocumentViewRequest,
};
use mdctrl_protocol::domain::index::{IndexFailedEvent, IndexStatus, IndexUpdatedEvent};
use mdctrl_protocol::domain::search::{
    SearchFindReply, SearchFindRequest, SearchQueryReply, SearchQueryRequest,
};
use mdctrl_protocol::domain::view::View;
use mdctrl_protocol::domain::workspace::{
    WorkspaceConfigChangedEvent, WorkspaceScanUpdatedEvent, WorkspaceStatus,
};
use mdctrl_protocol::runtime::{Accepted, JobInfo, Subscribed, Unsubscribed};
use mdctrl_protocol::{
    DocumentPath, ErrorInfo, EventScope, EventTopic, JobId, PageRequest, Reply, RequestId,
    SubscriptionId, ViewGeneration, Warning,
};

/// Connection to a server.
pub trait Backend {
    /// Sends a request without waiting. The response arrives through [`poll`](Self::poll).
    fn send(&mut self, request: UiRequest) -> Result<RequestId, BackendError>;

    /// Takes the next message, waiting up to `timeout`.
    fn poll(&mut self, timeout: Duration) -> Result<Option<BackendMessage>, BackendError>;

    /// Asks the server to cancel a request. Its response still arrives.
    fn cancel(&mut self, id: RequestId) -> Result<(), BackendError>;

    /// Cancels the open requests and refuses new ones. The server keeps running.
    fn close(&mut self) -> Result<(), BackendError>;
}

/// Request of the interface.
#[derive(Clone, Debug, PartialEq)]
pub enum UiRequest {
    /// Reads a viewport.
    DocumentView {
        /// Document and viewport.
        request: DocumentViewRequest,
        /// Returned with the response, so outdated views can be dropped.
        generation: ViewGeneration,
    },
    /// Lists documents.
    DocumentList {
        /// Prefix and page.
        request: DocumentListRequest,
    },
    /// Reads metadata.
    DocumentMetadata {
        /// Document to read.
        path: DocumentPath,
    },
    /// Reads headings.
    DocumentOutline {
        /// Document to read.
        path: DocumentPath,
    },
    /// Lists outgoing links.
    DocumentLinks {
        /// Source document.
        path: DocumentPath,
        /// Part of the result to return.
        page: PageRequest,
    },
    /// Lists incoming links.
    DocumentBacklinks {
        /// Target document.
        path: DocumentPath,
        /// Part of the result to return.
        page: PageRequest,
    },
    /// Searches document text.
    SearchQuery {
        /// Query, path and page.
        request: SearchQueryRequest,
    },
    /// Finds documents by name.
    SearchFind {
        /// Pattern, path and page.
        request: SearchFindRequest,
    },
    /// Reads the workspace status.
    WorkspaceStatus,
    /// Reads the index status.
    IndexStatus,
    /// Starts an index update.
    IndexUpdate {
        /// Documents to update, or all changes.
        paths: Option<Vec<DocumentPath>>,
        /// Created once per user action, so a repeated request starts no second job.
        idempotency_key: String,
    },
    /// Starts an index rebuild.
    IndexRebuild {
        /// Created once per user action, so a repeated request starts no second job.
        idempotency_key: String,
    },
    /// Reads a job.
    JobStatus {
        /// Job to read.
        job_id: JobId,
    },
    /// Asks a job to stop.
    JobCancel {
        /// Job to cancel.
        job_id: JobId,
    },
    /// Subscribes to events.
    Subscribe {
        /// Scopes to follow.
        scopes: Vec<EventScope>,
        /// Topics to receive, or every topic of the scopes.
        topics: Option<Vec<EventTopic>>,
    },
    /// Ends a subscription.
    Unsubscribe {
        /// Subscription to end.
        subscription_id: SubscriptionId,
    },
}

/// Message received from the server.
#[derive(Clone, Debug, PartialEq)]
#[expect(
    clippy::large_enum_variant,
    reason = "messages are handled one at a time and never stored in bulk"
)]
pub enum BackendMessage {
    /// Response to a request.
    Response {
        /// Identifier returned by [`Backend::send`].
        id: RequestId,
        /// Generation of the request, if it had one.
        generation: Option<ViewGeneration>,
        /// Typed content.
        response: UiResponse,
    },
    /// Event of a subscription.
    Event(BackendEvent),
    /// The session has ended.
    Closed {
        /// Why the session ended.
        error: Option<ErrorInfo>,
    },
}

/// Response to a [`UiRequest`].
#[derive(Clone, Debug, PartialEq)]
#[expect(missing_docs, reason = "each variant is named after its request")]
pub enum UiResponse {
    DocumentView(BackendReply<View>),
    DocumentList(BackendReply<DocumentListReply>),
    DocumentMetadata(BackendReply<DocumentMetadata>),
    DocumentOutline(BackendReply<DocumentOutline>),
    DocumentLinks(BackendReply<DocumentLinks>),
    DocumentBacklinks(BackendReply<DocumentBacklinks>),
    SearchQuery(BackendReply<SearchQueryReply>),
    SearchFind(BackendReply<SearchFindReply>),
    WorkspaceStatus(BackendReply<WorkspaceStatus>),
    IndexStatus(BackendReply<IndexStatus>),
    JobAccepted(BackendReply<Accepted>),
    JobInfo(BackendReply<JobInfo>),
    Subscribed(BackendReply<Subscribed>),
    Unsubscribed(BackendReply<Unsubscribed>),
}

/// Business result. Warnings are independent of success and failure.
#[derive(Clone, Debug, PartialEq)]
pub struct BackendReply<T> {
    /// Result of a successful request.
    pub data: Option<T>,
    /// Error of a failed request.
    pub error: Option<ErrorInfo>,
    /// Notes that do not change the outcome.
    pub warnings: Vec<Warning>,
}

impl<T> From<Reply<T>> for BackendReply<T> {
    fn from(reply: Reply<T>) -> Self {
        Self {
            error: reply.error().cloned(),
            warnings: reply.warnings().to_vec(),
            data: reply.into_data(),
        }
    }
}

/// Event of a subscription.
#[derive(Clone, Debug, PartialEq)]
pub enum BackendEvent {
    /// A document changed.
    DocumentChanged(DocumentChangedEvent),
    /// A workspace scan made progress or ended.
    WorkspaceScanUpdated(WorkspaceScanUpdatedEvent),
    /// The configuration changed.
    WorkspaceConfigChanged(WorkspaceConfigChangedEvent),
    /// The index has a new version.
    IndexUpdated(IndexUpdatedEvent),
    /// An index task failed.
    IndexFailed(IndexFailedEvent),
    /// A job changed.
    Job(JobEvent),
    /// Events were lost. The state of these scopes must be read again.
    ResyncRequired {
        /// Affected scopes.
        scopes: Vec<EventScope>,
    },
    /// The server is about to end the session.
    SessionClosing,
}

/// Change of a job, one variant per `runtime.job.*` topic.
#[derive(Clone, Debug, PartialEq)]
pub enum JobEvent {
    /// The job is waiting.
    Queued(JobInfo),
    /// The job runs and made progress.
    Progress(JobInfo),
    /// The job was asked to stop.
    Cancelling(JobInfo),
    /// The job succeeded.
    Completed(JobInfo),
    /// The job failed.
    Failed(JobInfo),
    /// The job stopped after a cancellation.
    Cancelled(JobInfo),
}

/// Failure of the connection. Business errors arrive in a [`BackendReply`].
#[derive(Clone, Debug, PartialEq, thiserror::Error)]
pub enum BackendError {
    /// The server refused the call, or a message was invalid.
    #[error("{}: {}", .0.code, .0.message)]
    Protocol(ErrorInfo),
    /// The session has ended.
    #[error("the session is closed")]
    Disconnected,
    /// Too many requests are open. The caller may retry later.
    #[error("too many open requests")]
    Busy,
    /// The call is not possible in the current state.
    #[error("the backend is not usable in this state")]
    InvalidState,
}

#[cfg(test)]
mod tests {
    use mdctrl_protocol::ErrorCode;

    use super::*;
    use crate::testkit::ScriptedBackend;

    fn error(code: &str) -> ErrorInfo {
        ErrorInfo {
            code: ErrorCode::new(code).unwrap(),
            message: "failed".to_owned(),
            retryable: false,
            details: None,
            hint: None,
        }
    }

    #[test]
    fn replies_keep_data_errors_and_warnings_apart() {
        let warning = Warning {
            code: "history.lagged".parse().unwrap(),
            message: "behind".to_owned(),
            details: None,
        };
        let reply = Reply::success(1).with_warnings(vec![warning.clone()]);
        let reply = BackendReply::from(reply);
        assert_eq!((reply.data, reply.error), (Some(1), None));
        assert_eq!(reply.warnings, [warning]);

        let reply = BackendReply::from(Reply::<u8>::failure(error("index.busy")));
        assert_eq!((reply.data, reply.error), (None, Some(error("index.busy"))));
    }

    #[test]
    fn a_scripted_backend_exchanges_requests_and_messages() {
        let mut backend = ScriptedBackend::default();
        let connection: &mut dyn Backend = &mut backend;
        let request = UiRequest::DocumentView {
            request: DocumentViewRequest {
                path: "a.md".parse().unwrap(),
                viewport: mdctrl_protocol::Viewport {
                    start_line: 0,
                    height: 20,
                    width: 80,
                },
                version: None,
                theme_mode: None,
                source_position: None,
                source_span: None,
            },
            generation: ViewGeneration(7),
        };
        let update = UiRequest::IndexUpdate {
            paths: None,
            idempotency_key: "k-1".to_owned(),
        };
        let id = connection.send(request.clone()).unwrap();
        assert_ne!(connection.send(update.clone()).unwrap(), id);
        assert_eq!(connection.poll(Duration::ZERO), Ok(None));

        let messages = [
            BackendMessage::Response {
                id: id.clone(),
                generation: Some(ViewGeneration(7)),
                response: UiResponse::DocumentView(Reply::failure(error("runtime.timeout")).into()),
            },
            BackendMessage::Event(BackendEvent::SessionClosing),
            BackendMessage::Closed { error: None },
        ];
        backend.incoming.extend(messages.clone());
        for message in messages {
            assert_eq!(backend.poll(Duration::ZERO), Ok(Some(message)));
        }
        backend.cancel(id.clone()).unwrap();
        assert_eq!(backend.cancelled, [id]);
        backend.close().unwrap();
        assert_eq!(
            backend.send(update.clone()),
            Err(BackendError::InvalidState)
        );
        assert_eq!(backend.sent, [request, update]);
    }
}
