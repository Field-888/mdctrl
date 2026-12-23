//! Client half of the embedded transport.

use std::sync::Arc;
use std::time::Duration;

use mdctrl_protocol::runtime::{Hello, JobInfo, Welcome};
use mdctrl_protocol::{
    ErrorInfo, EventScope, EventTopic, JobId, Primitive, Reply, RequestId, RequestMeta,
    SubscriptionId, WireEvent, WireResponse,
};

use super::endpoint::Endpoint;
use super::error::ClientError;

/// Message taken from the session with [`EmbeddedClient::poll`].
#[derive(Clone, Debug)]
pub enum ServerMessage {
    /// Reply to a request sent with [`EmbeddedClient::request`].
    Response(WireResponse),
    /// Event of a subscription.
    Event(WireEvent),
    /// Last message of a session that the server ended.
    Closed {
        /// Why the session ended.
        reason: Option<ErrorInfo>,
    },
}

/// Client of a server in the same process.
///
/// Closing or dropping it ends the session. The server keeps running and keeps its lock.
///
/// The handshake is not available yet, so every request is refused.
pub struct EmbeddedClient {
    endpoint: Arc<Endpoint>,
}

impl EmbeddedClient {
    pub(super) fn new(endpoint: Arc<Endpoint>) -> Self {
        Self { endpoint }
    }

    /// Opens the session. Must be the first call.
    pub fn hello(&mut self, hello: Hello) -> Result<Welcome, ClientError> {
        self.endpoint.check_handshake()?;
        // Placeholder (clients task 2): negotiation is not implemented. All other methods depend
        // on it and refuse to work until the session is active.
        drop(hello);
        Err(ClientError::InvalidState(
            "the handshake is not implemented",
        ))
    }

    /// Sends a request. The reply arrives through [`poll`](Self::poll).
    ///
    /// An error means that the request was not accepted and has no reply.
    pub fn request<P: Primitive>(
        &mut self,
        payload: P::Request,
        meta: RequestMeta,
    ) -> Result<RequestId, ClientError> {
        drop((payload, meta));
        Err(self.endpoint.refusal())
    }

    /// Sends a request and waits for its reply.
    ///
    /// A business error is a normal reply. `Err` is reserved for local and session failures.
    pub fn request_wait<P: Primitive>(
        &mut self,
        payload: P::Request,
        meta: RequestMeta,
        timeout: Duration,
    ) -> Result<Reply<P::Reply>, ClientError> {
        drop((payload, meta));
        let _ = timeout;
        Err(self.endpoint.refusal())
    }

    /// Takes the next message, waiting up to `timeout`.
    pub fn poll(&mut self, timeout: Duration) -> Result<Option<ServerMessage>, ClientError> {
        self.endpoint.poll(timeout)
    }

    /// Asks the server to cancel a request. Its own reply still arrives.
    pub fn cancel(&mut self, id: RequestId) -> Result<(), ClientError> {
        drop(id);
        Err(self.endpoint.refusal())
    }

    /// Subscribes to events. Without `topics` every topic of the scopes is delivered.
    pub fn subscribe(
        &mut self,
        scopes: Vec<EventScope>,
        topics: Option<Vec<EventTopic>>,
    ) -> Result<SubscriptionId, ClientError> {
        drop((scopes, topics));
        Err(self.endpoint.refusal())
    }

    /// Closes a subscription.
    pub fn unsubscribe(&mut self, id: SubscriptionId) -> Result<(), ClientError> {
        drop(id);
        Err(self.endpoint.refusal())
    }

    /// Reads a job of this session.
    pub fn job_status(&mut self, id: JobId) -> Result<JobInfo, ClientError> {
        drop(id);
        Err(self.endpoint.refusal())
    }

    /// Asks the server to cancel a job of this session.
    pub fn job_cancel(&mut self, id: JobId) -> Result<JobInfo, ClientError> {
        drop(id);
        Err(self.endpoint.refusal())
    }

    /// Ends the session. Succeeds when the server has ended it already.
    pub fn close(self) -> Result<(), ClientError> {
        // `Drop` closes the endpoint. Clients task 2 also calls `ServerCore::close_session` there
        // once a handshake can assign a session identifier.
        drop(self);
        Ok(())
    }
}

impl Drop for EmbeddedClient {
    fn drop(&mut self) {
        self.endpoint.close();
    }
}
