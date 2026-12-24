//! State shared by the client and the server side of the session.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError, Weak};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use mdctrl_protocol::runtime::{
    CancelRequest, CancelResult, Catalog, CatalogRequest, Hello, JobCancelRequest, JobInfo,
    JobProgress, JobStatusRequest, PingRequest, Pong, ResyncRequired, RuntimeLimits, ServerInfo,
    ServerStatus, StatusRequest, Subscribe, Subscribed, Unsubscribe, Unsubscribed, Welcome,
    WorkspaceInfo, errors, topics,
};
use mdctrl_protocol::{
    DurationMs, EventScope, Execution, JobId, LimitKind, Primitive, PrimitiveId, PrimitiveKind,
    PrimitiveRegistry, Principal, ProtocolError, ProtocolVersion, Reply, RequestId, RequestMeta,
    ResponseMeta, SessionId, SubscriptionId, Timestamp, Validate, Value, ViewGeneration, WireEvent,
    WireRequest, WireResponse, codec,
};

use super::embedded::ServerMessage;
use super::error::{ClientError, error_info, policy_error, protocol_error, runtime_error};
use super::event::EventQueue;
use super::job::{JobCancelOutcome, JobTable, job_ticket};
use super::request::{IdempotencyLookup, RequestTable};
use super::session::{self, Negotiated, Session, SessionState};
use super::subscription::{self, SubscriptionTable};
use crate::dispatch::{
    DispatchContext, DispatchError, JobOutcome, ReplySink, ServerCore, ServerEvent,
};
use crate::policy::PolicyChecker;

/// Time limit of a request when the client does not ask for one.
const DEFAULT_TIMEOUT_MS: u64 = 30_000;
/// Largest time limit a client may ask for.
const MAX_TIMEOUT_MS: u64 = 300_000;

struct Shared {
    session: Session,
    requests: RequestTable,
    jobs: JobTable,
    subscriptions: SubscriptionTable,
    events: EventQueue,
    closed_message: Option<ServerMessage>,
}

impl Shared {
    fn enqueue_event(&mut self, event: WireEvent) {
        if !self.subscriptions.matches(&event.scope, &event.topic) {
            return;
        }
        if let Some(scopes) = self.events.push(event)
            && self
                .subscriptions
                .matches(&EventScope::Session, &topics::RESYNC_REQUIRED)
        {
            self.events.add_resync(scopes);
        }
    }

    fn publish_job_event(
        &mut self,
        topic: mdctrl_protocol::EventTopic,
        job_id: &JobId,
        info: JobInfo,
    ) {
        if self.session.state != SessionState::Active {
            return;
        }
        let Ok(payload) = codec::encode_value(&info) else {
            return;
        };
        let event = WireEvent {
            topic,
            scope: EventScope::Job(job_id.clone()),
            payload,
        };
        self.enqueue_event(event);
    }
}

pub(super) struct Endpoint {
    core: ServerCore,
    policy: PolicyChecker,
    catalog: Arc<PrimitiveRegistry>,
    workspace: WorkspaceInfo,
    limits: RuntimeLimits,
    server: ServerInfo,
    started_at: Instant,
    next_session: AtomicU64,
    next_subscription: AtomicU64,
    shared: Mutex<Shared>,
    ready: Condvar,
    weak_self: Weak<Endpoint>,
}

impl Endpoint {
    pub(super) fn new(core: ServerCore, weak_self: Weak<Endpoint>) -> Self {
        let catalog = core.catalog();
        let policy = PolicyChecker::new(Arc::clone(&catalog));
        let workspace = core.workspace_info();
        let limits = core.limits();
        Self {
            core,
            policy,
            catalog,
            workspace,
            limits,
            server: ServerInfo {
                name: "mdctrl".to_owned(),
                version: env!("CARGO_PKG_VERSION").to_owned(),
            },
            started_at: Instant::now(),
            next_session: AtomicU64::new(1),
            next_subscription: AtomicU64::new(1),
            shared: Mutex::new(Shared {
                session: Session::new(limits),
                requests: RequestTable::new(limits),
                jobs: JobTable::default(),
                subscriptions: SubscriptionTable::default(),
                events: EventQueue::new(limits.max_event_queue as usize),
                closed_message: None,
            }),
            ready: Condvar::new(),
            weak_self,
        }
    }

