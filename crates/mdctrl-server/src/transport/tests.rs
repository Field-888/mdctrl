//! Contract between the transport and the dispatcher, driven through the in-memory core.

use std::sync::Arc;
use std::sync::mpsc::TryRecvError;
use std::thread;
use std::time::{Duration, Instant};

use mdctrl_protocol::domain::index::{IndexRebuildPrimitive, IndexRebuildRequest};
use mdctrl_protocol::domain::workspace::{WorkspaceStatusPrimitive, WorkspaceStatusRequest};
use mdctrl_protocol::runtime::{Accepted, JobProgress, PingPrimitive, PingRequest, errors};
use mdctrl_protocol::{
    EventScope, JobPrimitive, Primitive, PrimitiveId, Principal, ProtocolError, Reply, RequestId,
    RequestMeta, SessionId, Value, codec,
};

use super::error::{policy_error, protocol_error, runtime_error};
use super::*;
use crate::assembly::StartupMode;
use crate::dispatch::testing::{JobCall, Recorder, TestCore, context, wire_request};
use crate::dispatch::{CancelToken, CoreMessage, EventSink, JobOutcome, JobTicket, ServerEvent};
use crate::policy::PolicyError;

fn dispatch(
    server: &TestCore,
    id: &str,
    replies: &Recorder<Reply<Value>>,
) -> Result<(), DispatchError> {
    server.core.dispatch(
        wire_request::<WorkspaceStatusPrimitive>(id, WorkspaceStatusRequest {}),
        context(id, None),
        Box::new(replies.clone()),
    )
}

fn error_code(reply: &Reply<Value>) -> &str {
    reply.error().unwrap().code.as_ref()
}

#[test]
fn a_dispatched_request_is_answered_exactly_once() {
    let server = TestCore::new(StartupMode::Full, 4);
    let replies = Recorder::default();
    dispatch(&server, "r-1", &replies).unwrap();
    assert!(
        replies.take().is_empty(),
        "dispatch never answers by itself"
    );
    let request = server.next_request();
    assert_eq!(request.context.request_id, request.request.id);
    assert_eq!(request.context.session_id.as_ref(), "s-1");
    assert_eq!(request.context.principal, Principal::User);
    assert!(request.context.deadline > Instant::now());
    request.complete(Reply::success(Value::Null));
    assert_eq!(replies.take(), [Reply::success(Value::Null)]);

    dispatch(&server, "r-2", &replies).unwrap();
    drop(server.next_request());
    let dropped = replies.take();
    assert_eq!(dropped.len(), 1);
    assert_eq!(error_code(&dropped[0]), "internal");

    dispatch(&server, "r-3", &replies).unwrap();
    server
        .next_request()
        .complete(ServerError::Cancelled.into());
    assert_eq!(error_code(&replies.take()[0]), "runtime.cancelled");
}

#[test]
fn a_rejected_request_never_reaches_its_sink() {
    let server = TestCore::new(StartupMode::Full, 1);
    let (accepted, rejected) = (Recorder::default(), Recorder::default());
    dispatch(&server, "r-1", &accepted).unwrap();
    assert_eq!(
        dispatch(&server, "r-2", &rejected),
        Err(DispatchError::Overloaded)
    );
    assert!(rejected.take().is_empty());

    let TestCore { core, inbox } = server;
    drop(inbox);
    assert_eq!(
        accepted.take().len(),
        1,
        "queued requests are still answered"
    );
    let result = core.dispatch(
        wire_request::<PingPrimitive>("r-3", PingRequest {}),
        context("r-3", None),
        Box::new(rejected.clone()),
    );
    assert_eq!(result, Err(DispatchError::Closed));
    assert!(rejected.take().is_empty());
}

#[test]
fn cancellation_and_session_end_reach_the_dispatcher() {
    let server = TestCore::new(StartupMode::Full, 4);
    let session = SessionId::new("s-1").unwrap();
    server
        .core
        .cancel(session.clone(), RequestId::new("r-1").unwrap());
    server.core.close_session(session.clone());
    assert!(matches!(
        server.inbox.try_recv(),
        Ok(CoreMessage::CancelRequest { session_id, request_id })
            if session_id == session && request_id.as_ref() == "r-1"
    ));
    assert!(matches!(
        server.inbox.try_recv(),
        Ok(CoreMessage::CloseSession(session_id)) if session_id == session
    ));
}

