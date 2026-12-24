//! Cloneable entry point to the dispatcher thread.

use std::sync::Arc;
use std::sync::mpsc::{Receiver, SyncSender, TrySendError, sync_channel};
use std::time::{Duration, Instant};

use mdctrl_protocol::runtime::{RuntimeLimits, WorkspaceInfo};
use mdctrl_protocol::{JobId, PrimitiveRegistry, RequestId, SessionId, WireRequest};

use super::context::{DispatchContext, ReplySink, RequestMessage};
use super::event::EventSink;
use super::worker::{WorkerInbox, WorkerMessage};
use crate::util::IdSource;

/// Messages for the dispatcher thread.
pub(crate) enum CoreMessage {
    Request(RequestMessage),
    CancelRequest {
        session_id: SessionId,
        request_id: RequestId,
    },
    CloseSession(SessionId),
    AttachEvents(Box<dyn EventSink>),
    /// Result or end of a thread that belongs to the server.
    Worker(WorkerMessage),
    /// Stop serving and wait for the other threads, at most until the given time.
    Shutdown(Instant),
}

/// Why a message did not reach the dispatcher.
#[derive(Clone, Copy, Debug, Eq, PartialEq, thiserror::Error)]
pub(crate) enum DispatchError {
    /// The queue is full. Reported as `runtime.overloaded`.
    #[error("the server is overloaded")]
    Overloaded,
    /// The dispatcher has stopped. Reported as `runtime.session_closed`.
    #[error("the server is closed")]
    Closed,
}

/// Values that do not change after start.
pub(crate) struct CoreSetup {
    pub catalog: PrimitiveRegistry,
    pub workspace: WorkspaceInfo,
    pub limits: RuntimeLimits,
    pub ids: Arc<IdSource>,
    /// Capacity of the message queue.
    pub capacity: usize,
}

/// Entry point used by the transport. It never exposes the bus or a service.
#[derive(Clone)]
pub(crate) struct ServerCore {
    inbox: SyncSender<CoreMessage>,
    catalog: Arc<PrimitiveRegistry>,
    workspace: WorkspaceInfo,
    #[cfg_attr(
        not(test),
        expect(dead_code, reason = "read by the handshake, clients task 2")
    )]
    limits: RuntimeLimits,
    #[cfg_attr(
        not(test),
        expect(dead_code, reason = "read by session jobs, clients task 3")
    )]
    ids: Arc<IdSource>,
}

impl ServerCore {
    /// Creates the entry point and the queue that the dispatcher thread reads.
    pub(crate) fn new(setup: CoreSetup) -> (Self, Receiver<CoreMessage>) {
        let (sender, receiver) = sync_channel(setup.capacity);
        let core = Self {
            inbox: sender,
            catalog: Arc::new(setup.catalog),
            workspace: setup.workspace,
            limits: setup.limits,
            ids: setup.ids,
        };
        (core, receiver)
    }

    /// Primitives available in this run. Never changes after start.
    pub(crate) fn catalog(&self) -> Arc<PrimitiveRegistry> {
        Arc::clone(&self.catalog)
    }

    /// Workspace identity for the handshake.
    pub(crate) fn workspace_info(&self) -> WorkspaceInfo {
        self.workspace.clone()
    }

    /// Registers the receiver of events. Called once, before the first session.
    pub(crate) fn attach_events(&self, sink: Box<dyn EventSink>) -> Result<(), DispatchError> {
        self.send(CoreMessage::AttachEvents(sink))
    }

    /// Entry point for the threads that work for the dispatcher.
    pub(crate) fn worker_inbox(&self) -> WorkerInbox {
        WorkerInbox::new(self.inbox.clone())
    }

    /// Tells the dispatcher to stop. Returns whether the message was delivered in time.
    ///
    /// Retries while the queue is full, because a dispatcher that hangs must not block the caller
    /// beyond the deadline.
    pub(crate) fn request_shutdown(&self, deadline: Instant) -> bool {
        loop {
            match self.inbox.try_send(CoreMessage::Shutdown(deadline)) {
                Ok(()) => return true,
                Err(TrySendError::Full(_)) if Instant::now() < deadline => {
                    std::thread::sleep(Duration::from_millis(2));
                }
                Err(_) => return false,
            }
        }
    }

    fn send(&self, message: CoreMessage) -> Result<(), DispatchError> {
        self.inbox.try_send(message).map_err(|error| {
            let (message, error) = match error {
                TrySendError::Full(message) => (message, DispatchError::Overloaded),
                TrySendError::Disconnected(message) => (message, DispatchError::Closed),
            };
            if let CoreMessage::Request(request) = message {
                request.reject();
            }
            error
        })
    }
}

#[cfg_attr(
    not(test),
    expect(dead_code, reason = "called by active sessions, clients tasks 2 and 3")
)]
impl ServerCore {
    /// Limits for the handshake.
    pub(crate) fn limits(&self) -> RuntimeLimits {
        self.limits
    }

    /// Allocates an identifier for a session job.
    pub(crate) fn next_job_id(&self) -> JobId {
        self.ids.next_job_id()
    }

    /// Queues a service request without blocking.
    ///
    /// After `Ok(())` the sink is completed exactly once. After an error it is never called and
    /// the caller reports the failure.
    pub(crate) fn dispatch(
        &self,
        request: WireRequest,
        context: DispatchContext,
        sink: Box<dyn ReplySink>,
    ) -> Result<(), DispatchError> {
        self.send(CoreMessage::Request(RequestMessage::new(
            request, context, sink,
        )))
    }

    /// Asks the dispatcher to cancel a request. The outcome arrives through its `ReplySink`.
    ///
    /// Best effort: when the queue is full the request keeps running until its deadline.
    pub(crate) fn cancel(&self, session_id: SessionId, request_id: RequestId) {
        let _ = self.send(CoreMessage::CancelRequest {
            session_id,
            request_id,
        });
    }

    /// Cancels the waiting requests and the jobs of a session.
    ///
    /// Waits for space in the queue, because a lost message would leave jobs running. The
    /// dispatcher never waits for the transport, so this cannot deadlock.
    pub(crate) fn close_session(&self, session_id: SessionId) {
        // An error means that the dispatcher has stopped and nothing is left to cancel.
        let _ = self.inbox.send(CoreMessage::CloseSession(session_id));
    }
}