    pub(super) fn hello(&self, hello: Hello) -> Result<Welcome, ClientError> {
        let session_id = self.next_session_id();
        let mut shared = self.lock();
        match shared.session.state {
            SessionState::Handshaking => {}
            SessionState::Active => {
                return Err(ClientError::Protocol(
                    ProtocolError::InvalidMessage {
                        message: "the session is already established".to_owned(),
                    }
                    .into_error_info(),
                ));
            }
            SessionState::Draining => {
                return Err(ClientError::Protocol(error_info(errors::SESSION_CLOSED)));
            }
            SessionState::Closed => return Err(ClientError::Disconnected),
        }
        if shared.session.timed_out() {
            shared.session.state = SessionState::Closed;
            shared.session.context = None;
            shared.requests.clear();
            shared.jobs.clear();
            shared.events.clear();
            shared.closed_message = None;
            self.ready.notify_all();
            return Err(ClientError::Protocol(error_info(errors::HANDSHAKE_TIMEOUT)));
        }
        match session::negotiate(
            &hello,
            &self.catalog,
            &self.workspace,
            session_id,
            self.limits,
            &self.policy,
            &self.server,
        ) {
            Ok(negotiated) => {
                let Negotiated {
                    welcome,
                    context,
                    primitives,
                    terminal,
                    protocol,
                } = negotiated;
                shared.session.state = SessionState::Active;
                shared.session.context = Some(context);
                shared.session.primitives = primitives;
                shared.session.terminal = Some(terminal);
                shared.session.protocol = protocol;
                self.ready.notify_all();
                Ok(welcome)
            }
            Err(error) => {
                shared.session.state = SessionState::Closed;
                shared.session.context = None;
                shared.requests.clear();
                shared.jobs.clear();
                shared.events.clear();
                shared.closed_message = None;
                self.ready.notify_all();
                Err(ClientError::Protocol(error))
            }
        }
    }

