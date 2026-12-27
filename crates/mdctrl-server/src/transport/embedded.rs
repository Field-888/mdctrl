//! Client half of the embedded transport.

use std::sync::Arc;
use std::time::{Duration, Instant};

use mdctrl_protocol::runtime::{Hello, JobInfo, Welcome};
use mdctrl_protocol::{
    ErrorInfo, EventScope, EventTopic, JobId, Primitive, Reply, Request, RequestId, RequestMeta,
    SubscriptionId, WireEvent, WireResponse, codec,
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
pub struct EmbeddedClient {
    endpoint: Arc<Endpoint>,
    next_request: u64,
}

impl EmbeddedClient {
    pub(super) fn new(endpoint: Arc<Endpoint>) -> Self {
        Self {
            endpoint,
            next_request: 1,
        }
    }

    /// Opens the session. Must be the first call.
    pub fn hello(&mut self, hello: Hello) -> Result<Welcome, ClientError> {
        self.endpoint.hello(hello)
    }

    /// Sends a request. The reply arrives through [`poll`](Self::poll).
    ///
    /// An error means that the request was not accepted and has no reply.
    pub fn request<P: Primitive>(
        &mut self,
        payload: P::Request,
        meta: RequestMeta,
    ) -> Result<RequestId, ClientError> {
        let id = self.alloc_request_id();
        let request = encode_request::<P>(&id, payload, meta)?;
        self.endpoint.submit_request(id.clone(), request)?;
        Ok(id)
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
        let started = Instant::now();
        let id = self.alloc_request_id();
        let request = encode_request::<P>(&id, payload, meta)?;
        self.endpoint.submit_request(id.clone(), request)?;
        self.endpoint.wait_for::<P>(&id, started, timeout)
    }

    /// Takes the next message, waiting up to `timeout`.
    pub fn poll(&mut self, timeout: Duration) -> Result<Option<ServerMessage>, ClientError> {
        self.endpoint.poll(timeout)
    }

    /// Asks the server to cancel a request. Its own reply still arrives.
    pub fn cancel(&mut self, id: RequestId) -> Result<(), ClientError> {
        self.endpoint.cancel(id)
    }

    /// Subscribes to events. Without `topics` every topic of the scopes is delivered.
    pub fn subscribe(
        &mut self,
        scopes: Vec<EventScope>,
        topics: Option<Vec<EventTopic>>,
    ) -> Result<SubscriptionId, ClientError> {
        self.endpoint.subscribe(scopes, topics)
    }

    /// Closes a subscription.
    pub fn unsubscribe(&mut self, id: SubscriptionId) -> Result<(), ClientError> {
        self.endpoint.unsubscribe(id)
    }

    /// Reads a job of this session.
    pub fn job_status(&mut self, id: JobId) -> Result<JobInfo, ClientError> {
        self.endpoint.job_status(id)
    }

    /// Asks the server to cancel a job of this session.
    pub fn job_cancel(&mut self, id: JobId) -> Result<JobInfo, ClientError> {
        self.endpoint.job_cancel(id)
    }

    /// Ends the session. Succeeds when the server has ended it already.
    pub fn close(self) -> Result<(), ClientError> {
        self.endpoint.close_session()
    }

    fn alloc_request_id(&mut self) -> RequestId {
        loop {
            let number = self.next_request;
            self.next_request = self.next_request.wrapping_add(1);
            if let Ok(id) = RequestId::new(format!("r-{number}")) {
                return id;
            }
        }
    }
}

impl Drop for EmbeddedClient {
    fn drop(&mut self) {
        let _ = self.endpoint.close_session();
    }
}

fn encode_request<P: Primitive>(
    id: &RequestId,
    payload: P::Request,
    meta: RequestMeta,
) -> Result<mdctrl_protocol::WireRequest, ClientError> {
    codec::encode_request::<P>(Request {
        id: id.clone(),
        primitive: P::descriptor().id.clone(),
        meta: Some(meta),
        payload,
    })
    .map_err(|error| ClientError::Protocol(error.into_error_info()))
}
