//! Embedded transport: one in-process session without a thread of its own.
//!
//! The dispatcher delivers replies and events through the sinks defined in
//! [`dispatch`](crate::dispatch), and the client takes them on its own thread. Clients task 2 adds
//! the handshake and the request table, task 3 adds subscriptions, event queues and session jobs.

mod embedded;
mod endpoint;
mod error;

use std::sync::Arc;
use std::time::Instant;

use mdctrl_core::ErrorReport;

pub use embedded::{EmbeddedClient, ServerMessage};
use endpoint::{Endpoint, EventForwarder};
pub use error::ClientError;

use crate::dispatch::{DispatchError, ServerCore, ServerError, internal};

/// Connects a client to the server core. The client starts before its handshake.
pub(crate) fn start(core: ServerCore) -> Result<(TransportHandle, EmbeddedClient), ErrorReport> {
    let endpoint = Arc::new(Endpoint::new(&core));
    core.attach_events(Box::new(EventForwarder))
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
mod tests;