    /// Submits one request. Errors before slot registration are local; later failures are replies.
    pub(super) fn submit_request(
        &self,
        id: RequestId,
        request: WireRequest,
    ) -> Result<(), ClientError> {
        let generation = request.meta.as_ref().and_then(|meta| meta.generation);
        let (request, descriptor, id, primitive, generation, deadline, principal, session_id) = {
            let mut shared = self.lock();
            match shared.session.state {
                SessionState::Handshaking => {
                    return Err(ClientError::Protocol(error_info(
                        errors::HANDSHAKE_REQUIRED,
                    )));
                }
                SessionState::Active => {}
                SessionState::Draining | SessionState::Closed => {
                    return Err(ClientError::Protocol(error_info(errors::SESSION_CLOSED)));
                }
            }
            if request.id != id {
                return Err(ClientError::Protocol(
                    ProtocolError::InvalidMessage {
                        message: "the request identifier does not match its envelope".to_owned(),
                    }
                    .into_error_info(),
                ));
            }
            if let Some(meta) = &request.meta
                && let Err(error) = meta.validate()
            {
                return Err(ClientError::Protocol(
                    ProtocolError::Validation(error).into_error_info(),
                ));
            }
            let encoded = codec::encode_json(&request)
                .map_err(|error| ClientError::Protocol(error.into_error_info()))?;
            if encoded.len() as u64 > self.limits.max_message_bytes.0 {
                return Err(ClientError::Protocol(
                    ProtocolError::LimitExceeded {
                        kind: LimitKind::MessageBytes,
                    }
                    .into_error_info(),
                ));
            }
            if shared.requests.contains(&id) {
                return Err(ClientError::Protocol(error_info(
                    errors::REQUEST_ID_CONFLICT,
                )));
            }
            if shared.requests.is_full() {
                return Err(ClientError::Protocol(error_info(errors::OVERLOADED)));
            }
            let primitive = request.primitive.clone();
            shared.requests.register(id.clone(), primitive.clone());

            let Some(descriptor) = self.catalog.get(&primitive).cloned() else {
                let reply = protocol_error::<Value>(ProtocolError::UnsupportedPrimitive {
                    primitive: primitive.clone(),
                });
                self.complete_local(&mut shared, &id, &primitive, generation, reply);
                return Ok(());
            };
            let policy_result = match shared.session.context.as_ref() {
                Some(context) => match self.policy.authorize(context, &descriptor) {
                    Ok(()) => Ok((context.principal, context.session_id.clone())),
                    Err(error) => Err(Some(error)),
                },
                None => Err(None),
            };
            let (principal, session_id) = match policy_result {
                Ok(values) => values,
                Err(Some(error)) => {
                    let reply = policy_error::<Value>(error);
                    self.complete_local(&mut shared, &id, &primitive, generation, reply);
                    return Ok(());
                }
                Err(None) => {
                    let reply = runtime_error::<Value>(errors::SESSION_CLOSED, None);
                    self.complete_local(&mut shared, &id, &primitive, generation, reply);
                    return Ok(());
                }
            };

            if let Some(key) = request
                .meta
                .as_ref()
                .and_then(|meta| meta.idempotency_key.clone())
            {
                match shared.requests.lookup_idempotency(&descriptor.id, &key) {
                    IdempotencyLookup::None => {
                        shared.requests.claim_idempotency(&id, &descriptor.id, key);
                    }
                    IdempotencyLookup::InProgress => {
                        let reply = runtime_error::<Value>(errors::REQUEST_IN_PROGRESS, None);
                        self.complete_local(&mut shared, &id, &primitive, generation, reply);
                        return Ok(());
                    }
                    IdempotencyLookup::Done(reply) => {
                        self.complete_local(&mut shared, &id, &primitive, generation, reply);
                        return Ok(());
                    }
                }
            }

            if descriptor.kind == PrimitiveKind::Control {
                let (reply, action) = self.handle_control_locked(&mut shared, &request);
                self.complete_local(&mut shared, &id, &primitive, generation, reply);
                drop(shared);
                if let Some(ControlAction::Cancel {
                    session_id: Some(session_id),
                    request_id,
                }) = action
                {
                    self.core.cancel(session_id, request_id);
                }
                return Ok(());
            }

            let deadline = deadline_for(request.meta.as_ref());
            (
                request, descriptor, id, primitive, generation, deadline, principal, session_id,
            )
        };
        self.dispatch_service(
            id,
            request,
            descriptor.execution,
            primitive,
            generation,
            deadline,
            principal,
            session_id,
        );
        Ok(())
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "the dispatcher call needs the facts computed under one lock"
    )]
    fn dispatch_service(
        &self,
        id: RequestId,
        request: WireRequest,
        execution: Execution,
        primitive: PrimitiveId,
        generation: Option<ViewGeneration>,
        deadline: Instant,
        principal: Principal,
        session_id: SessionId,
    ) {
        let job_id = if execution == Execution::Job {
            let job_id = self.core.next_job_id();
            let cancel = {
                let mut shared = self.lock();
                if shared.session.state == SessionState::Closed {
                    drop(shared);
                    self.finish_request(
                        id,
                        primitive,
                        generation,
                        Some(job_id),
                        runtime_error(errors::SESSION_CLOSED, None),
                    );
                    return;
                }
                shared.jobs.stage(job_id.clone(), primitive.clone())
            };
            let ticket = job_ticket(self.weak_self.clone(), job_id.clone(), cancel);
            (Some(job_id), Some(ticket))
        } else {
            (None, None)
        };
        let (job_id, ticket) = job_id;
        let context = DispatchContext {
            session_id,
            request_id: id.clone(),
            principal,
            deadline,
            job: ticket,
        };
        let sink: Box<dyn ReplySink> = Box::new(RequestSink {
            endpoint: self.weak_self.clone(),
            id: id.clone(),
            primitive: primitive.clone(),
            generation,
            job_id: job_id.clone(),
        });
        match self.core.dispatch(request, context, sink) {
            Ok(()) => {}
            Err(DispatchError::Overloaded) => self.finish_request(
                id,
                primitive,
                generation,
                job_id,
                runtime_error(errors::OVERLOADED, None),
            ),
            Err(DispatchError::Closed) => self.finish_request(
                id,
                primitive,
                generation,
                job_id,
                runtime_error(errors::SESSION_CLOSED, None),
            ),
        }
    }

    fn finish_request(
        &self,
        id: RequestId,
        primitive: PrimitiveId,
        generation: Option<ViewGeneration>,
        job_id: Option<JobId>,
        reply: Reply<Value>,
    ) {
        let mut shared = self.lock();
        if shared.session.state == SessionState::Closed {
            return;
        }
        let accepted = reply.is_ok();
        let response = WireResponse {
            id: id.clone(),
            primitive: primitive.clone(),
            meta: response_meta(generation),
            reply,
        };
        shared.requests.complete(&id, response);
        if let Some(job_id) = job_id {
            if accepted {
                let events = shared.jobs.promote(&job_id);
                for (topic, info) in events {
                    shared.publish_job_event(topic, &job_id, info);
                }
            } else {
                shared.jobs.remove_unaccepted(&job_id);
            }
        }
        self.ready.notify_all();
    }

    fn complete_local(
        &self,
        shared: &mut Shared,
        id: &RequestId,
        primitive: &PrimitiveId,
        generation: Option<ViewGeneration>,
        reply: Reply<Value>,
    ) {
        let response = WireResponse {
            id: id.clone(),
            primitive: primitive.clone(),
            meta: response_meta(generation),
            reply,
        };
        shared.requests.complete(id, response);
        self.ready.notify_all();
    }

    fn handle_control_locked(
        &self,
        shared: &mut Shared,
        request: &WireRequest,
    ) -> (Reply<Value>, Option<ControlAction>) {
        macro_rules! decode {
            ($ty:ty, $payload:expr) => {
                match codec::decode_value::<$ty>($payload) {
                    Ok(value) => value,
                    Err(error) => return (protocol_error(error), None),
                }
            };
        }
        macro_rules! encode_reply {
            ($value:expr) => {
                match codec::encode_value(&$value) {
                    Ok(data) => Reply::success(data),
                    Err(error) => protocol_error(error),
                }
            };
        }

        match request.primitive.as_ref() {
            "runtime.ping" => {
                let _: PingRequest = decode!(PingRequest, &request.payload);
                let Some(server_time) = current_timestamp() else {
                    let mut info = error_info(errors::INTERNAL);
                    info.message = "the server clock is outside the supported range".to_owned();
                    return (Reply::failure(info), None);
                };
                (encode_reply!(Pong { server_time }), None)
            }
            "runtime.status" => {
                let _: StatusRequest = decode!(StatusRequest, &request.payload);
                let capabilities = shared
                    .session
                    .context
                    .as_ref()
                    .map(|context| {
                        context
                            .server_capabilities
                            .iter()
                            .cloned()
                            .collect::<Vec<_>>()
                    })
                    .unwrap_or_default();
                let uptime =
                    u64::try_from(self.started_at.elapsed().as_millis()).unwrap_or(u64::MAX);
                let status = ServerStatus {
                    protocol_version: ProtocolVersion::CURRENT,
                    server: self.server.clone(),
                    uptime_ms: DurationMs(uptime),
                    session_count: u32::from(shared.session.context.is_some()),
                    limits: shared.session.limits,
                    server_capabilities: capabilities,
                };
                (encode_reply!(status), None)
            }
            "runtime.catalog" => {
                let _: CatalogRequest = decode!(CatalogRequest, &request.payload);
                let Some(context) = shared.session.context.as_ref() else {
                    return (runtime_error(errors::SESSION_CLOSED, None), None);
                };
                let primitives = self
                    .policy
                    .visible_descriptors(context)
                    .into_iter()
                    .cloned()
                    .collect::<Vec<_>>();
                let server_capabilities = context
                    .server_capabilities
                    .iter()
                    .cloned()
                    .collect::<Vec<_>>();
                let catalog = Catalog {
                    primitives,
                    server_capabilities,
                };
                (encode_reply!(catalog), None)
            }
            "runtime.subscribe" => {
                let Subscribe { scopes, topics } = decode!(Subscribe, &request.payload);
                match subscription::validate(&scopes, &topics) {
                    Ok(()) => {}
                    Err(subscription::SubscribeError::Invalid(message)) => {
                        return (
                            protocol_error(ProtocolError::InvalidMessage {
                                message: message.to_owned(),
                            }),
                            None,
                        );
                    }
                    Err(subscription::SubscribeError::Denied) => {
                        return (
                            Reply::failure(error_info(
                                mdctrl_protocol::domain::workspace::errors::PERMISSION_DENIED,
                            )),
                            None,
                        );
                    }
                }
                let subscription_id = self.next_subscription_id();
                let response = Subscribed {
                    subscription_id: subscription_id.clone(),
                    scopes: scopes.clone(),
                    topics: topics.clone().unwrap_or_default(),
                };
                shared.subscriptions.insert(subscription_id, scopes, topics);
                (encode_reply!(response), None)
            }
            "runtime.unsubscribe" => {
                let Unsubscribe { subscription_id } = decode!(Unsubscribe, &request.payload);
                if shared.subscriptions.remove(&subscription_id) {
                    (encode_reply!(Unsubscribed { subscription_id }), None)
                } else {
                    (runtime_error(errors::SUBSCRIPTION_NOT_FOUND, None), None)
                }
            }
            "runtime.cancel" => {
                let CancelRequest { request_id } = decode!(CancelRequest, &request.payload);
                if shared.requests.is_dispatched(&request_id) {
                    let session_id = shared
                        .session
                        .context
                        .as_ref()
                        .map(|context| context.session_id.clone());
                    let response = encode_reply!(CancelResult {
                        request_id: request_id.clone(),
                    });
                    (
                        response,
                        Some(ControlAction::Cancel {
                            session_id,
                            request_id,
                        }),
                    )
                } else {
                    (runtime_error(errors::REQUEST_NOT_FOUND, None), None)
                }
            }
            "runtime.job.status" => {
                let JobStatusRequest { job_id } = decode!(JobStatusRequest, &request.payload);
                match shared.jobs.status(&job_id) {
                    Some(info) => (encode_reply!(info), None),
                    None => (runtime_error(errors::JOB_NOT_FOUND, None), None),
                }
            }
            "runtime.job.cancel" => {
                let JobCancelRequest { job_id } = decode!(JobCancelRequest, &request.payload);
                match shared.jobs.cancel(&job_id) {
                    Some(JobCancelOutcome { info, event }) => {
                        if let Some((topic, event_info)) = event {
                            shared.publish_job_event(topic, &job_id, event_info);
                            self.ready.notify_all();
                        }
                        (encode_reply!(info), None)
                    }
                    None => (runtime_error(errors::JOB_NOT_FOUND, None), None),
                }
            }
            "runtime.hello" => (
                protocol_error(ProtocolError::InvalidMessage {
                    message: "the session is already established".to_owned(),
                }),
                None,
            ),
            _ => (
                protocol_error(ProtocolError::UnsupportedPrimitive {
                    primitive: request.primitive.clone(),
                }),
                None,
            ),
        }
    }

    pub(super) fn poll(&self, timeout: Duration) -> Result<Option<ServerMessage>, ClientError> {
        let started = Instant::now();
        let mut shared = self.lock();
        loop {
            if let Some(message) = self.take_next_message(&mut shared) {
                return Ok(Some(message));
            }
            if shared.session.state == SessionState::Closed {
                if let Some(message) = shared.closed_message.take() {
                    return Ok(Some(message));
                }
                return Err(ClientError::Disconnected);
            }
            let elapsed = started.elapsed();
            if elapsed >= timeout {
                return Ok(None);
            }
            let remaining = timeout.saturating_sub(elapsed);
            let result = self.ready.wait_timeout(shared, remaining);
            let (guard, _) = match result {
                Ok(value) => value,
                Err(error) => error.into_inner(),
            };
            shared = guard;
        }
    }

    fn take_next_message(&self, shared: &mut Shared) -> Option<ServerMessage> {
        if shared.events.has_resync() {
            if shared
                .subscriptions
                .matches(&EventScope::Session, &topics::RESYNC_REQUIRED)
            {
                if let Some(scopes) = shared.events.take_resync()
                    && let Ok(payload) = codec::encode_value(&ResyncRequired { scopes })
                {
                    return Some(ServerMessage::Event(WireEvent {
                        topic: topics::RESYNC_REQUIRED,
                        scope: EventScope::Session,
                        payload,
                    }));
                }
            } else {
                let _ = shared.events.take_resync();
            }
        }
        if let Some(response) = shared.requests.pop_response() {
            return Some(ServerMessage::Response(response));
        }
        if let Some(event) = shared.events.pop_front() {
            return Some(ServerMessage::Event(event));
        }
        if shared.events.has_closing() {
            if shared
                .subscriptions
                .matches(&EventScope::Session, &topics::SESSION_CLOSING)
            {
                let _ = shared.events.take_closing();
                return Some(ServerMessage::Event(WireEvent {
                    topic: topics::SESSION_CLOSING,
                    scope: EventScope::Session,
                    payload: Value::Null,
                }));
            }
            let _ = shared.events.take_closing();
        }
        None
    }

    pub(super) fn wait_for<P: Primitive>(
        &self,
        id: &RequestId,
        started: Instant,
        timeout: Duration,
    ) -> Result<Reply<P::Reply>, ClientError> {
        let mut shared = self.lock();
        loop {
            if let Some(response) = shared.requests.take_response(id) {
                return codec::decode_response::<P>(&response)
                    .map(|response| response.reply)
                    .map_err(|error| ClientError::Protocol(error.into_error_info()));
            }
            if shared.session.state == SessionState::Closed {
                return Err(ClientError::Disconnected);
            }
            let elapsed = started.elapsed();
            if elapsed >= timeout {
                if shared.requests.mark_abandoned(id) {
                    let session_id = shared
                        .session
                        .context
                        .as_ref()
                        .map(|context| context.session_id.clone());
                    drop(shared);
                    if let Some(session_id) = session_id {
                        self.core.cancel(session_id, id.clone());
                    }
                    return Err(ClientError::Timeout);
                }
                if shared.session.state == SessionState::Closed {
                    return Err(ClientError::Disconnected);
                }
                return Err(ClientError::Timeout);
            }
            let remaining = timeout.saturating_sub(elapsed);
            let result = self.ready.wait_timeout(shared, remaining);
            let (guard, _) = match result {
                Ok(value) => value,
                Err(error) => error.into_inner(),
            };
            shared = guard;
        }
    }

    pub(super) fn subscribe(
        &self,
        scopes: Vec<EventScope>,
        topics: Option<Vec<mdctrl_protocol::EventTopic>>,
    ) -> Result<SubscriptionId, ClientError> {
        let mut shared = self.lock();
        self.control_ready(&shared)?;
        if let Err(error) = subscription::validate(&scopes, &topics) {
            let info = match error {
                subscription::SubscribeError::Invalid(message) => ProtocolError::InvalidMessage {
                    message: message.to_owned(),
                }
                .into_error_info(),
                subscription::SubscribeError::Denied => {
                    error_info(mdctrl_protocol::domain::workspace::errors::PERMISSION_DENIED)
                }
            };
            return Err(ClientError::Protocol(info));
        }
        let id = self.next_subscription_id();
        shared.subscriptions.insert(id.clone(), scopes, topics);
        Ok(id)
    }

    pub(super) fn unsubscribe(&self, id: SubscriptionId) -> Result<(), ClientError> {
        let mut shared = self.lock();
        self.control_ready(&shared)?;
        if shared.subscriptions.remove(&id) {
            Ok(())
        } else {
            Err(ClientError::Protocol(error_info(
                errors::SUBSCRIPTION_NOT_FOUND,
            )))
        }
    }

    pub(super) fn cancel(&self, id: RequestId) -> Result<(), ClientError> {
        let session_id = {
            let shared = self.lock();
            self.control_ready(&shared)?;
            if !shared.requests.is_dispatched(&id) {
                return Err(ClientError::Protocol(error_info(errors::REQUEST_NOT_FOUND)));
            }
            shared
                .session
                .context
                .as_ref()
                .map(|context| context.session_id.clone())
        };
        if let Some(session_id) = session_id {
            self.core.cancel(session_id, id);
        }
        Ok(())
    }

    pub(super) fn job_status(&self, id: JobId) -> Result<JobInfo, ClientError> {
        let shared = self.lock();
        self.control_ready(&shared)?;
        shared
            .jobs
            .status(&id)
            .ok_or_else(|| ClientError::Protocol(error_info(errors::JOB_NOT_FOUND)))
    }

    pub(super) fn job_cancel(&self, id: JobId) -> Result<JobInfo, ClientError> {
        let mut shared = self.lock();
        self.control_ready(&shared)?;
        let Some(JobCancelOutcome { info, event }) = shared.jobs.cancel(&id) else {
            return Err(ClientError::Protocol(error_info(errors::JOB_NOT_FOUND)));
        };
        if let Some((topic, event_info)) = event {
            shared.publish_job_event(topic, &id, event_info);
            self.ready.notify_all();
        }
        Ok(info)
    }

    pub(super) fn close_session(&self) -> Result<(), ClientError> {
        let session_id = {
            let mut shared = self.lock();
            if shared.session.state == SessionState::Closed {
                shared.session.context = None;
                shared.requests.clear();
                shared.jobs.clear();
                shared.subscriptions.clear();
                shared.events.clear();
                shared.closed_message = None;
                self.ready.notify_all();
                return Ok(());
            }
            let session_id = shared
                .session
                .context
                .as_ref()
                .map(|context| context.session_id.clone());
            shared.session.state = SessionState::Closed;
            shared.session.context = None;
            shared.requests.clear();
            shared.jobs.clear();
            shared.subscriptions.clear();
            shared.events.clear();
            shared.closed_message = None;
            self.ready.notify_all();
            session_id
        };
        if let Some(session_id) = session_id {
            self.core.close_session(session_id);
        }
        Ok(())
    }

    pub(super) fn begin_drain(&self) {
        let mut shared = self.lock();
        match shared.session.state {
            SessionState::Handshaking => {
                shared.session.state = SessionState::Draining;
                self.ready.notify_all();
            }
            SessionState::Active => {
                shared.session.state = SessionState::Draining;
                if shared
                    .subscriptions
                    .matches(&EventScope::Session, &topics::SESSION_CLOSING)
                {
                    shared.events.set_closing();
                }
                self.ready.notify_all();
            }
            SessionState::Draining | SessionState::Closed => {}
        }
    }

    pub(super) fn close(&self) {
        let mut shared = self.lock();
        shared.session.state = SessionState::Closed;
        shared.session.context = None;
        shared.requests.clear();
        shared.jobs.clear();
        shared.subscriptions.clear();
        shared.events.clear();
        shared.closed_message = None;
        self.ready.notify_all();
    }

    #[allow(
        dead_code,
        reason = "called through EventSink by the dispatcher, SV-03"
    )]
    pub(super) fn publish_event(&self, event: ServerEvent) {
        let mut shared = self.lock();
        if shared.session.state != SessionState::Active {
            return;
        }
        shared.enqueue_event(WireEvent {
            topic: event.topic,
            scope: event.scope,
            payload: event.payload,
        });
        self.ready.notify_all();
    }

    pub(super) fn server_ended(&self) {
        let mut shared = self.lock();
        // A server that drains ends as planned, and its handle closes the channel afterwards.
        if matches!(
            shared.session.state,
            SessionState::Draining | SessionState::Closed
        ) {
            return;
        }
        shared.session.state = SessionState::Closed;
        shared.session.context = None;
        shared.jobs.clear();
        let mut reason = error_info(errors::INTERNAL);
        reason.message = "the server stopped unexpectedly".to_owned();
        shared.closed_message = Some(ServerMessage::Closed {
            reason: Some(reason),
        });
        self.ready.notify_all();
    }

    #[allow(
        dead_code,
        reason = "called through JobSink by the index service, SV-15"
    )]
    pub(super) fn job_running(&self, job_id: &JobId) {
        let mut shared = self.lock();
        if shared.session.state == SessionState::Closed {
            return;
        }
        shared.jobs.running(job_id);
    }

    #[allow(
        dead_code,
        reason = "called through JobSink by the index service, SV-15"
    )]
    pub(super) fn job_progress(&self, job_id: &JobId, progress: JobProgress) {
        let mut shared = self.lock();
        if shared.session.state == SessionState::Closed {
            return;
        }
        let event = shared.jobs.progress(job_id, progress);
        if let Some((topic, info)) = event {
            shared.publish_job_event(topic, job_id, info);
        }
        self.ready.notify_all();
    }

    #[allow(
        dead_code,
        reason = "called through JobSink by the index service, SV-15"
    )]
    pub(super) fn job_finish(&self, job_id: &JobId, outcome: JobOutcome) {
        let mut shared = self.lock();
        if shared.session.state == SessionState::Closed {
            return;
        }
        let event = shared.jobs.finish(job_id, outcome);
        if let Some((topic, info)) = event {
            shared.publish_job_event(topic, job_id, info);
        }
        self.ready.notify_all();
    }

    fn control_ready(&self, shared: &Shared) -> Result<(), ClientError> {
        match shared.session.state {
            SessionState::Handshaking => Err(ClientError::Protocol(error_info(
                errors::HANDSHAKE_REQUIRED,
            ))),
            SessionState::Active => Ok(()),
            SessionState::Draining => {
                Err(ClientError::Protocol(error_info(errors::SESSION_CLOSED)))
            }
            SessionState::Closed => Err(ClientError::Disconnected),
        }
    }

    fn next_session_id(&self) -> SessionId {
        loop {
            let number = self.next_session.fetch_add(1, Ordering::Relaxed);
            if let Ok(id) = SessionId::new(format!("s-{number}")) {
                return id;
            }
        }
    }

    fn next_subscription_id(&self) -> SubscriptionId {
        loop {
            let number = self.next_subscription.fetch_add(1, Ordering::Relaxed);
            if let Ok(id) = SubscriptionId::new(format!("sub-{number}")) {
                return id;
            }
        }
    }

    #[cfg(test)]
    pub(super) fn set_principal(&self, principal: Principal) {
        if let Some(context) = &mut self.lock().session.context {
            context.principal = principal;
        }
    }

    /// The state stays valid when another thread panicked while holding the lock.
    fn lock(&self) -> MutexGuard<'_, Shared> {
        self.shared.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

