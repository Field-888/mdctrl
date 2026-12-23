//! Server ownership and shutdown.

use std::time::{Duration, Instant};

use mdctrl_core::ErrorReport;
use mdctrl_protocol::WorkspaceId;

use crate::transport::TransportHandle;

/// Upper bound for the whole shutdown.
const SHUTDOWN_LIMIT: Duration = Duration::from_secs(30);

/// Resources of a running server.
///
/// SV-02 adds the workspace lock, which must be released last. SV-03 adds the dispatcher and its
/// threads.
pub(super) struct RunningServer {
    pub transport: TransportHandle,
}

/// Owns a running server and the workspace lock.
///
/// Closing an [`EmbeddedClient`](crate::EmbeddedClient) ends its session only. The server stops
/// when [`shutdown`](Self::shutdown) is called. Dropping the handle does the same but cannot
/// report errors.
pub struct ServerHandle {
    workspace_id: WorkspaceId,
    running: Option<RunningServer>,
}

impl ServerHandle {
    pub(super) fn new(workspace_id: WorkspaceId, running: RunningServer) -> Self {
        Self {
            workspace_id,
            running: Some(running),
        }
    }

    /// Workspace served by this server.
    pub fn workspace_id(&self) -> &WorkspaceId {
        &self.workspace_id
    }

    /// Stops the server and waits for its threads.
    pub fn shutdown(mut self) -> Result<(), ErrorReport> {
        self.close_running()
    }

    /// Runs at most once, because it takes the resources.
    fn close_running(&mut self) -> Result<(), ErrorReport> {
        let Some(running) = self.running.take() else {
            return Ok(());
        };
        let deadline = Instant::now() + SHUTDOWN_LIMIT;
        running.transport.begin_drain();
        // SV-03: stop the dispatcher and join its threads here, before the channel closes.
        running.transport.stop(deadline)
        // SV-02: release the workspace lock here, only after every writing thread has ended.
    }
}

impl Drop for ServerHandle {
    fn drop(&mut self) {
        // SV-17: write a failure to the log. It cannot be returned from here.
        let _ = self.close_running();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::assembly::StartupMode;
    use crate::dispatch::testing::TestCore;
    use crate::{ClientError, transport};

    #[test]
    fn shutdown_stops_the_transport_and_keeps_client_close_valid() {
        let server = TestCore::new(StartupMode::Full, 8);
        let (transport, mut client) = transport::start(server.core.clone()).unwrap();
        let workspace_id = server.core.workspace_info().workspace_id;
        let handle = ServerHandle::new(workspace_id.clone(), RunningServer { transport });
        assert_eq!(handle.workspace_id(), &workspace_id);
        handle.shutdown().unwrap();
        assert!(matches!(
            client.poll(Duration::ZERO),
            Err(ClientError::Disconnected)
        ));
        client.close().unwrap();
    }

    #[test]
    fn dropping_the_handle_also_stops_the_transport() {
        let server = TestCore::new(StartupMode::Inspect, 8);
        let (transport, mut client) = transport::start(server.core.clone()).unwrap();
        let workspace_id = server.core.workspace_info().workspace_id;
        drop(ServerHandle::new(workspace_id, RunningServer { transport }));
        assert!(matches!(
            client.poll(Duration::ZERO),
            Err(ClientError::Disconnected)
        ));
    }
}
