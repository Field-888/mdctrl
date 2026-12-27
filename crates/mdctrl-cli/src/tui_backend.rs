//! Connects the terminal interface to a session.

use std::time::{Duration, Instant};

use mdctrl_protocol::domain::document::{
    self, DocumentBacklinksPrimitive, DocumentBacklinksRequest, DocumentLinksPrimitive,
    DocumentLinksRequest, DocumentListPrimitive, DocumentMetadataPrimitive,
    DocumentMetadataRequest, DocumentOutlinePrimitive, DocumentOutlineRequest,
    DocumentViewPrimitive,
};
use mdctrl_protocol::domain::index::{
    self, IndexRebuildPrimitive, IndexRebuildRequest, IndexStatusPrimitive, IndexStatusRequest,
    IndexUpdatePrimitive, IndexUpdateRequest,
};
use mdctrl_protocol::domain::search::{SearchFindPrimitive, SearchQueryPrimitive};
use mdctrl_protocol::domain::workspace::{self, WorkspaceStatusPrimitive, WorkspaceStatusRequest};
use mdctrl_protocol::runtime::{
    JobCancelPrimitive, JobCancelRequest, JobInfo, JobStatusPrimitive, JobStatusRequest,
    ResyncRequired, Subscribe, SubscribePrimitive, Unsubscribe, UnsubscribePrimitive, errors,
    topics,
};
use mdctrl_protocol::{
    ErrorInfo, EventTopic, Primitive, ProtocolError, Reply, RequestId, RequestMeta, WireEvent,
    WireResponse, codec,
};
use mdctrl_server::{ClientError, ServerMessage};
use mdctrl_tui::{
    Backend, BackendError, BackendEvent, BackendMessage, BackendReply, JobEvent, UiRequest,
    UiResponse,
};

use crate::client::Session;

/// Backend that borrows a session. Closing it does not end the session.
pub(crate) struct CliBackend<'a, S> {
    session: &'a mut S,
    closed: bool,
}

impl<'a, S: Session> CliBackend<'a, S> {
    pub(crate) fn new(session: &'a mut S) -> Self {
        Self {
            session,
            closed: false,
        }
    }

    fn check_open(&self) -> Result<(), BackendError> {
        if self.closed {
            return Err(BackendError::InvalidState);
        }
        Ok(())
    }
}

impl<S: Session> Backend for CliBackend<'_, S> {
    fn send(&mut self, request: UiRequest) -> Result<RequestId, BackendError> {
        self.check_open()?;
        send(self.session, request).map_err(backend_error)
    }

    fn poll(&mut self, timeout: Duration) -> Result<Option<BackendMessage>, BackendError> {
        self.check_open()?;
        let started = Instant::now();
        loop {
            let remaining = timeout.saturating_sub(started.elapsed());
            let Some(message) = self.session.poll(remaining).map_err(backend_error)? else {
                return Ok(None);
            };
            // Events with an unknown topic are skipped, and the wait goes on.
            if let Some(message) = decode_message(message)? {
                return Ok(Some(message));
            }
        }
    }

    fn cancel(&mut self, id: RequestId) -> Result<(), BackendError> {
        self.check_open()?;
        self.session.cancel(id).map_err(backend_error)
    }

    fn close(&mut self) -> Result<(), BackendError> {
        if self.closed {
            return Ok(());
        }
        self.closed = true;
        for id in self.session.pending() {
            match self.session.cancel(id) {
                // The session has ended, so nothing is left to cancel.
                Err(ClientError::Disconnected) => return Ok(()),
                result => result.map_err(backend_error)?,
            }
        }
        Ok(())
    }
}

