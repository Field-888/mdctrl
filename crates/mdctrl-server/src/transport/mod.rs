//! Embedded transport: one in-process session without a thread of its own.
//!
//! The dispatcher delivers replies and events through the sinks defined in
//! [`dispatch`](crate::dispatch), and the client takes them on its own thread. The endpoint owns
//! the handshake, request and job tables, subscriptions and the bounded event queue.

mod embedded;
mod endpoint;
mod error;
mod event;
mod job;
mod request;
mod session;
mod subscription;

use std::sync::Arc;
use std::time::Instant;

use mdctrl_core::ErrorReport;

pub use embedded::{EmbeddedClient, ServerMessage};
use endpoint::Endpoint;
pub use error::ClientError;
use event::EventForwarder;

use crate::dispatch::{DispatchError, ServerCore, ServerError, internal};

/// Connects a client to the server core. The client starts before its handshake.
pub(crate) fn start(core: ServerCore) -> Result<(TransportHandle, EmbeddedClient), ErrorReport> {
    let endpoint = Arc::new_cyclic(|weak| Endpoint::new(core.clone(), weak.clone()));
    let forwarder = EventForwarder::new(Arc::downgrade(&endpoint));
    core.attach_events(Box::new(forwarder))
        .map_err(|error| match error {
            DispatchError::Closed => ErrorReport::new(ServerError::SessionClosed),
            DispatchError::Overloaded => internal(error),
        })?;
    let handle = TransportHandle {
        endpoint: Arc::clone(&endpoint),
    };
    Ok((handle, EmbeddedClient::new(endpoint)))
}

/// Server side of the transport. Only `ServerHandle` owns one.
pub(crate) struct TransportHandle {
    endpoint: Arc<Endpoint>,
}

impl TransportHandle {
    /// Stops accepting requests and announces the end of the session. Idempotent.
    pub(crate) fn begin_drain(&self) {
        self.endpoint.begin_drain();
    }

    /// Closes the channel. The client sees `Disconnected` from now on.
    ///
    /// The embedded transport has no threads, so the deadline is always met.
    pub(crate) fn stop(self, deadline: Instant) -> Result<(), ErrorReport> {
        let _ = deadline;
        self.endpoint.close();
        Ok(())
    }
}

#[cfg(test)]
impl TransportHandle {
    /// Changes who the open session belongs to. A real embedded client is always the user.
    pub(crate) fn set_principal(&self, principal: mdctrl_protocol::Principal) {
        self.endpoint.set_principal(principal);
    }
}

#[cfg(test)]
mod tests;