enum ControlAction {
    Cancel {
        session_id: Option<SessionId>,
        request_id: RequestId,
    },
}

struct RequestSink {
    endpoint: Weak<Endpoint>,
    id: RequestId,
    primitive: PrimitiveId,
    generation: Option<ViewGeneration>,
    job_id: Option<JobId>,
}

impl ReplySink for RequestSink {
    fn complete(self: Box<Self>, reply: Reply<Value>) {
        let Self {
            endpoint,
            id,
            primitive,
            generation,
            job_id,
        } = *self;
        if let Some(endpoint) = endpoint.upgrade() {
            endpoint.finish_request(id, primitive, generation, job_id, reply);
        }
    }
}

fn response_meta(generation: Option<ViewGeneration>) -> Option<ResponseMeta> {
    generation.map(|generation| ResponseMeta {
        generation: Some(generation),
    })
}

fn deadline_for(meta: Option<&RequestMeta>) -> Instant {
    let requested = meta
        .and_then(|meta| meta.timeout_ms)
        .map_or(DEFAULT_TIMEOUT_MS, |duration| duration.0);
    let capped = requested.min(MAX_TIMEOUT_MS);
    let now = Instant::now();
    match now.checked_add(Duration::from_millis(capped)) {
        Some(deadline) => deadline,
        None => now,
    }
}

fn current_timestamp() -> Option<Timestamp> {
    let duration = SystemTime::now().duration_since(UNIX_EPOCH).ok()?;
    let millis = i64::try_from(duration.as_millis()).ok()?;
    Timestamp::from_unix_millis(millis).ok()
}
