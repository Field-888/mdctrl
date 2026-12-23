//! Failures of a command. Clients task 4 adds the exit codes and the output.

use mdctrl_protocol::ErrorInfo;
use mdctrl_server::ClientError;

/// Why a command could not use the server.
#[derive(Debug, thiserror::Error)]
pub(crate) enum CliFailure {
    /// The server could not start or stop.
    #[error("{}: {}", .0.code, .0.message)]
    Startup(ErrorInfo),
    /// The session failed.
    #[error(transparent)]
    Client(#[from] ClientError),
}
