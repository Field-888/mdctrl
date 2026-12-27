//! Contract between the transport and the dispatcher, driven through the in-memory core.

use std::sync::Arc;
use std::sync::mpsc::TryRecvError;
use std::thread;
use std::time::{Duration, Instant};

use mdctrl_protocol::domain::index::{
    IndexRebuildPrimitive, IndexRebuildRequest, IndexUpdatePrimitive, IndexUpdateRequest,
};
use mdctrl_protocol::domain::workspace::{WorkspaceStatusPrimitive, WorkspaceStatusRequest};
use mdctrl_protocol::domain::{document, history, index, workspace};
use mdctrl_protocol::runtime::{
    Accepted, CancelPrimitive, CancelRequest, CancelResult, CatalogPrimitive, CatalogRequest,
    ClientInfo, ColorDepth, Hello, ImageProtocol, JobCancelPrimitive, JobCancelRequest, JobInfo,
    JobProgress, JobState, JobStatusPrimitive, JobStatusRequest, PingPrimitive, PingRequest,
    ResyncRequired, RuntimeLimits, StatusPrimitive, StatusRequest, Subscribe, SubscribePrimitive,
    TerminalProfile, ThemeMode, Unsubscribe, UnsubscribePrimitive, Welcome, WorkspaceInfo, errors,
    topics,
};
use mdctrl_protocol::{
    ByteSize, CapabilityId, ClientKind, DocumentPath, EventScope, EventTopic, JobId, JobPrimitive,
    Primitive, PrimitiveId, Principal, ProtocolError, ProtocolVersion, Reply, RequestId,
    RequestMeta, SessionId, Value, ViewGeneration, Warning, WireEvent, WireResponse,
    WireSchemaVersion, WorkspaceId, WorkspaceSchemaVersion, codec,
};

use super::error::{error_info, policy_error, protocol_error, runtime_error};
use super::*;
use crate::assembly::{StartupMode, build_catalog};
use crate::dispatch::testing::{JobCall, Recorder, TestCore, context, wire_request};
use crate::dispatch::{
    CancelToken, CoreMessage, CoreSetup, EventSink, JobOutcome, JobTicket, RequestMessage,
    ServerCore, ServerEvent,
};
use crate::policy::PolicyError;
use crate::util::IdSource;

fn hello() -> Hello {
    Hello {
        protocol: ProtocolVersion::CURRENT,
        wire_schema_version: WireSchemaVersion::CURRENT,
        client: ClientInfo {
            kind: ClientKind::Test,
            name: "test".to_owned(),
            version: "0.1".to_owned(),
        },
        required_primitives: Vec::new(),
        optional_primitives: Vec::new(),
        required_server_capabilities: Vec::new(),
        optional_server_capabilities: Vec::new(),
        client_capabilities: Vec::new(),
        terminal: TerminalProfile {
            width: 80,
            height: 24,
            cell_width_px: None,
            cell_height_px: None,
            color_depth: ColorDepth::TrueColor,
            image_protocol: ImageProtocol::None,
            theme_mode: ThemeMode::Dark,
        },
    }
}

fn limits(max_inflight_requests: u32, max_event_queue: u32) -> RuntimeLimits {
    RuntimeLimits {
        max_message_bytes: ByteSize(1024 * 1024),
        max_inflight_requests,
        max_event_queue,
        max_results: 1000,
        max_view_lines: 500,
    }
}

fn server_with_limits(limits: RuntimeLimits, capacity: usize) -> TestCore {
    let (core, inbox) = ServerCore::new(CoreSetup {
        catalog: build_catalog(StartupMode::Full).unwrap(),
        workspace: WorkspaceInfo {
            workspace_id: WorkspaceId::new("w-test").unwrap(),
            schema_version: WorkspaceSchemaVersion(1),
            display_name: "test".to_owned(),
        },
        limits,
        ids: Arc::new(IdSource::default()),
        capacity,
    });
    TestCore { core, inbox }
}

fn start_ready(
    server: &TestCore,
) -> (TransportHandle, EmbeddedClient, Box<dyn EventSink>, Welcome) {
    let (handle, mut client) = start(server.core.clone()).unwrap();
    let Ok(CoreMessage::AttachEvents(sink)) = server.inbox.try_recv() else {
        panic!("expected an event sink");
    };
    let welcome = client.hello(hello()).unwrap();
    (handle, client, sink, welcome)
}

fn wait_request(server: &TestCore) -> RequestMessage {
    let Ok(CoreMessage::Request(request)) = server.inbox.recv_timeout(Duration::from_secs(1))
    else {
        panic!("expected a queued request");
    };
    request
}

fn next_response(client: &mut EmbeddedClient) -> WireResponse {
    match client.poll(Duration::from_secs(1)).unwrap() {
        Some(ServerMessage::Response(response)) => response,
        other => panic!("expected a response, got {other:?}"),
    }
}

fn next_event(client: &mut EmbeddedClient) -> WireEvent {
    match client.poll(Duration::from_secs(1)).unwrap() {
        Some(ServerMessage::Event(event)) => event,
        other => panic!("expected an event, got {other:?}"),
    }
}

fn expect_protocol<T: std::fmt::Debug>(result: Result<T, ClientError>, code: &str) {
    match result {
        Err(ClientError::Protocol(info)) => assert_eq!(info.code.as_ref(), code),
        other => panic!("expected protocol error {code}, got {other:?}"),
    }
}

