//! Server ownership and shutdown.

use std::time::{Duration, Instant};

use mdctrl_core::{CoreError, ErrorReport};
use mdctrl_protocol::base::error::INTERNAL;
use mdctrl_protocol::{ErrorCode, Value, WorkspaceId};

use super::threads::Threads;
use crate::dispatch::ServerCore;
use crate::logging::{LOG_THREAD, LogEnd, LogHandle};
use crate::transport::TransportHandle;
use crate::workspace::{ServerFile, ServerState, WorkspaceLock};

/// Upper bound for the whole shutdown.
pub(super) const SHUTDOWN_LIMIT: Duration = Duration::from_secs(30);

/// Part of the limit that is left for the caller after the dispatcher stops waiting.
const RESERVED_SHARE: u32 = 20;

/// Time that the log gets at least, also when the other threads have used up the limit.
const LOG_TIME: Duration = Duration::from_secs(1);

/// Why a shutdown was not clean.
#[derive(Debug, Eq, PartialEq, thiserror::Error)]
pub(super) enum ShutdownError {
    /// Threads may still use the workspace, so it stays locked until the process ends.
    #[error("threads did not stop in time: {}", .0.join(", "))]
    Threads(Vec<String>),
    /// Every thread has ended and the lock is released, but a step failed.
    #[error("shutdown failed at: {stage}")]
    Cleanup { stage: &'static str },
}

impl CoreError for ShutdownError {
    fn code(&self) -> ErrorCode {
        INTERNAL
    }

    fn details(&self) -> Option<Value> {
        let (key, value) = match self {
            Self::Threads(names) => {
                let names = names.iter().cloned().map(Value::String).collect();
                ("threads", Value::Array(names))
            }
            Self::Cleanup { stage } => ("stage", Value::String((*stage).to_owned())),
        };
        Some(Value::Object([(key.to_owned(), value)].into()))
    }
}

/// Resources of a server that runs or is about to run.
///
/// The same shutdown releases a complete server and one whose startup failed halfway.
pub(super) struct RunningServer {
    /// Missing only while the server is being assembled.
    pub transport: Option<TransportHandle>,
    pub core: ServerCore,
    pub threads: Threads,
    pub server_file: ServerFile,
    pub lock: WorkspaceLock,
    pub log: LogHandle,
    /// Time allowed for the shutdown.
    pub limit: Duration,
}

impl RunningServer {
    /// Stops everything in the reverse order of the startup. The lock is released last, and only
    /// if no thread is left that could write to the workspace.
    fn close(mut self) -> Result<(), ShutdownError> {
        let started = Instant::now();
        let deadline = started + self.limit;
        let log = self.log.log().clone();
        log.info("the server is shutting down");
        let result = self.stop(deadline);
        match &result {
            Ok(()) => log.info_after("the server has stopped", started.elapsed()),
            Err(error) => log.error(&error.to_string()),
        }
        // Everything that writes to the log has ended or is given up, and the workspace is still
        // locked.
        let end = self.log.stop(deadline.max(Instant::now() + LOG_TIME));
        if end == LogEnd::Stuck || matches!(result, Err(ShutdownError::Threads(_))) {
            self.lock.leak_until_exit();
        } else {
            drop(self.lock);
        }
        match end {
            LogEnd::Written => result,
            LogEnd::Failed => result.and(Err(ShutdownError::Cleanup { stage: "logging" })),
            LogEnd::Stuck => {
                let mut names = match result {
                    Err(ShutdownError::Threads(names)) => names,
                    _ => Vec::new(),
                };
                names.push(LOG_THREAD.to_owned());
                Err(ShutdownError::Threads(names))
            }
        }
    }

    /// Ends everything that uses the workspace, except for the log.
    fn stop(&mut self, deadline: Instant) -> Result<(), ShutdownError> {
        let log = self.log.log().clone();
        let mut failed_stage = None;
        if let Some(transport) = &self.transport {
            transport.begin_drain();
        }
        self.server_file.write(ServerState::Draining, &log);
        // The dispatcher gives up a little earlier, so that it does not count as stuck itself.
        self.core
            .request_shutdown(deadline - self.limit / RESERVED_SHARE);
        let outcome = self.threads.wait(deadline);
        for name in &outcome.panicked {
            log.error(&format!("thread {name} panicked"));
            failed_stage.get_or_insert("threads");
        }
        if let Some(transport) = self.transport.take()
            && let Err(report) = transport.stop(deadline)
        {
            log.failed("the end of the transport", &report);
            failed_stage.get_or_insert("transport");
        }
        if !outcome.stuck.is_empty() {
            return Err(ShutdownError::Threads(outcome.stuck));
        }
        if let Err(error) = self.server_file.remove() {
            log.error(&format!("cannot remove server.json: {}", error.kind()));
            failed_stage.get_or_insert("server_file");
        }
        failed_stage.map_or(Ok(()), |stage| Err(ShutdownError::Cleanup { stage }))
    }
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

    /// Stops the server and waits for its threads, at most 30 seconds.
    ///
    /// An error does not tell whether the workspace is still locked. It stays locked until the
    /// process ends only if `details.threads` names threads that did not stop.
    pub fn shutdown(mut self) -> Result<(), ErrorReport> {
        self.close_running().map_err(ErrorReport::new)
    }

    /// Resources that startup completes step by step.
    pub(super) fn running_mut(&mut self) -> Option<&mut RunningServer> {
        self.running.as_mut()
    }

    /// Runs at most once, because it takes the resources.
    fn close_running(&mut self) -> Result<(), ShutdownError> {
        self.running.take().map_or(Ok(()), RunningServer::close)
    }
}

impl Drop for ServerHandle {
    fn drop(&mut self) {
        // The log tells what went wrong. Nobody else can be told.
        let _ = self.close_running();
    }
}