fn send(session: &mut impl Session, request: UiRequest) -> Result<RequestId, ClientError> {
    let none = RequestMeta::default();
    match request {
        UiRequest::DocumentView {
            request,
            generation,
        } => {
            let meta = RequestMeta {
                generation: Some(generation),
                ..none
            };
            session.call::<DocumentViewPrimitive>(request, meta)
        }
        UiRequest::DocumentList { request } => session.call::<DocumentListPrimitive>(request, none),
        UiRequest::DocumentMetadata { path } => {
            session.call::<DocumentMetadataPrimitive>(DocumentMetadataRequest { path }, none)
        }
        UiRequest::DocumentOutline { path } => {
            session.call::<DocumentOutlinePrimitive>(DocumentOutlineRequest { path }, none)
        }
        UiRequest::DocumentLinks { path, page } => {
            session.call::<DocumentLinksPrimitive>(DocumentLinksRequest { path, page }, none)
        }
        UiRequest::DocumentBacklinks { path, page } => session
            .call::<DocumentBacklinksPrimitive>(DocumentBacklinksRequest { path, page }, none),
        UiRequest::SearchQuery { request } => session.call::<SearchQueryPrimitive>(request, none),
        UiRequest::SearchFind { request } => session.call::<SearchFindPrimitive>(request, none),
        UiRequest::WorkspaceStatus => {
            session.call::<WorkspaceStatusPrimitive>(WorkspaceStatusRequest {}, none)
        }
        UiRequest::IndexStatus => session.call::<IndexStatusPrimitive>(IndexStatusRequest {}, none),
        UiRequest::IndexUpdate {
            paths,
            idempotency_key,
        } => {
            let meta = RequestMeta {
                idempotency_key: Some(idempotency_key),
                ..none
            };
            session.call::<IndexUpdatePrimitive>(IndexUpdateRequest { paths }, meta)
        }
        UiRequest::IndexRebuild { idempotency_key } => {
            let meta = RequestMeta {
                idempotency_key: Some(idempotency_key),
                ..none
            };
            session.call::<IndexRebuildPrimitive>(IndexRebuildRequest {}, meta)
        }
        UiRequest::JobStatus { job_id } => {
            session.call::<JobStatusPrimitive>(JobStatusRequest { job_id }, none)
        }
        UiRequest::JobCancel { job_id } => {
            session.call::<JobCancelPrimitive>(JobCancelRequest { job_id }, none)
        }
        UiRequest::Subscribe { scopes, topics } => {
            session.call::<SubscribePrimitive>(Subscribe { scopes, topics }, none)
        }
        UiRequest::Unsubscribe { subscription_id } => {
            session.call::<UnsubscribePrimitive>(Unsubscribe { subscription_id }, none)
        }
    }
}

/// Returns `None` for events that the interface does not know.
fn decode_message(message: ServerMessage) -> Result<Option<BackendMessage>, BackendError> {
    match message {
        ServerMessage::Response(response) => Ok(Some(BackendMessage::Response {
            generation: response.meta.and_then(|meta| meta.generation),
            response: decode_response(&response)?,
            id: response.id,
        })),
        ServerMessage::Event(event) => decode_event(&event)
            .map(|event| event.map(BackendMessage::Event))
            .map_err(protocol_error),
        ServerMessage::Closed { reason } => Ok(Some(BackendMessage::Closed { error: reason })),
    }
}

fn decode_response(response: &WireResponse) -> Result<UiResponse, BackendError> {
    /// Decodes the response if it belongs to `P`.
    ///
    /// An invalid payload becomes a failed reply, so the interface still sees its request end.
    fn decode<P: Primitive>(
        response: &WireResponse,
        wrap: fn(BackendReply<P::Reply>) -> UiResponse,
    ) -> Option<UiResponse> {
        if response.primitive != P::descriptor().id {
            return None;
        }
        let reply = codec::decode_response::<P>(response).map_or_else(
            |error| Reply::failure(error.into_error_info()),
            |response| response.reply,
        );
        Some(wrap(reply.into()))
    }

    use UiResponse as Ui;
    decode::<DocumentViewPrimitive>(response, Ui::DocumentView)
        .or_else(|| decode::<DocumentListPrimitive>(response, Ui::DocumentList))
        .or_else(|| decode::<DocumentMetadataPrimitive>(response, Ui::DocumentMetadata))
        .or_else(|| decode::<DocumentOutlinePrimitive>(response, Ui::DocumentOutline))
        .or_else(|| decode::<DocumentLinksPrimitive>(response, Ui::DocumentLinks))
        .or_else(|| decode::<DocumentBacklinksPrimitive>(response, Ui::DocumentBacklinks))
        .or_else(|| decode::<SearchQueryPrimitive>(response, Ui::SearchQuery))
        .or_else(|| decode::<SearchFindPrimitive>(response, Ui::SearchFind))
        .or_else(|| decode::<WorkspaceStatusPrimitive>(response, Ui::WorkspaceStatus))
        .or_else(|| decode::<IndexStatusPrimitive>(response, Ui::IndexStatus))
        .or_else(|| decode::<IndexUpdatePrimitive>(response, Ui::JobAccepted))
        .or_else(|| decode::<IndexRebuildPrimitive>(response, Ui::JobAccepted))
        .or_else(|| decode::<JobStatusPrimitive>(response, Ui::JobInfo))
        .or_else(|| decode::<JobCancelPrimitive>(response, Ui::JobInfo))
        .or_else(|| decode::<SubscribePrimitive>(response, Ui::Subscribed))
        .or_else(|| decode::<UnsubscribePrimitive>(response, Ui::Unsubscribed))
        .ok_or_else(|| {
            protocol_error(ProtocolError::InvalidMessage {
                message: format!("unexpected response of {}", response.primitive),
            })
        })
}