fn publish(sink: &dyn EventSink, topic: EventTopic, scope: EventScope, payload: Value) {
    sink.publish(ServerEvent {
        topic,
        scope,
        payload,
    });
}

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
fn draining_announces_closing_and_stop_disconnects() {
    let server = TestCore::new(StartupMode::Full, 16);
    let (handle, mut client, _sink, _welcome) = start_ready(&server);
    let _subscription = client.subscribe(vec![EventScope::Session], None).unwrap();
    handle.begin_drain();
    handle.begin_drain();
    let event = next_event(&mut client);
    assert_eq!(event.topic, topics::SESSION_CLOSING);
    assert_eq!(event.scope, EventScope::Session);
    expect_protocol(
        client.request::<PingPrimitive>(PingRequest {}, RequestMeta::default()),
        "runtime.session_closed",
    );
    handle.stop(Instant::now()).unwrap();
    assert!(matches!(
        client.poll(Duration::ZERO),
        Err(ClientError::Disconnected)
    ));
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

#[test]
fn handshake_returns_welcome_and_control_primitives() {
    let server = TestCore::new(StartupMode::Full, 16);
    let (_handle, mut client, _sink, welcome) = start_ready(&server);
    assert_eq!(welcome.protocol, ProtocolVersion::CURRENT);
    assert_eq!(welcome.wire_schema_version, WireSchemaVersion::CURRENT);
    assert_eq!(welcome.workspace, server.core.workspace_info());
    assert_eq!(welcome.principal, Principal::User);
    assert_eq!(welcome.server.name, "mdctrl");
    assert_eq!(welcome.server.version, env!("CARGO_PKG_VERSION"));
    assert_eq!(welcome.limits, server.core.limits());
    assert!(welcome.server_capabilities.is_empty());
    assert!(welcome.client_capabilities.is_empty());
    let expected: Vec<_> = server
        .core
        .catalog()
        .descriptors()
        .map(|descriptor| descriptor.id.clone())
        .collect();
    assert_eq!(welcome.primitives, expected);
    assert_eq!(welcome.primitives.len(), 21);

    let catalog = client
        .request_wait::<CatalogPrimitive>(
            CatalogRequest {},
            RequestMeta::default(),
            Duration::from_secs(1),
        )
        .unwrap()
        .into_data()
        .unwrap();
    let ids: Vec<_> = catalog
        .primitives
        .iter()
        .map(|descriptor| descriptor.id.clone())
        .collect();
    assert_eq!(ids, welcome.primitives);
    assert!(catalog.server_capabilities.is_empty());

    let status = client
        .request_wait::<StatusPrimitive>(
            StatusRequest {},
            RequestMeta::default(),
            Duration::from_secs(1),
        )
        .unwrap()
        .into_data()
        .unwrap();
    assert_eq!(status.protocol_version, ProtocolVersion::CURRENT);
    assert_eq!(status.server, welcome.server);
    assert_eq!(status.session_count, 1);
    assert_eq!(status.limits, welcome.limits);
    assert_eq!(status.server_capabilities, welcome.server_capabilities);

    let pong = client
        .request_wait::<PingPrimitive>(
            PingRequest {},
            RequestMeta::default(),
            Duration::from_secs(1),
        )
        .unwrap()
        .into_data()
        .unwrap();
    let millis = pong.server_time.unix_millis().unwrap();
    let now = i64::try_from(
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_millis(),
    )
    .unwrap();
    assert!((now - millis).abs() < 60_000);
}

#[test]
fn inspect_mode_offers_only_its_own_catalog() {
    let server = TestCore::new(StartupMode::Inspect, 16);
    let (_handle, mut client, _sink, welcome) = start_ready(&server);
    assert_eq!(welcome.primitives.len(), 11);
    let catalog = client
        .request_wait::<CatalogPrimitive>(
            CatalogRequest {},
            RequestMeta::default(),
            Duration::from_secs(1),
        )
        .unwrap()
        .into_data()
        .unwrap();
    let ids: Vec<_> = catalog
        .primitives
        .iter()
        .map(|descriptor| descriptor.id.clone())
        .collect();
    assert_eq!(ids, welcome.primitives);

    let refused = client
        .request_wait::<IndexRebuildPrimitive>(
            IndexRebuildRequest {},
            RequestMeta::default(),
            Duration::from_secs(1),
        )
        .unwrap();
    assert_eq!(refused.error().unwrap().code, errors::UNSUPPORTED_PRIMITIVE);

    let server = TestCore::new(StartupMode::Inspect, 16);
    let (_handle, mut client) = start(server.core.clone()).unwrap();
    let mut hello = hello();
    hello.required_primitives = vec![PrimitiveId::new("document.view").unwrap()];
    expect_protocol(client.hello(hello), "protocol.unsupported_primitive");
    assert!(matches!(
        client.poll(Duration::ZERO),
        Err(ClientError::Disconnected)
    ));
}

#[test]
fn handshake_rejects_incompatible_or_duplicate_hello() {
    let server = TestCore::new(StartupMode::Full, 16);
    let (_handle, mut client) = start(server.core.clone()).unwrap();
    let mut bad = hello();
    bad.protocol = ProtocolVersion {
        major: ProtocolVersion::CURRENT.major + 1,
        minor: ProtocolVersion::CURRENT.minor,
    };
    expect_protocol(client.hello(bad), "protocol.version_mismatch");
    assert!(matches!(
        client.poll(Duration::ZERO),
        Err(ClientError::Disconnected)
    ));

    let server = TestCore::new(StartupMode::Full, 16);
    let (_handle, mut client) = start(server.core.clone()).unwrap();
    let mut bad = hello();
    bad.wire_schema_version = WireSchemaVersion(WireSchemaVersion::CURRENT.0 + 1);
    expect_protocol(client.hello(bad), "protocol.version_mismatch");

    let server = TestCore::new(StartupMode::Full, 16);
    let (_handle, mut client) = start(server.core.clone()).unwrap();
    let mut bad = hello();
    bad.required_server_capabilities = vec![CapabilityId::new("workspace.read").unwrap()];
    expect_protocol(client.hello(bad), "protocol.unsupported_capability");

    let server = TestCore::new(StartupMode::Full, 16);
    let (_handle, mut client) = start(server.core.clone()).unwrap();
    let mut bad = hello();
    bad.required_primitives = vec![
        PrimitiveId::new("workspace.status").unwrap(),
        PrimitiveId::new("workspace.status").unwrap(),
    ];
    expect_protocol(client.hello(bad), "protocol.invalid_message");

    let server = TestCore::new(StartupMode::Full, 16);
    let (_handle, mut client) = start(server.core.clone()).unwrap();
    let mut hello = hello();
    hello.optional_primitives = vec![PrimitiveId::new("document.view").unwrap()];
    hello.optional_server_capabilities = vec![CapabilityId::new("workspace.read").unwrap()];
    assert!(client.hello(hello).is_ok());

    expect_protocol(client.hello(self::hello()), "protocol.invalid_message");
    assert!(
        client
            .request_wait::<PingPrimitive>(
                PingRequest {},
                RequestMeta::default(),
                Duration::from_secs(1),
            )
            .unwrap()
            .is_ok()
    );

    let server = TestCore::new(StartupMode::Full, 16);
    let (_handle, mut client) = start(server.core.clone()).unwrap();
    let mut hello = self::hello();
    hello.protocol.minor = ProtocolVersion::CURRENT.minor.saturating_sub(1);
    let welcome = client.hello(hello).unwrap();
    assert_eq!(welcome.protocol.major, ProtocolVersion::CURRENT.major);
    assert_eq!(
        welcome.protocol.minor,
        ProtocolVersion::CURRENT.minor.saturating_sub(1)
    );
}

#[test]
fn requests_correlate_ids_and_echo_generation_and_warnings() {
    let server = TestCore::new(StartupMode::Full, 16);
    let (_handle, mut client, _sink, _welcome) = start_ready(&server);
    let first = client
        .request::<WorkspaceStatusPrimitive>(
            WorkspaceStatusRequest {},
            RequestMeta {
                generation: Some(ViewGeneration(7)),
                ..RequestMeta::default()
            },
        )
        .unwrap();
    let second = client
        .request::<WorkspaceStatusPrimitive>(WorkspaceStatusRequest {}, RequestMeta::default())
        .unwrap();
    let request_one = server.next_request();
    let request_two = server.next_request();
    assert_eq!(request_one.request.id, first);
    assert_eq!(request_two.request.id, second);
    assert_eq!(request_one.context.request_id, first);
    let warning = Warning {
        code: history::warnings::LAGGED,
        message: "history is behind".to_owned(),
        details: None,
    };
    request_two.complete(Reply::success(Value::Bool(true)).with_warnings(vec![warning.clone()]));
    request_one
        .complete(Reply::failure(error_info(errors::TIMEOUT)).with_warnings(vec![warning.clone()]));

    let response_two = next_response(&mut client);
    assert_eq!(response_two.id, second);
    assert_eq!(
        response_two.primitive,
        WorkspaceStatusPrimitive::descriptor().id
    );
    assert!(response_two.reply.is_ok());
    assert_eq!(
        response_two.reply.warnings(),
        std::slice::from_ref(&warning)
    );
    assert_eq!(response_two.meta.and_then(|meta| meta.generation), None);

    let response_one = next_response(&mut client);
    assert_eq!(response_one.id, first);
    assert_eq!(
        response_one.meta.and_then(|meta| meta.generation),
        Some(ViewGeneration(7))
    );
    assert_eq!(response_one.reply.error().unwrap().code, errors::TIMEOUT);
    assert_eq!(
        response_one.reply.warnings(),
        std::slice::from_ref(&warning)
    );
}

#[test]
fn request_slots_cover_controls_and_release_after_poll() {
    let server = server_with_limits(limits(4, 16), 16);
    let (_handle, mut client, _sink, _welcome) = start_ready(&server);
    let service_one = client
        .request::<WorkspaceStatusPrimitive>(WorkspaceStatusRequest {}, RequestMeta::default())
        .unwrap();
    let service_two = client
        .request::<WorkspaceStatusPrimitive>(WorkspaceStatusRequest {}, RequestMeta::default())
        .unwrap();
    let ping_one = client
        .request::<PingPrimitive>(PingRequest {}, RequestMeta::default())
        .unwrap();
    let ping_two = client
        .request::<PingPrimitive>(PingRequest {}, RequestMeta::default())
        .unwrap();
    expect_protocol(
        client.request::<PingPrimitive>(PingRequest {}, RequestMeta::default()),
        "runtime.overloaded",
    );
    let first_response = next_response(&mut client);
    assert_eq!(first_response.id, ping_one);
    let ping_three = client
        .request::<PingPrimitive>(PingRequest {}, RequestMeta::default())
        .unwrap();

    let request_one = server.next_request();
    let request_two = server.next_request();
    request_one.complete(Reply::success(Value::Bool(true)));
    request_two.complete(Reply::success(Value::Bool(true)));
    let mut seen = vec![first_response.id];
    while seen.len() < 5 {
        seen.push(next_response(&mut client).id);
    }
    for id in [
        &service_one,
        &service_two,
        &ping_one,
        &ping_two,
        &ping_three,
    ] {
        assert!(seen.contains(id), "missing response for {id}");
    }
    let ping_four = client
        .request::<PingPrimitive>(PingRequest {}, RequestMeta::default())
        .unwrap();
    assert_eq!(next_response(&mut client).id, ping_four);
}

#[test]
fn cancel_only_accepts_dispatched_requests() {
    let server = TestCore::new(StartupMode::Full, 16);
    let (_handle, mut client, _sink, welcome) = start_ready(&server);
    let id = client
        .request::<WorkspaceStatusPrimitive>(WorkspaceStatusRequest {}, RequestMeta::default())
        .unwrap();
    let request = server.next_request();
    client.cancel(id.clone()).unwrap();
    let Ok(CoreMessage::CancelRequest {
        session_id,
        request_id,
    }) = server.inbox.try_recv()
    else {
        panic!("expected a cancel message");
    };
    assert_eq!(session_id, welcome.session_id);
    assert_eq!(request_id, id);
    request.complete(Reply::failure(error_info(errors::CANCELLED)));
    let response = next_response(&mut client);
    assert_eq!(response.id, id);
    assert_eq!(response.reply.error().unwrap().code, errors::CANCELLED);
    expect_protocol(client.cancel(id.clone()), "runtime.request_not_found");
    expect_protocol(
        client.cancel("r-999".parse().unwrap()),
        "runtime.request_not_found",
    );

    let arrived = client
        .request::<WorkspaceStatusPrimitive>(WorkspaceStatusRequest {}, RequestMeta::default())
        .unwrap();
    let request = server.next_request();
    request.complete(Reply::success(Value::Bool(true)));
    expect_protocol(client.cancel(arrived.clone()), "runtime.request_not_found");
    assert_eq!(next_response(&mut client).id, arrived);
    expect_protocol(client.cancel(arrived), "runtime.request_not_found");
}

#[test]
fn idempotency_keys_reuse_results_and_retry_retryable_failures() {
    let server = TestCore::new(StartupMode::Full, 16);
    let (_handle, mut client, _sink, _welcome) = start_ready(&server);
    let meta = RequestMeta {
        idempotency_key: Some("op-1".to_owned()),
        ..RequestMeta::default()
    };
    let first = client
        .request::<WorkspaceStatusPrimitive>(WorkspaceStatusRequest {}, meta.clone())
        .unwrap();
    let request = server.next_request();
    let duplicate = client
        .request::<WorkspaceStatusPrimitive>(WorkspaceStatusRequest {}, meta.clone())
        .unwrap();
    let response = next_response(&mut client);
    assert_eq!(response.id, duplicate);
    assert_eq!(
        response.reply.error().unwrap().code,
        errors::REQUEST_IN_PROGRESS
    );
    request.complete(Reply::success(Value::String("done".to_owned())));
    let response = next_response(&mut client);
    assert_eq!(response.id, first);
    assert_eq!(
        response.reply.data(),
        Some(&Value::String("done".to_owned()))
    );
    assert!(matches!(server.inbox.try_recv(), Err(TryRecvError::Empty)));

    let repeated = client
        .request::<WorkspaceStatusPrimitive>(WorkspaceStatusRequest {}, meta)
        .unwrap();
    let response = next_response(&mut client);
    assert_eq!(response.id, repeated);
    assert_eq!(
        response.reply.data(),
        Some(&Value::String("done".to_owned()))
    );
    assert!(matches!(server.inbox.try_recv(), Err(TryRecvError::Empty)));

    let retry_meta = RequestMeta {
        idempotency_key: Some("op-2".to_owned()),
        ..RequestMeta::default()
    };
    let failed = client
        .request::<WorkspaceStatusPrimitive>(WorkspaceStatusRequest {}, retry_meta.clone())
        .unwrap();
    let request = server.next_request();
    request.complete(Reply::failure(error_info(errors::OVERLOADED)));
    let response = next_response(&mut client);
    assert_eq!(response.id, failed);
    assert!(response.reply.error().unwrap().retryable);

    let retried = client
        .request::<WorkspaceStatusPrimitive>(WorkspaceStatusRequest {}, retry_meta.clone())
        .unwrap();
    let request = server.next_request();
    assert_eq!(request.request.id, retried);
    request.complete(Reply::success(Value::Bool(true)));
    let response = next_response(&mut client);
    assert_eq!(response.id, retried);
    assert!(response.reply.is_ok());

    let cached = client
        .request::<WorkspaceStatusPrimitive>(WorkspaceStatusRequest {}, retry_meta)
        .unwrap();
    let response = next_response(&mut client);
    assert_eq!(response.id, cached);
    assert_eq!(response.reply.data(), Some(&Value::Bool(true)));
    assert!(matches!(server.inbox.try_recv(), Err(TryRecvError::Empty)));
}

#[test]
fn request_wait_keeps_complete_replies_and_reports_local_failures() {
    let server = TestCore::new(StartupMode::Full, 16);
    let (_handle, mut client, _sink, _welcome) = start_ready(&server);
    let warning = Warning {
        code: history::warnings::LAGGED,
        message: "history is behind".to_owned(),
        details: None,
    };
    let accepted = Accepted {
        job_id: JobId::new("job-7").unwrap(),
    };
    let worker = thread::spawn(move || {
        let result = client.request_wait::<IndexUpdatePrimitive>(
            mdctrl_protocol::domain::index::IndexUpdateRequest::default(),
            RequestMeta::default(),
            Duration::from_secs(2),
        );
        (client, result)
    });
    let request = wait_request(&server);
    request.complete(
        Reply::success(codec::encode_value(&accepted).unwrap())
            .with_warnings(vec![warning.clone()]),
    );
    let (mut client, result) = worker.join().unwrap();
    let reply = result.unwrap();
    assert_eq!(reply.warnings(), std::slice::from_ref(&warning));
    assert_eq!(reply.into_data(), Some(accepted));

    let worker = thread::spawn(move || {
        let result = client.request_wait::<IndexRebuildPrimitive>(
            IndexRebuildRequest {},
            RequestMeta::default(),
            Duration::from_secs(2),
        );
        (client, result)
    });
    let request = wait_request(&server);
    request.complete(Reply::failure(error_info(
        workspace::errors::PERMISSION_DENIED,
    )));
    let (mut client, result) = worker.join().unwrap();
    let reply = result.unwrap();
    assert_eq!(
        reply.error().unwrap().code,
        workspace::errors::PERMISSION_DENIED
    );

    let worker = thread::spawn(move || {
        let result = client.request_wait::<IndexUpdatePrimitive>(
            mdctrl_protocol::domain::index::IndexUpdateRequest::default(),
            RequestMeta::default(),
            Duration::from_secs(2),
        );
        (client, result)
    });
    let request = wait_request(&server);
    request.complete(Reply::failure(error_info(errors::TIMEOUT)));
    let (mut client, result) = worker.join().unwrap();
    let reply = result.unwrap();
    assert_eq!(reply.error().unwrap().code, errors::TIMEOUT);

    let worker = thread::spawn(move || {
        let result = client.request_wait::<WorkspaceStatusPrimitive>(
            WorkspaceStatusRequest {},
            RequestMeta::default(),
            Duration::from_millis(30),
        );
        (client, result)
    });
    let request = wait_request(&server);
    let (mut client, result) = worker.join().unwrap();
    assert!(matches!(result, Err(ClientError::Timeout)));
    let Ok(CoreMessage::CancelRequest {
        request_id,
        session_id: _,
    }) = server.inbox.try_recv()
    else {
        panic!("expected a cancel message after the local timeout");
    };
    assert_eq!(request_id, request.context.request_id);
    request.complete(Reply::success(Value::Bool(true)));
    assert!(client.poll(Duration::from_millis(1)).unwrap().is_none());
    let id = client
        .request::<WorkspaceStatusPrimitive>(WorkspaceStatusRequest {}, RequestMeta::default())
        .unwrap();
    assert_eq!(server.next_request().request.id, id);

    let server = TestCore::new(StartupMode::Full, 16);
    let (_handle, mut client, sink, _welcome) = start_ready(&server);
    let worker = thread::spawn(move || {
        let result = client.request_wait::<WorkspaceStatusPrimitive>(
            WorkspaceStatusRequest {},
            RequestMeta::default(),
            Duration::from_secs(2),
        );
        (client, result)
    });
    let _request = wait_request(&server);
    drop(sink);
    let (_client, result) = worker.join().unwrap();
    assert!(matches!(result, Err(ClientError::Disconnected)));
}

#[test]
fn jobs_are_staged_before_acceptance_and_merge_state_changes() {
    let server = TestCore::new(StartupMode::Full, 16);
    let (_handle, mut client, _sink, _welcome) = start_ready(&server);
    let request_id = client
        .request::<IndexUpdatePrimitive>(IndexUpdateRequest::default(), RequestMeta::default())
        .unwrap();
    let mut request = server.next_request();
    let ticket = request.context.job.take().unwrap();
    let job_id = ticket.job_id.clone();
    expect_protocol(client.job_status(job_id.clone()), "runtime.job_not_found");
    let _subscription = client
        .subscribe(vec![EventScope::Job(job_id.clone())], None)
        .unwrap();
    ticket.sink.running();
    ticket.sink.progress(JobProgress {
        done: 2,
        total: Some(10),
        message: Some("half".to_owned()),
    });
    let accepted = Accepted {
        job_id: job_id.clone(),
    };
    request.complete(Reply::success(codec::encode_value(&accepted).unwrap()));
    let response = next_response(&mut client);
    assert_eq!(response.id, request_id);
    assert_eq!(
        codec::decode_response::<IndexUpdatePrimitive>(&response)
            .unwrap()
            .reply
            .into_data(),
        Some(accepted)
    );

    let event = next_event(&mut client);
    assert_eq!(event.topic, topics::JOB_QUEUED);
    assert_eq!(event.scope, EventScope::Job(job_id.clone()));
    let info: JobInfo = codec::decode_value(&event.payload).unwrap();
    assert_eq!(info.state, JobState::Queued);
    let event = next_event(&mut client);
    assert_eq!(event.topic, topics::JOB_PROGRESS);
    let info: JobInfo = codec::decode_value(&event.payload).unwrap();
    assert_eq!(info.state, JobState::Running);
    assert_eq!(info.progress.done, 2);

    let status = client.job_status(job_id.clone()).unwrap();
    assert_eq!(status.state, JobState::Running);
    assert_eq!(status.progress.done, 2);
    ticket.sink.progress(JobProgress {
        done: 1,
        ..JobProgress::default()
    });
    assert!(client.poll(Duration::ZERO).unwrap().is_none());

    let cancelling = client.job_cancel(job_id.clone()).unwrap();
    assert_eq!(cancelling.state, JobState::Cancelling);
    assert!(ticket.cancel.is_cancelled());
    let event = next_event(&mut client);
    assert_eq!(event.topic, topics::JOB_CANCELLING);
    let info: JobInfo = codec::decode_value(&event.payload).unwrap();
    assert_eq!(info.state, JobState::Cancelling);

    ticket.sink.finish(JobOutcome::Cancelled);
    let event = next_event(&mut client);
    assert_eq!(event.topic, topics::JOB_CANCELLED);
    let info: JobInfo = codec::decode_value(&event.payload).unwrap();
    assert_eq!(info.state, JobState::Cancelled);
    let status = client.job_status(job_id.clone()).unwrap();
    assert_eq!(status.state, JobState::Cancelled);
    let terminal = client.job_cancel(job_id).unwrap();
    assert_eq!(terminal.state, JobState::Cancelled);
    assert!(client.poll(Duration::ZERO).unwrap().is_none());
    expect_protocol(
        client.job_status("job-unknown".parse().unwrap()),
        "runtime.job_not_found",
    );
}

#[test]
fn jobs_finishing_before_acceptance_are_announced_after_the_reply() {
    let server = TestCore::new(StartupMode::Full, 16);
    let (_handle, mut client, _sink, _welcome) = start_ready(&server);
    let request_id = client
        .request::<IndexRebuildPrimitive>(IndexRebuildRequest {}, RequestMeta::default())
        .unwrap();
    let mut request = server.next_request();
    let ticket = request.context.job.take().unwrap();
    let job_id = ticket.job_id.clone();
    let _subscription = client
        .subscribe(vec![EventScope::Job(job_id.clone())], None)
        .unwrap();
    ticket.sink.running();
    ticket.sink.progress(JobProgress {
        done: 5,
        total: Some(5),
        message: None,
    });
    ticket
        .sink
        .finish(JobOutcome::Failed(error_info(errors::INTERNAL)));
    assert!(client.poll(Duration::ZERO).unwrap().is_none());
    let accepted = Accepted {
        job_id: job_id.clone(),
    };
    request.complete(Reply::success(codec::encode_value(&accepted).unwrap()));
    assert_eq!(next_response(&mut client).id, request_id);
    let queued = next_event(&mut client);
    assert_eq!(queued.topic, topics::JOB_QUEUED);
    let queued: JobInfo = codec::decode_value(&queued.payload).unwrap();
    assert_eq!(queued.state, JobState::Queued);
    let progress = next_event(&mut client);
    assert_eq!(progress.topic, topics::JOB_PROGRESS);
    let progress: JobInfo = codec::decode_value(&progress.payload).unwrap();
    assert_eq!(progress.state, JobState::Running);
    let failed = next_event(&mut client);
    assert_eq!(failed.topic, topics::JOB_FAILED);
    let failed: JobInfo = codec::decode_value(&failed.payload).unwrap();
    assert_eq!(failed.state, JobState::Failed);
    assert_eq!(failed.result, None);
    let status = client.job_status(job_id).unwrap();
    assert_eq!(status.state, JobState::Failed);
}

#[test]
fn succeeded_jobs_publish_completed_with_their_result() {
    let server = TestCore::new(StartupMode::Full, 16);
    let (_handle, mut client, _sink, _welcome) = start_ready(&server);
    let request_id = client
        .request::<IndexUpdatePrimitive>(IndexUpdateRequest::default(), RequestMeta::default())
        .unwrap();
    let mut request = server.next_request();
    let ticket = request.context.job.take().unwrap();
    let job_id = ticket.job_id.clone();
    let _subscription = client
        .subscribe(vec![EventScope::Job(job_id.clone())], None)
        .unwrap();
    let accepted = Accepted {
        job_id: job_id.clone(),
    };
    request.complete(Reply::success(codec::encode_value(&accepted).unwrap()));
    assert_eq!(next_response(&mut client).id, request_id);
    assert_eq!(next_event(&mut client).topic, topics::JOB_QUEUED);
    let result = Value::String("indexed".to_owned());
    ticket.sink.finish(JobOutcome::Succeeded(result.clone()));
    let completed = next_event(&mut client);
    assert_eq!(completed.topic, topics::JOB_COMPLETED);
    let info: JobInfo = codec::decode_value(&completed.payload).unwrap();
    assert_eq!(info.state, JobState::Succeeded);
    assert_eq!(info.result, Some(result.clone()));
    let status = client.job_status(job_id).unwrap();
    assert_eq!(status.state, JobState::Succeeded);
    assert_eq!(status.result, Some(result));
}

#[test]
fn rejected_job_requests_leave_no_job_record() {
    let server = TestCore::new(StartupMode::Full, 16);
    let (_handle, mut client, _sink, _welcome) = start_ready(&server);
    let request_id = client
        .request::<IndexRebuildPrimitive>(IndexRebuildRequest {}, RequestMeta::default())
        .unwrap();
    let request = server.next_request();
    let job_id = request
        .context
        .job
        .as_ref()
        .map(|ticket| ticket.job_id.clone())
        .unwrap();
    request.complete(Reply::failure(error_info(index::errors::BUSY)));
    let response = next_response(&mut client);
    assert_eq!(response.id, request_id);
    assert_eq!(response.reply.error().unwrap().code, index::errors::BUSY);
    expect_protocol(client.job_status(job_id), "runtime.job_not_found");
}

#[test]
fn subscriptions_filter_scopes_topics_and_unsubscribe_independently() {
    let server = TestCore::new(StartupMode::Full, 16);
    let (_handle, mut client, sink, _welcome) = start_ready(&server);
    let config_sub = client
        .subscribe(
            vec![EventScope::Workspace],
            Some(vec![workspace::topics::CONFIG_CHANGED.clone()]),
        )
        .unwrap();
    let all_sub = client.subscribe(vec![EventScope::Workspace], None).unwrap();

    publish(
        &*sink,
        workspace::topics::SCAN_UPDATED,
        EventScope::Workspace,
        Value::String("scan".to_owned()),
    );
    assert_eq!(
        next_event(&mut client).topic,
        workspace::topics::SCAN_UPDATED
    );
    assert!(client.poll(Duration::ZERO).unwrap().is_none());

    publish(
        &*sink,
        workspace::topics::CONFIG_CHANGED,
        EventScope::Workspace,
        Value::String("config".to_owned()),
    );
    assert_eq!(
        next_event(&mut client).topic,
        workspace::topics::CONFIG_CHANGED
    );
    assert!(client.poll(Duration::ZERO).unwrap().is_none());

    client.unsubscribe(config_sub.clone()).unwrap();
    publish(
        &*sink,
        workspace::topics::CONFIG_CHANGED,
        EventScope::Workspace,
        Value::String("still".to_owned()),
    );
    assert_eq!(
        next_event(&mut client).payload,
        Value::String("still".to_owned())
    );
    client.unsubscribe(all_sub).unwrap();
    publish(
        &*sink,
        workspace::topics::CONFIG_CHANGED,
        EventScope::Workspace,
        Value::String("dropped".to_owned()),
    );
    assert!(client.poll(Duration::ZERO).unwrap().is_none());
    expect_protocol(
        client.unsubscribe(config_sub),
        "runtime.subscription_not_found",
    );
    expect_protocol(
        client.unsubscribe("sub-unknown".parse().unwrap()),
        "runtime.subscription_not_found",
    );
}

#[test]
fn events_merge_by_topic_and_scope_without_reordering_other_events() {
    let server = TestCore::new(StartupMode::Full, 16);
    let (_handle, mut client, sink, _welcome) = start_ready(&server);
    let path_a = "docs/a.md".parse::<DocumentPath>().unwrap();
    let path_b = "docs/b.md".parse::<DocumentPath>().unwrap();
    let job_one = JobId::new("job-1").unwrap();
    let job_two = JobId::new("job-2").unwrap();
    let scopes = vec![
        EventScope::Document(path_a.clone()),
        EventScope::Document(path_b.clone()),
        EventScope::Workspace,
        EventScope::Job(job_one.clone()),
        EventScope::Job(job_two.clone()),
    ];
    let _subscription = client.subscribe(scopes, None).unwrap();

    publish(
        &*sink,
        document::topics::CHANGED,
        EventScope::Document(path_a.clone()),
        Value::String("old".to_owned()),
    );
    publish(
        &*sink,
        document::topics::CHANGED,
        EventScope::Document(path_a.clone()),
        Value::String("new".to_owned()),
    );
    publish(
        &*sink,
        document::topics::CHANGED,
        EventScope::Document(path_b.clone()),
        Value::String("b".to_owned()),
    );
    let first = next_event(&mut client);
    assert_eq!(first.payload, Value::String("new".to_owned()));
    let second = next_event(&mut client);
    assert_eq!(second.payload, Value::String("b".to_owned()));

    publish(
        &*sink,
        workspace::topics::SCAN_UPDATED,
        EventScope::Workspace,
        Value::String("scan-1".to_owned()),
    );
    publish(
        &*sink,
        workspace::topics::SCAN_UPDATED,
        EventScope::Workspace,
        Value::String("scan-2".to_owned()),
    );
    assert_eq!(
        next_event(&mut client).payload,
        Value::String("scan-2".to_owned())
    );
    publish(
        &*sink,
        index::topics::UPDATED,
        EventScope::Workspace,
        Value::String("index-1".to_owned()),
    );
    publish(
        &*sink,
        index::topics::UPDATED,
        EventScope::Workspace,
        Value::String("index-2".to_owned()),
    );
    assert_eq!(
        next_event(&mut client).payload,
        Value::String("index-2".to_owned())
    );

    publish(
        &*sink,
        workspace::topics::CONFIG_CHANGED,
        EventScope::Workspace,
        Value::String("config-1".to_owned()),
    );
    publish(
        &*sink,
        workspace::topics::CONFIG_CHANGED,
        EventScope::Workspace,
        Value::String("config-2".to_owned()),
    );
    assert_eq!(
        next_event(&mut client).payload,
        Value::String("config-1".to_owned())
    );
    assert_eq!(
        next_event(&mut client).payload,
        Value::String("config-2".to_owned())
    );

    publish(
        &*sink,
        topics::JOB_PROGRESS,
        EventScope::Job(job_one.clone()),
        Value::String("progress-1".to_owned()),
    );
    publish(
        &*sink,
        topics::JOB_PROGRESS,
        EventScope::Job(job_one.clone()),
        Value::String("progress-2".to_owned()),
    );
    assert_eq!(
        next_event(&mut client).payload,
        Value::String("progress-2".to_owned())
    );
    publish(
        &*sink,
        topics::JOB_PROGRESS,
        EventScope::Job(job_one),
        Value::String("progress-3".to_owned()),
    );
    publish(
        &*sink,
        topics::JOB_PROGRESS,
        EventScope::Job(job_two),
        Value::String("other-job".to_owned()),
    );
    assert_eq!(
        next_event(&mut client).payload,
        Value::String("progress-3".to_owned())
    );
    assert_eq!(
        next_event(&mut client).payload,
        Value::String("other-job".to_owned())
    );
    assert!(client.poll(Duration::ZERO).unwrap().is_none());
}

#[test]
fn event_queue_overflow_resyncs_once_and_keeps_closing() {
    let server = server_with_limits(limits(64, 8), 16);
    let (handle, mut client, sink, _welcome) = start_ready(&server);
    let job_scope = EventScope::Job(JobId::new("job-9").unwrap());
    let paths: Vec<DocumentPath> = (0..10)
        .map(|index| format!("docs/{index}.md").parse::<DocumentPath>().unwrap())
        .collect();
    let mut scopes = vec![EventScope::Session, job_scope.clone()];
    scopes.extend(paths.iter().cloned().map(EventScope::Document));
    let _subscription = client.subscribe(scopes, None).unwrap();

    publish(
        &*sink,
        topics::JOB_COMPLETED,
        job_scope.clone(),
        Value::String("job".to_owned()),
    );
    for (index, path) in paths.iter().enumerate() {
        publish(
            &*sink,
            document::topics::CHANGED,
            EventScope::Document(path.clone()),
            Value::String(format!("doc-{index}")),
        );
    }
    handle.begin_drain();

    let resync = next_event(&mut client);
    assert_eq!(resync.topic, topics::RESYNC_REQUIRED);
    assert_eq!(resync.scope, EventScope::Session);
    let resync: ResyncRequired = codec::decode_value(&resync.payload).unwrap();
    assert_eq!(resync.scopes.len(), 9);
    assert!(resync.scopes.contains(&job_scope));
    for path in &paths[..8] {
        assert!(resync.scopes.contains(&EventScope::Document(path.clone())));
    }
    assert!(
        !resync
            .scopes
            .contains(&EventScope::Document(paths[8].clone()))
    );
    let first_after = next_event(&mut client);
    assert_eq!(first_after.payload, Value::String("doc-8".to_owned()));
    let second_after = next_event(&mut client);
    assert_eq!(second_after.payload, Value::String("doc-9".to_owned()));
    let closing = next_event(&mut client);
    assert_eq!(closing.topic, topics::SESSION_CLOSING);
    assert_eq!(closing.scope, EventScope::Session);
    assert!(client.poll(Duration::ZERO).unwrap().is_none());

    handle.stop(Instant::now()).unwrap();
    assert!(matches!(
        client.poll(Duration::ZERO),
        Err(ClientError::Disconnected)
    ));
}

#[test]
fn in_flight_replies_arrive_before_the_closing_marker_and_new_requests_fail() {
    let server = TestCore::new(StartupMode::Full, 16);
    let (handle, mut client, _sink, _welcome) = start_ready(&server);
    let _subscription = client.subscribe(vec![EventScope::Session], None).unwrap();
    let request_id = client
        .request::<WorkspaceStatusPrimitive>(WorkspaceStatusRequest {}, RequestMeta::default())
        .unwrap();
    let request = server.next_request();
    handle.begin_drain();
    expect_protocol(
        client.request::<PingPrimitive>(PingRequest {}, RequestMeta::default()),
        "runtime.session_closed",
    );
    request.complete(Reply::success(Value::Bool(true)));
    let response = next_response(&mut client);
    assert_eq!(response.id, request_id);
    let closing = next_event(&mut client);
    assert_eq!(closing.topic, topics::SESSION_CLOSING);
    handle.stop(Instant::now()).unwrap();
    expect_protocol(
        client.request::<PingPrimitive>(PingRequest {}, RequestMeta::default()),
        "runtime.session_closed",
    );
    assert!(matches!(
        client.poll(Duration::ZERO),
        Err(ClientError::Disconnected)
    ));
}

#[test]
fn control_primitives_work_through_request_and_poll() {
    let server = TestCore::new(StartupMode::Full, 16);
    let (_handle, mut client, _sink, _welcome) = start_ready(&server);
    let ping_id = client
        .request::<PingPrimitive>(PingRequest {}, RequestMeta::default())
        .unwrap();
    let response = next_response(&mut client);
    assert_eq!(response.id, ping_id);
    assert!(response.reply.is_ok());

    let subscribed = client
        .request_wait::<SubscribePrimitive>(
            Subscribe {
                scopes: vec![EventScope::Workspace],
                topics: Some(vec![workspace::topics::CONFIG_CHANGED.clone()]),
            },
            RequestMeta::default(),
            Duration::from_secs(1),
        )
        .unwrap()
        .into_data()
        .unwrap();
    let unsubscribed = client
        .request_wait::<UnsubscribePrimitive>(
            Unsubscribe {
                subscription_id: subscribed.subscription_id.clone(),
            },
            RequestMeta::default(),
            Duration::from_secs(1),
        )
        .unwrap();
    assert!(unsubscribed.is_ok());
    let missing = client
        .request_wait::<UnsubscribePrimitive>(
            Unsubscribe {
                subscription_id: subscribed.subscription_id,
            },
            RequestMeta::default(),
            Duration::from_secs(1),
        )
        .unwrap();
    assert_eq!(
        missing.error().unwrap().code,
        errors::SUBSCRIPTION_NOT_FOUND
    );

    let target = client
        .request::<WorkspaceStatusPrimitive>(WorkspaceStatusRequest {}, RequestMeta::default())
        .unwrap();
    let target_request = server.next_request();
    let cancel_id = client
        .request::<CancelPrimitive>(
            CancelRequest {
                request_id: target.clone(),
            },
            RequestMeta::default(),
        )
        .unwrap();
    let response = next_response(&mut client);
    assert_eq!(response.id, cancel_id);
    assert_eq!(
        response.reply.data(),
        Some(
            &codec::encode_value(&CancelResult {
                request_id: target.clone(),
            })
            .unwrap()
        )
    );
    let Ok(CoreMessage::CancelRequest { request_id, .. }) = server.inbox.try_recv() else {
        panic!("expected a cancel message");
    };
    assert_eq!(request_id, target);
    target_request.complete(Reply::failure(error_info(errors::CANCELLED)));
    let response = next_response(&mut client);
    assert_eq!(response.id, target);
    assert_eq!(response.reply.error().unwrap().code, errors::CANCELLED);
}

#[test]
fn closing_client_cancels_jobs_and_notifies_the_core() {
    let server = TestCore::new(StartupMode::Full, 16);
    let (handle, mut client, sink, welcome) = start_ready(&server);
    let request_id = client
        .request::<IndexUpdatePrimitive>(IndexUpdateRequest::default(), RequestMeta::default())
        .unwrap();
    let mut request = server.next_request();
    assert_eq!(request.request.id, request_id);
    let ticket = request.context.job.take().unwrap();
    let accepted = Accepted {
        job_id: ticket.job_id.clone(),
    };
    request.complete(Reply::success(codec::encode_value(&accepted).unwrap()));
    assert_eq!(next_response(&mut client).id, request_id);

    drop(client);
    assert!(ticket.cancel.is_cancelled());
    let Ok(CoreMessage::CloseSession(session_id)) = server.inbox.try_recv() else {
        panic!("expected a close-session message");
    };
    assert_eq!(session_id, welcome.session_id);
    handle.stop(Instant::now()).unwrap();
    drop(sink);
}

#[test]
fn dropping_the_event_sink_reports_closed_and_then_disconnects() {
    let server = TestCore::new(StartupMode::Full, 16);
    let (handle, mut client, sink, _welcome) = start_ready(&server);
    drop(sink);
    let message = client
        .poll(Duration::from_secs(1))
        .unwrap()
        .expect("expected a closed message");
    let ServerMessage::Closed { reason } = message else {
        panic!("expected a closed message, got {message:?}");
    };
    assert!(reason.is_some());
    assert!(matches!(
        client.poll(Duration::ZERO),
        Err(ClientError::Disconnected)
    ));
    expect_protocol(
        client.request::<PingPrimitive>(PingRequest {}, RequestMeta::default()),
        "runtime.session_closed",
    );
    handle.stop(Instant::now()).unwrap();
}

#[test]
fn dropping_the_event_sink_while_draining_is_no_failure() {
    let server = TestCore::new(StartupMode::Full, 16);
    let (handle, mut client, sink, _welcome) = start_ready(&server);
    handle.begin_drain();
    drop(sink);
    assert!(client.poll(Duration::ZERO).unwrap().is_none());
    handle.stop(Instant::now()).unwrap();
    assert!(matches!(
        client.poll(Duration::ZERO),
        Err(ClientError::Disconnected)
    ));
}

#[test]
fn subscribe_rejects_empty_and_duplicate_filters() {
    let server = TestCore::new(StartupMode::Full, 16);
    let (_handle, mut client, _sink, _welcome) = start_ready(&server);
    expect_protocol(
        client.subscribe(Vec::new(), None),
        "protocol.invalid_message",
    );
    expect_protocol(
        client.subscribe(vec![EventScope::Workspace, EventScope::Workspace], None),
        "protocol.invalid_message",
    );
    expect_protocol(
        client.subscribe(
            vec![EventScope::Workspace],
            Some(vec![
                workspace::topics::CONFIG_CHANGED.clone(),
                workspace::topics::CONFIG_CHANGED.clone(),
            ]),
        ),
        "protocol.invalid_message",
    );
    let reply = client
        .request_wait::<SubscribePrimitive>(
            Subscribe {
                scopes: Vec::new(),
                topics: None,
            },
            RequestMeta::default(),
            Duration::from_secs(1),
        )
        .unwrap();
    assert_eq!(reply.error().unwrap().code, errors::INVALID_MESSAGE);
    expect_protocol(
        client.subscribe(vec![EventScope::Index], None),
        "permission.denied",
    );
    let reply = client
        .request_wait::<SubscribePrimitive>(
            Subscribe {
                scopes: vec![EventScope::Index],
                topics: None,
            },
            RequestMeta::default(),
            Duration::from_secs(1),
        )
        .unwrap();
    assert_eq!(
        reply.error().unwrap().code,
        workspace::errors::PERMISSION_DENIED
    );
}

#[test]
fn request_wait_leaves_other_responses_and_events_in_order() {
    let server = TestCore::new(StartupMode::Full, 16);
    let (_handle, mut client, sink, _welcome) = start_ready(&server);
    let _subscription = client.subscribe(vec![EventScope::Workspace], None).unwrap();
    let first = client
        .request::<WorkspaceStatusPrimitive>(WorkspaceStatusRequest {}, RequestMeta::default())
        .unwrap();
    let first_request = server.next_request();
    first_request.complete(Reply::success(Value::Bool(true)));
    publish(
        &*sink,
        workspace::topics::CONFIG_CHANGED,
        EventScope::Workspace,
        Value::String("event".to_owned()),
    );
    let pong = client
        .request_wait::<PingPrimitive>(
            PingRequest {},
            RequestMeta::default(),
            Duration::from_secs(1),
        )
        .unwrap();
    assert!(pong.is_ok());
    let response = next_response(&mut client);
    assert_eq!(response.id, first);
    let event = next_event(&mut client);
    assert_eq!(event.topic, workspace::topics::CONFIG_CHANGED);
    assert_eq!(event.payload, Value::String("event".to_owned()));
}

#[test]
fn job_idempotency_reuses_the_same_job_id() {
    let server = TestCore::new(StartupMode::Full, 16);
    let (_handle, mut client, _sink, _welcome) = start_ready(&server);
    let meta = RequestMeta {
        idempotency_key: Some("job-key".to_owned()),
        ..RequestMeta::default()
    };
    let first = client
        .request::<IndexUpdatePrimitive>(IndexUpdateRequest::default(), meta.clone())
        .unwrap();
    let mut request = server.next_request();
    let ticket = request.context.job.take().unwrap();
    let accepted = Accepted {
        job_id: ticket.job_id.clone(),
    };
    request.complete(Reply::success(codec::encode_value(&accepted).unwrap()));
    assert_eq!(next_response(&mut client).id, first);
    let repeated = client
        .request::<IndexUpdatePrimitive>(IndexUpdateRequest::default(), meta)
        .unwrap();
    let response = next_response(&mut client);
    assert_eq!(response.id, repeated);
    assert_eq!(
        codec::decode_response::<IndexUpdatePrimitive>(&response)
            .unwrap()
            .reply
            .into_data(),
        Some(accepted)
    );
    assert!(matches!(server.inbox.try_recv(), Err(TryRecvError::Empty)));
}

#[test]
fn job_controls_work_through_request() {
    let server = TestCore::new(StartupMode::Full, 16);
    let (_handle, mut client, _sink, _welcome) = start_ready(&server);
    let request_id = client
        .request::<IndexRebuildPrimitive>(IndexRebuildRequest {}, RequestMeta::default())
        .unwrap();
    let mut request = server.next_request();
    let ticket = request.context.job.take().unwrap();
    let job_id = ticket.job_id.clone();
    let accepted = Accepted {
        job_id: job_id.clone(),
    };
    request.complete(Reply::success(codec::encode_value(&accepted).unwrap()));
    assert_eq!(next_response(&mut client).id, request_id);

    let status = client
        .request_wait::<JobStatusPrimitive>(
            JobStatusRequest {
                job_id: job_id.clone(),
            },
            RequestMeta::default(),
            Duration::from_secs(1),
        )
        .unwrap()
        .into_data()
        .unwrap();
    assert_eq!(status.state, JobState::Queued);
    let cancelled = client
        .request_wait::<JobCancelPrimitive>(
            JobCancelRequest {
                job_id: job_id.clone(),
            },
            RequestMeta::default(),
            Duration::from_secs(1),
        )
        .unwrap()
        .into_data()
        .unwrap();
    assert_eq!(cancelled.state, JobState::Cancelling);
    assert!(ticket.cancel.is_cancelled());
    let missing = client
        .request_wait::<JobStatusPrimitive>(
            JobStatusRequest {
                job_id: "job-missing".parse().unwrap(),
            },
            RequestMeta::default(),
            Duration::from_secs(1),
        )
        .unwrap();
    assert_eq!(missing.error().unwrap().code, errors::JOB_NOT_FOUND);
    let missing = client
        .request_wait::<JobCancelPrimitive>(
            JobCancelRequest {
                job_id: "job-missing".parse().unwrap(),
            },
            RequestMeta::default(),
            Duration::from_secs(1),
        )
        .unwrap();
    assert_eq!(missing.error().unwrap().code, errors::JOB_NOT_FOUND);
}
