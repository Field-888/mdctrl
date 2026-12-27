//! In-memory counterparts of both sides of the contract. Compiled for unit tests only.
//!
//! Transport tests drive [`TestCore`] in place of the dispatcher thread. Dispatcher and service
//! tests pass the recorders in place of the transport.

use std::sync::mpsc::Receiver;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use mdctrl_protocol::runtime::{JobProgress, RuntimeLimits, WorkspaceInfo};
use mdctrl_protocol::{
    ByteSize, Primitive, Principal, Reply, Request, RequestId, SessionId, Value, WireRequest,
    WorkspaceId, WorkspaceSchemaVersion, codec,
};

use super::*;
use crate::assembly::{StartupMode, build_catalog};
use crate::util::IdSource;

/// Real `ServerCore` whose messages the test handles itself.
pub(crate) struct TestCore {
    pub core: ServerCore,
    pub inbox: Receiver<CoreMessage>,
}

impl TestCore {
    pub fn new(mode: StartupMode, capacity: usize) -> Self {
        let (core, inbox) = ServerCore::new(Self::setup(mode, capacity));
        Self { core, inbox }
    }

    pub fn setup(mode: StartupMode, capacity: usize) -> CoreSetup {
        CoreSetup {
            catalog: build_catalog(mode).unwrap(),
            workspace: WorkspaceInfo {
                workspace_id: WorkspaceId::new("w-test").unwrap(),
                schema_version: WorkspaceSchemaVersion(1),
                display_name: "test".to_owned(),
            },
            limits: RuntimeLimits {
                max_message_bytes: ByteSize(1024 * 1024),
                max_inflight_requests: 64,
                max_event_queue: 16,
                max_results: 1000,
                max_view_lines: 500,
            },
            ids: Arc::new(IdSource::default()),
            capacity,
        }
    }

    /// Returns the next message, which must be a request.
    pub fn next_request(&self) -> RequestMessage {
        match self.inbox.try_recv() {
            Ok(CoreMessage::Request(request)) => request,
            _ => panic!("expected a queued request"),
        }
    }
}

pub(crate) fn context(id: &str, job: Option<JobTicket>) -> DispatchContext {
    DispatchContext {
        session_id: SessionId::new("s-1").unwrap(),
        request_id: RequestId::new(id).unwrap(),
        principal: Principal::User,
        deadline: Instant::now() + Duration::from_secs(30),
        job,
    }
}

pub(crate) fn wire_request<P: Primitive>(id: &str, payload: P::Request) -> WireRequest {
    codec::encode_request::<P>(Request {
        id: RequestId::new(id).unwrap(),
        primitive: P::descriptor().id.clone(),
        meta: None,
        payload,
    })
    .unwrap()
}

/// Shared list that a sink appends to.
#[derive(Clone)]
pub(crate) struct Recorder<T>(Arc<Mutex<Vec<T>>>);

impl<T> Default for Recorder<T> {
    fn default() -> Self {
        Self(Arc::default())
    }
}

impl<T> Recorder<T> {
    pub fn push(&self, item: T) {
        self.0.lock().unwrap().push(item);
    }

    /// Returns and clears the recorded items.
    pub fn take(&self) -> Vec<T> {
        std::mem::take(&mut self.0.lock().unwrap())
    }
}

impl ReplySink for Recorder<Reply<Value>> {
    fn complete(self: Box<Self>, reply: Reply<Value>) {
        self.push(reply);
    }
}

impl EventSink for Recorder<ServerEvent> {
    fn publish(&self, event: ServerEvent) {
        self.push(event);
    }
}

/// Call received by a `JobSink`.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum JobCall {
    Running,
    Progress(JobProgress),
    Finish(JobOutcome),
}

impl JobSink for Recorder<JobCall> {
    fn running(&self) {
        self.push(JobCall::Running);
    }

    fn progress(&self, progress: JobProgress) {
        self.push(JobCall::Progress(progress));
    }

    fn finish(&self, outcome: JobOutcome) {
        self.push(JobCall::Finish(outcome));
    }
}