#[test]
fn jobs_report_progress_through_their_ticket() {
    let server = TestCore::new(StartupMode::Full, 4);
    let (replies, calls) = (Recorder::default(), Recorder::<JobCall>::default());
    let job_id = server.core.next_job_id();
    assert_ne!(job_id, server.core.next_job_id());
    let cancel = CancelToken::default();
    let ticket = JobTicket {
        job_id: job_id.clone(),
        cancel: cancel.clone(),
        sink: Arc::new(calls.clone()),
    };
    server
        .core
        .dispatch(
            wire_request::<IndexRebuildPrimitive>("r-1", IndexRebuildRequest {}),
            context("r-1", Some(ticket)),
            Box::new(replies.clone()),
        )
        .unwrap();

    let mut request = server.next_request();
    let ticket = request.context.job.take().unwrap();
    ticket.sink.running();
    let accepted = Accepted {
        job_id: ticket.job_id.clone(),
    };
    request.complete(Reply::success(codec::encode_value(&accepted).unwrap()));
    ticket.sink.progress(JobProgress::default());
    cancel.cancel();
    assert!(ticket.cancel.is_cancelled());
    ticket.sink.finish(JobOutcome::Cancelled);

    let reply = replies.take().remove(0).into_data().unwrap();
    assert_eq!(
        codec::decode_value::<Accepted>(&reply).unwrap().job_id,
        job_id
    );
    assert_eq!(
        calls.take(),
        [
            JobCall::Running,
            JobCall::Progress(JobProgress::default()),
            JobCall::Finish(JobOutcome::Cancelled),
        ]
    );
    let failed = JobOutcome::Failed(
        runtime_error::<Value>(errors::TIMEOUT, None)
            .error()
            .unwrap()
            .clone(),
    );
    assert_ne!(failed, JobOutcome::Succeeded(Value::Null));
    fn is_job_primitive<P: JobPrimitive>() {}
    is_job_primitive::<IndexRebuildPrimitive>();
}

#[test]
fn starting_attaches_one_event_sink() {
    let server = TestCore::new(StartupMode::Full, 4);
    assert_eq!(server.core.limits().max_results, 1000);
    let (_handle, _client) = start(server.core.clone()).unwrap();
    let Ok(CoreMessage::AttachEvents(sink)) = server.inbox.try_recv() else {
        panic!("expected an event sink");
    };
    let event = ServerEvent {
        topic: "index.updated".parse().unwrap(),
        scope: EventScope::Workspace,
        payload: Value::Null,
    };
    sink.publish(event.clone());
    assert!(matches!(server.inbox.try_recv(), Err(TryRecvError::Empty)));

    let events = Recorder::default();
    let sink: Box<dyn EventSink> = Box::new(events.clone());
    sink.publish(event.clone());
    assert_eq!(events.take(), [event]);

    let TestCore { core, inbox } = TestCore::new(StartupMode::Full, 1);
    drop(inbox);
    let report = start(core).err().unwrap();
    assert_eq!(report.primary().code(), errors::SESSION_CLOSED);
}

#[test]
fn requests_are_refused_before_the_handshake() {
    let server = TestCore::new(StartupMode::Full, 4);
    let (_handle, mut client) = start(server.core.clone()).unwrap();
    let is_refused = |error: ClientError| match error {
        ClientError::Protocol(info) => info.code == errors::HANDSHAKE_REQUIRED,
        _ => false,
    };
    let meta = RequestMeta::default;
    let sent = client.request::<PingPrimitive>(PingRequest {}, meta());
    assert!(is_refused(sent.unwrap_err()));
    let waited = client.request_wait::<WorkspaceStatusPrimitive>(
        WorkspaceStatusRequest {},
        meta(),
        Duration::from_secs(60),
    );
    assert!(is_refused(waited.unwrap_err()));
    assert!(is_refused(
        client
            .subscribe(vec![EventScope::Workspace], None)
            .unwrap_err()
    ));
    assert!(is_refused(
        client.unsubscribe("e-1".parse().unwrap()).unwrap_err()
    ));
    assert!(is_refused(
        client.cancel("r-1".parse().unwrap()).unwrap_err()
    ));
    assert!(is_refused(
        client.job_status("j-1".parse().unwrap()).unwrap_err()
    ));
    assert!(is_refused(
        client.job_cancel("j-1".parse().unwrap()).unwrap_err()
    ));
    assert!(client.poll(Duration::from_millis(1)).unwrap().is_none());

    server.inbox.try_recv().unwrap();
    assert!(matches!(server.inbox.try_recv(), Err(TryRecvError::Empty)));
}

#[test]
fn draining_wakes_the_client_and_ends_the_session() {
    let server = TestCore::new(StartupMode::Full, 4);
    let (handle, mut client) = start(server.core.clone()).unwrap();
    let waiting = thread::spawn(move || {
        let message = client.poll(Duration::from_secs(60));
        (client, message)
    });
    handle.begin_drain();
    handle.begin_drain();
    let (mut client, message) = waiting.join().unwrap();
    let Ok(Some(ServerMessage::Closed {
        reason: Some(reason),
    })) = message
    else {
        panic!("expected the end of the session");
    };
    assert_eq!(reason.code, errors::SESSION_CLOSED);
    assert!(matches!(
        client.poll(Duration::ZERO),
        Err(ClientError::Disconnected)
    ));
    handle.stop(Instant::now()).unwrap();
    client.close().unwrap();
}

#[test]
fn session_errors_map_to_their_wire_codes() {
    let reply = runtime_error::<Value>(errors::OVERLOADED, None);
    assert!(reply.error().unwrap().retryable);
    let malformed = ProtocolError::InvalidMessage {
        message: "bad".to_owned(),
    };
    assert_eq!(
        error_code(&protocol_error(malformed)),
        "protocol.invalid_message"
    );
    let primitive = || PrimitiveId::new("document.view").unwrap();
    let unknown = PolicyError::UnknownPrimitive { id: primitive() };
    assert_eq!(
        error_code(&policy_error(unknown)),
        "protocol.unsupported_primitive"
    );
    let denied = PolicyError::OwnershipDenied {
        primitive: WorkspaceStatusPrimitive::descriptor().id.clone(),
    };
    assert_eq!(error_code(&policy_error(denied)), "permission.denied");
}