type JobEventVariant = fn(JobInfo) -> JobEvent;

fn decode_event(event: &WireEvent) -> Result<Option<BackendEvent>, ProtocolError> {
    const JOB_EVENTS: [(EventTopic, JobEventVariant); 6] = [
        (topics::JOB_QUEUED, JobEvent::Queued),
        (topics::JOB_PROGRESS, JobEvent::Progress),
        (topics::JOB_CANCELLING, JobEvent::Cancelling),
        (topics::JOB_COMPLETED, JobEvent::Completed),
        (topics::JOB_FAILED, JobEvent::Failed),
        (topics::JOB_CANCELLED, JobEvent::Cancelled),
    ];

    let topic = &event.topic;
    let payload = &event.payload;
    let decoded = if *topic == document::topics::CHANGED {
        BackendEvent::DocumentChanged(codec::decode_value(payload)?)
    } else if *topic == workspace::topics::SCAN_UPDATED {
        BackendEvent::WorkspaceScanUpdated(codec::decode_value(payload)?)
    } else if *topic == workspace::topics::CONFIG_CHANGED {
        BackendEvent::WorkspaceConfigChanged(codec::decode_value(payload)?)
    } else if *topic == index::topics::UPDATED {
        BackendEvent::IndexUpdated(codec::decode_value(payload)?)
    } else if *topic == index::topics::FAILED {
        BackendEvent::IndexFailed(codec::decode_value(payload)?)
    } else if *topic == topics::RESYNC_REQUIRED {
        let ResyncRequired { scopes } = codec::decode_value(payload)?;
        BackendEvent::ResyncRequired { scopes }
    } else if *topic == topics::SESSION_CLOSING {
        BackendEvent::SessionClosing
    } else if let Some((_, wrap)) = JOB_EVENTS.iter().find(|(known, _)| known == topic) {
        BackendEvent::Job(wrap(codec::decode_value(payload)?))
    } else {
        return Ok(None);
    };
    Ok(Some(decoded))
}

fn protocol_error(error: ProtocolError) -> BackendError {
    BackendError::Protocol(error.into_error_info())
}

fn backend_error(error: ClientError) -> BackendError {
    match error {
        ClientError::Protocol(info) if info.code == errors::OVERLOADED => BackendError::Busy,
        ClientError::Protocol(info) => BackendError::Protocol(info),
        ClientError::Disconnected => BackendError::Disconnected,
        ClientError::InvalidState(_) => BackendError::InvalidState,
        ClientError::Timeout => BackendError::Protocol(ErrorInfo {
            code: errors::TIMEOUT,
            message: error.to_string(),
            retryable: true,
            details: None,
            hint: None,
        }),
    }
}

#[cfg(test)]
mod tests {
    use std::collections::VecDeque;

    use mdctrl_protocol::runtime::{Accepted, JobProgress, JobState, ResponseMeta};
    use mdctrl_protocol::{
        EventScope, JobId, PageRequest, Request, Response, Value, ViewGeneration, Viewport,
        WireRequest,
    };

    use super::*;

    /// Records encoded requests and returns the queued results in order.
    #[derive(Default)]
    struct ScriptedSession {
        sent: Vec<WireRequest>,
        incoming: VecDeque<Result<ServerMessage, ClientError>>,
        cancelled: Vec<RequestId>,
        refuse: Option<ClientError>,
    }

    impl Session for ScriptedSession {
        fn call<P: Primitive>(
            &mut self,
            request: P::Request,
            meta: RequestMeta,
        ) -> Result<RequestId, ClientError> {
            if let Some(error) = self.refuse.take() {
                return Err(error);
            }
            let id = RequestId::new(format!("r-{}", self.sent.len() + 1)).unwrap();
            let request = codec::encode_request::<P>(Request {
                id: id.clone(),
                primitive: P::descriptor().id.clone(),
                meta: Some(meta),
                payload: request,
            });
            self.sent.push(request.unwrap());
            Ok(id)
        }

