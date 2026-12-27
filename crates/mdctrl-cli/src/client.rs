//! Typed access to the embedded client.

use std::collections::HashMap;
use std::time::{Duration, Instant};

use mdctrl_protocol::runtime::{ClientInfo, Hello, RuntimeLimits, TerminalProfile, errors};
use mdctrl_protocol::{
    ClientKind, DurationMs, ErrorInfo, Primitive, PrimitiveId, ProtocolVersion, Reply, RequestId,
    RequestMeta, WireSchemaVersion,
};
use mdctrl_server::{ClientError, EmbeddedClient, ServerMessage};

/// What a command declares in its handshake.
#[derive(Clone, Debug)]
pub(crate) struct HelloProfile {
    pub kind: ClientKind,
    /// The handshake fails when one of these is missing.
    pub required: Vec<PrimitiveId>,
    pub optional: Vec<PrimitiveId>,
    pub terminal: TerminalProfile,
}

impl From<HelloProfile> for Hello {
    fn from(profile: HelloProfile) -> Self {
        Self {
            protocol: ProtocolVersion::CURRENT,
            wire_schema_version: WireSchemaVersion::CURRENT,
            client: ClientInfo {
                kind: profile.kind,
                name: "mdctrl".to_owned(),
                version: env!("CARGO_PKG_VERSION").to_owned(),
            },
            required_primitives: profile.required,
            optional_primitives: profile.optional,
            required_server_capabilities: Vec::new(),
            optional_server_capabilities: Vec::new(),
            client_capabilities: Vec::new(),
            terminal: profile.terminal,
        }
    }
}

/// Request whose response has not arrived.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct PendingRequest {
    pub primitive: PrimitiveId,
}

/// Active session.
pub(crate) struct EmbeddedClientAdapter {
    inner: EmbeddedClient,
    pending: HashMap<RequestId, PendingRequest>,
    limits: RuntimeLimits,
}

impl EmbeddedClientAdapter {
    /// Opens the session. A failure closes the client.
    pub(crate) fn handshake(
        mut client: EmbeddedClient,
        hello: HelloProfile,
    ) -> Result<Self, ClientError> {
        let welcome = client.hello(hello.into())?;
        Ok(Self {
            inner: client,
            pending: HashMap::new(),
            limits: welcome.limits,
        })
    }

    /// Sends a request and waits for its reply, at most until `deadline`.
    pub(crate) fn wait<P: Primitive>(
        &mut self,
        request: P::Request,
        deadline: Instant,
    ) -> Result<Reply<P::Reply>, ClientError> {
        let remaining = deadline.saturating_duration_since(Instant::now());
        let (server_limit, local_limit) = split_wait(remaining).ok_or(ClientError::Timeout)?;
        let meta = RequestMeta {
            timeout_ms: Some(server_limit),
            ..RequestMeta::default()
        };
        self.inner.request_wait::<P>(request, meta, local_limit)
    }

    /// Largest number of results the server allows in one page.
    pub(crate) fn max_results(&self) -> u32 {
        self.limits.max_results
    }

    /// Ends the session. The server keeps running.
    pub(crate) fn close(self) -> Result<(), ClientError> {
        self.inner.close()
    }
}

/// Asynchronous part of a session. Tests of the backend script it.
pub(crate) trait Session {
    /// Sends a request. The response arrives through [`poll`](Self::poll).
    fn call<P: Primitive>(
        &mut self,
        request: P::Request,
        meta: RequestMeta,
    ) -> Result<RequestId, ClientError>;

    /// Takes the next message, waiting up to `timeout`.
    fn poll(&mut self, timeout: Duration) -> Result<Option<ServerMessage>, ClientError>;

    /// Asks the server to cancel a request.
    fn cancel(&mut self, id: RequestId) -> Result<(), ClientError>;

    /// Identifiers of the requests without a response.
    fn pending(&self) -> Vec<RequestId>;
}

impl Session for EmbeddedClientAdapter {
    fn call<P: Primitive>(
        &mut self,
        request: P::Request,
        meta: RequestMeta,
    ) -> Result<RequestId, ClientError> {
        if self.pending.len() >= self.limits.max_inflight_requests as usize {
            return Err(ClientError::Protocol(overloaded()));
        }
        let id = self.inner.request::<P>(request, meta)?;
        let primitive = P::descriptor().id.clone();
        self.pending
            .insert(id.clone(), PendingRequest { primitive });
        Ok(id)
    }

    fn poll(&mut self, timeout: Duration) -> Result<Option<ServerMessage>, ClientError> {
        let message = self.inner.poll(timeout)?;
        if let Some(ServerMessage::Response(response)) = &message {
            let sent = self.pending.remove(&response.id);
            if sent.is_none_or(|sent| sent.primitive != response.primitive) {
                return Err(ClientError::InvalidState(
                    "a response does not match any request",
                ));
            }
        }
        Ok(message)
    }

    fn cancel(&mut self, id: RequestId) -> Result<(), ClientError> {
        self.inner.cancel(id)
    }

    fn pending(&self) -> Vec<RequestId> {
        self.pending.keys().cloned().collect()
    }
}

fn overloaded() -> ErrorInfo {
    ErrorInfo {
        code: errors::OVERLOADED,
        message: "too many open requests".to_owned(),
        retryable: true,
        details: None,
        hint: None,
    }
}

/// Splits the remaining time into the server timeout and the local wait.
///
/// The server gets up to 500 ms less, so its own timeout usually arrives before the local one.
/// Returns `None` when less than 2 ms remain.
fn split_wait(remaining: Duration) -> Option<(DurationMs, Duration)> {
    let millis = u64::try_from(remaining.as_millis()).unwrap_or(u64::MAX);
    if millis < 2 {
        return None;
    }
    let server = millis - (millis / 2).min(500);
    Some((DurationMs(server), Duration::from_millis(millis)))
}

#[cfg(test)]
mod tests {
    use mdctrl_protocol::domain::index::{IndexStatus, IndexStatusPrimitive, IndexStatusRequest};

    use super::*;

    #[test]
    fn the_server_times_out_before_the_local_wait() {
        let split = |millis| {
            split_wait(Duration::from_millis(millis))
                .map(|(server, local)| (server.0, local.as_millis()))
        };
        assert_eq!(split(0), None);
        assert_eq!(split(1), None);
        assert_eq!(split(2), Some((1, 2)));
        assert_eq!(split(500), Some((250, 500)));
        assert_eq!(split(30_000), Some((29_500, 30_000)));
    }

    #[test]
    fn waiting_returns_the_complete_typed_reply() {
        let _: fn(
            &mut EmbeddedClientAdapter,
            IndexStatusRequest,
            Instant,
        ) -> Result<Reply<IndexStatus>, ClientError> =
            EmbeddedClientAdapter::wait::<IndexStatusPrimitive>;
        assert!(overloaded().retryable);
    }
}