        fn poll(&mut self, _timeout: Duration) -> Result<Option<ServerMessage>, ClientError> {
            self.incoming.pop_front().transpose()
        }

        fn cancel(&mut self, id: RequestId) -> Result<(), ClientError> {
            self.cancelled.push(id);
            Ok(())
        }

        fn pending(&self) -> Vec<RequestId> {
            self.sent.iter().map(|request| request.id.clone()).collect()
        }
    }

    fn requests() -> Vec<(UiRequest, &'static str)> {
        let path = || "docs/a.md".parse().unwrap();
        let page = PageRequest {
            offset: 0,
            limit: 20,
        };
        let job_id = || JobId::new("job-1").unwrap();
        vec![
            (
                UiRequest::DocumentView {
                    request: document::DocumentViewRequest {
                        path: path(),
                        viewport: Viewport {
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
                },
                "document.view",
            ),
            (
                UiRequest::DocumentList {
                    request: document::DocumentListRequest { prefix: None, page },
                },
                "document.list",
            ),
            (
                UiRequest::DocumentMetadata { path: path() },
                "document.metadata",
            ),
            (
                UiRequest::DocumentOutline { path: path() },
                "document.outline",
            ),
            (
                UiRequest::DocumentLinks { path: path(), page },
                "document.links",
            ),
            (
                UiRequest::DocumentBacklinks { path: path(), page },
                "document.backlinks",
            ),
            (
                UiRequest::SearchQuery {
                    request: mdctrl_protocol::domain::search::SearchQueryRequest {
                        query: "全文".to_owned(),
                        path: None,
                        page,
                    },
                },
                "search.query",
            ),
            (
                UiRequest::SearchFind {
                    request: mdctrl_protocol::domain::search::SearchFindRequest {
                        pattern: "a".to_owned(),
                        path: None,
                        page,
                    },
                },
                "search.find",
            ),
            (UiRequest::WorkspaceStatus, "workspace.status"),
            (UiRequest::IndexStatus, "index.status"),
            (
                UiRequest::IndexUpdate {
                    paths: Some(vec![path()]),
                    idempotency_key: "k-1".to_owned(),
                },
                "index.update",
            ),
            (
                UiRequest::IndexRebuild {
                    idempotency_key: "k-2".to_owned(),
                },
                "index.rebuild",
            ),
            (
                UiRequest::JobStatus { job_id: job_id() },
                "runtime.job.status",
            ),
            (
                UiRequest::JobCancel { job_id: job_id() },
                "runtime.job.cancel",
            ),
            (
                UiRequest::Subscribe {
                    scopes: vec![EventScope::Session],
                    topics: None,
                },
                "runtime.subscribe",
            ),
            (
                UiRequest::Unsubscribe {
                    subscription_id: "e-1".parse().unwrap(),
                },
                "runtime.unsubscribe",
            ),
        ]
    }

    #[test]
    fn every_request_maps_to_its_primitive_and_back() {
        let mut session = ScriptedSession::default();
        let mut backend = CliBackend::new(&mut session);
        let (requests, primitives): (Vec<_>, Vec<_>) = requests().into_iter().unzip();
        for request in requests {
            backend.send(request).unwrap();
        }
        let sent = &session.sent;
        let ids: Vec<_> = sent.iter().map(|item| item.primitive.as_ref()).collect();
        assert_eq!(ids, primitives);
        let meta = |index: usize| sent[index].meta.clone().unwrap();
        assert_eq!(meta(0).generation, Some(ViewGeneration(7)));
        assert_eq!(meta(10).idempotency_key.as_deref(), Some("k-1"));
        assert_eq!(meta(11).idempotency_key.as_deref(), Some("k-2"));

        for request in sent {
            let response = decode_response(&Response {
                id: request.id.clone(),
                primitive: request.primitive.clone(),
                meta: None,
                reply: Reply::failure(backend_info(errors::CANCELLED)),
            });
            assert!(response.is_ok(), "{} has no response", request.primitive);
        }
    }

    fn backend_info(code: mdctrl_protocol::ErrorCode) -> ErrorInfo {
        ErrorInfo {
            code,
            message: "failed".to_owned(),
            retryable: false,
            details: None,
            hint: None,
        }
    }

    fn response(primitive: &str, reply: Reply<Value>) -> WireResponse {
        Response {
            id: RequestId::new("r-1").unwrap(),
            primitive: primitive.parse().unwrap(),
            meta: Some(ResponseMeta {
                generation: Some(ViewGeneration(7)),
            }),
            reply,
        }
    }

    fn event(topic: &str, payload: Value) -> ServerMessage {
        ServerMessage::Event(WireEvent {
            topic: EventTopic::new(topic).unwrap(),
            scope: EventScope::Session,
            payload,
        })
    }

    #[test]
    fn messages_keep_generation_errors_and_order() {
        let accepted = Accepted {
            job_id: JobId::new("job-1").unwrap(),
        };
        let info = backend_info(errors::TIMEOUT);
        let mut session = ScriptedSession::default();
        session.incoming.extend([
            Ok(ServerMessage::Response(response(
                "document.view",
                Reply::failure(info.clone()),
            ))),
            Ok(event("plugin.unknown", Value::Null)),
            Ok(ServerMessage::Response(response(
                "index.update",
                Reply::success(codec::encode_value(&accepted).unwrap()),
            ))),
            Ok(ServerMessage::Response(response(
                "index.status",
                Reply::success(Value::Bool(true)),
            ))),
            Ok(ServerMessage::Closed {
                reason: Some(info.clone()),
            }),
            Err(ClientError::Disconnected),
        ]);
        let mut backend = CliBackend::new(&mut session);
        let mut next = || backend.poll(Duration::from_secs(1));

        let Ok(Some(BackendMessage::Response {
            generation: Some(ViewGeneration(7)),
            response: UiResponse::DocumentView(reply),
            ..
        })) = next()
        else {
            panic!("expected a view response");
        };
        assert_eq!((reply.data, reply.error), (None, Some(info.clone())));
        // The unknown event in between is skipped.
        assert!(matches!(
            next(),
            Ok(Some(BackendMessage::Response { response: UiResponse::JobAccepted(reply), .. }))
                if reply.data == Some(accepted)
        ));
        assert!(matches!(
            next(),
            Ok(Some(BackendMessage::Response { response: UiResponse::IndexStatus(reply), .. }))
                if reply.data.is_none()
                    && reply.error.as_ref().is_some_and(|e| e.code == errors::INVALID_MESSAGE)
        ));
        assert_eq!(
            next(),
            Ok(Some(BackendMessage::Closed { error: Some(info) }))
        );
        assert_eq!(next(), Err(BackendError::Disconnected));
        assert_eq!(next(), Ok(None));
    }

    #[test]
    fn job_and_session_events_are_typed() {
        let job = JobInfo {
            job_id: JobId::new("job-1").unwrap(),
            primitive: "index.update".parse().unwrap(),
            state: JobState::Failed,
            progress: JobProgress::default(),
            result: None,
        };
        let decode = |topic: &str, payload| match decode_message(event(topic, payload)) {
            Ok(Some(BackendMessage::Event(event))) => event,
            other => panic!("unexpected message: {other:?}"),
        };
        let payload = codec::encode_value(&job).unwrap();
        assert_eq!(
            decode("runtime.job.failed", payload.clone()),
            BackendEvent::Job(JobEvent::Failed(job.clone()))
        );
        assert_eq!(
            decode("runtime.job.cancelled", payload),
            BackendEvent::Job(JobEvent::Cancelled(job))
        );
        assert_eq!(
            decode("runtime.session_closing", Value::Null),
            BackendEvent::SessionClosing
        );
        let resync = ResyncRequired {
            scopes: vec![EventScope::Workspace],
        };
        assert_eq!(
            decode(
                "runtime.resync_required",
                codec::encode_value(&resync).unwrap()
            ),
            BackendEvent::ResyncRequired {
                scopes: resync.scopes.clone()
            }
        );
        assert!(matches!(
            decode_message(event("index.updated", Value::Null)),
            Err(BackendError::Protocol(_))
        ));
    }

    #[test]
    fn closing_cancels_open_requests_and_refuses_new_ones() {
        let mut session = ScriptedSession {
            refuse: Some(ClientError::Protocol(backend_info(errors::OVERLOADED))),
            ..ScriptedSession::default()
        };
        let mut backend = CliBackend::new(&mut session);
        assert_eq!(
            backend.send(UiRequest::IndexStatus),
            Err(BackendError::Busy)
        );
        let id = backend.send(UiRequest::IndexStatus).unwrap();
        backend.close().unwrap();
        backend.close().unwrap();
        assert_eq!(
            backend.send(UiRequest::IndexStatus),
            Err(BackendError::InvalidState)
        );
        assert_eq!(
            backend.poll(Duration::ZERO),
            Err(BackendError::InvalidState)
        );
        assert_eq!(session.cancelled, [id]);
    }
}
