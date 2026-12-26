//! Command failures, exit codes, and CLI-side error construction.

use std::collections::BTreeMap;
use std::io;

use mdctrl_protocol::domain::workspace;
use mdctrl_protocol::runtime::errors as runtime_errors;
use mdctrl_protocol::{ErrorCode, ErrorInfo, Value, Warning};
use mdctrl_server::ClientError;

use crate::cli::UsageError;

/// Failure of a command before a result envelope is written.
#[derive(Debug)]
pub(crate) enum CliFailure {
    /// Invalid command line; reported before any envelope.
    Usage(UsageError),
    /// Protocol, workspace, data, or runtime failure.
    Failed {
        /// Stable error information for the envelope and stderr.
        error: Box<ErrorInfo>,
        /// Warnings collected before the failure.
        warnings: Vec<Warning>,
    },
    /// The interrupt flag ended the command.
    Interrupted,
    /// Writing output failed.
    Io(io::Error),
}

impl CliFailure {
    /// Builds a failure with no warnings.
    pub(crate) fn from_error(error: ErrorInfo) -> Self {
        Self::Failed {
            error: Box::new(error),
            warnings: Vec::new(),
        }
    }

    /// Builds a failure, keeping warnings collected from previous replies.
    pub(crate) fn from_error_with_warnings(error: ErrorInfo, warnings: Vec<Warning>) -> Self {
        Self::Failed {
            error: Box::new(error),
            warnings,
        }
    }

    /// Maps a client call failure.
    pub(crate) fn from_client(error: ClientError, warnings: Vec<Warning>) -> Self {
        let error = match error {
            ClientError::Protocol(error) => error,
            ClientError::Timeout => local_timeout(),
            ClientError::Disconnected => session_closed(),
            ClientError::InvalidState(reason) => {
                internal(format!("invalid client state: {reason}"))
            }
        };
        Self::Failed {
            error: Box::new(error),
            warnings,
        }
    }

    /// Exit code of this failure.
    pub(crate) fn exit_code(&self) -> u8 {
        match self {
            Self::Usage(_) => 2,
            Self::Failed { error, .. } => exit_code_for(error),
            Self::Interrupted => 130,
            Self::Io(_) => 1,
        }
    }

    /// Error object for a JSON envelope, if this failure has one.
    pub(crate) fn error_info(&self) -> Option<ErrorInfo> {
        match self {
            Self::Usage(_) => None,
            Self::Failed { error, .. } => Some(error.as_ref().clone()),
            Self::Interrupted => Some(interrupted_error()),
            Self::Io(error) => Some(internal(format!("failed to write output: {error}"))),
        }
    }

    /// Warnings collected before the failure.
    pub(crate) fn warnings(&self) -> &[Warning] {
        match self {
            Self::Failed { warnings, .. } => warnings,
            Self::Usage(_) | Self::Interrupted | Self::Io(_) => &[],
        }
    }

    /// Returns the usage error when parsing failed.
    pub(crate) fn as_usage(&self) -> Option<&UsageError> {
        match self {
            Self::Usage(error) => Some(error),
            Self::Failed { .. } | Self::Interrupted | Self::Io(_) => None,
        }
    }
}

/// Maps an error code to the CLI exit code table.
pub(crate) fn exit_code_for(error: &ErrorInfo) -> u8 {
    let code = error.code.as_ref();
    if code.starts_with("workspace.") || matches!(code, "path.rejected" | "permission.denied") {
        3
    } else if matches!(
        code,
        "index.unavailable"
            | "index.busy"
            | "document.state_unknown"
            | "runtime.timeout"
            | "runtime.overloaded"
            | "runtime.session_closed"
    ) {
        4
    } else {
        1
    }
}

/// Builds the `path.rejected` error for lexical path failures.
pub(crate) fn path_rejected(message: &str) -> ErrorInfo {
    error_info(workspace::errors::PATH_REJECTED, message, false, None, None)
}

/// Builds an `internal` error for local invariants.
pub(crate) fn internal(message: impl Into<String>) -> ErrorInfo {
    let message = message.into();
    error_info(
        mdctrl_protocol::runtime::errors::INTERNAL,
        &message,
        false,
        None,
        None,
    )
}

/// Builds the synthetic local-wait timeout error.
pub(crate) fn local_timeout() -> ErrorInfo {
    let mut details = BTreeMap::new();
    details.insert("origin".to_owned(), Value::String("client_wait".to_owned()));
    ErrorInfo {
        code: runtime_errors::TIMEOUT,
        message: "local wait timed out before the server replied".to_owned(),
        retryable: true,
        details: Some(Value::Object(details)),
        hint: Some("the server may still finish the request; retry later".to_owned()),
    }
}

/// Builds the error for a closed session.
pub(crate) fn session_closed() -> ErrorInfo {
    error_info(
        runtime_errors::SESSION_CLOSED,
        "the session is closed",
        false,
        None,
        None,
    )
}

/// Builds the error for an interrupted command.
pub(crate) fn interrupted_error() -> ErrorInfo {
    error_info(
        runtime_errors::CANCELLED,
        "the command was interrupted",
        false,
        None,
        None,
    )
}

fn error_info(
    code: ErrorCode,
    message: &str,
    retryable: bool,
    details: Option<Value>,
    hint: Option<&str>,
) -> ErrorInfo {
    ErrorInfo {
        code,
        message: message.to_owned(),
        retryable,
        details,
        hint: hint.map(str::to_owned),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn error(code: &str) -> ErrorInfo {
        ErrorInfo {
            code: ErrorCode::new(code).unwrap(),
            message: "failed".to_owned(),
            retryable: false,
            details: None,
            hint: None,
        }
    }

    #[test]
    fn exit_codes_follow_the_error_categories() {
        assert_eq!(exit_code_for(&error("workspace.not_found")), 3);
        assert_eq!(exit_code_for(&error("path.rejected")), 3);
        assert_eq!(exit_code_for(&error("permission.denied")), 3);
        assert_eq!(exit_code_for(&error("index.unavailable")), 4);
        assert_eq!(exit_code_for(&error("index.busy")), 4);
        assert_eq!(exit_code_for(&error("document.state_unknown")), 4);
        assert_eq!(exit_code_for(&error("runtime.timeout")), 4);
        assert_eq!(exit_code_for(&error("runtime.overloaded")), 4);
        assert_eq!(exit_code_for(&error("runtime.session_closed")), 4);
        assert_eq!(exit_code_for(&error("protocol.invalid_message")), 1);
        assert_eq!(exit_code_for(&error("runtime.cancelled")), 1);
        assert_eq!(exit_code_for(&error("internal")), 1);
    }

    #[test]
    fn client_timeout_is_marked_as_a_local_wait() {
        let failure = CliFailure::from_client(ClientError::Timeout, Vec::new());
        assert_eq!(failure.exit_code(), 4);
        let info = failure.error_info().unwrap();
        assert_eq!(info.code, runtime_errors::TIMEOUT);
        assert!(info.retryable);
        assert!(info.message.contains("local wait"));
        assert!(matches!(info.details, Some(Value::Object(_))));
    }

    #[test]
    fn server_timeout_keeps_the_server_error_without_a_local_marker() {
        let server_error = ErrorInfo {
            code: runtime_errors::TIMEOUT,
            message: "the server timed out".to_owned(),
            retryable: true,
            details: Some(Value::String("server".to_owned())),
            hint: None,
        };
        let failure = CliFailure::from_error_with_warnings(server_error.clone(), Vec::new());
        assert_eq!(failure.exit_code(), 4);
        let info = failure.error_info().unwrap();
        assert_eq!(info, server_error);
        assert_eq!(info.message, "the server timed out");
    }

    #[test]
    fn client_failures_map_to_the_expected_exit_codes() {
        assert_eq!(
            CliFailure::from_client(ClientError::Disconnected, Vec::new()).exit_code(),
            4
        );
        assert_eq!(
            CliFailure::from_client(ClientError::Protocol(error("workspace.locked")), Vec::new())
                .exit_code(),
            3
        );
        assert_eq!(
            CliFailure::from_client(ClientError::InvalidState("closed"), Vec::new()).exit_code(),
            1
        );
        assert_eq!(CliFailure::Interrupted.exit_code(), 130);
        assert_eq!(
            CliFailure::Interrupted.error_info().unwrap().code,
            runtime_errors::CANCELLED
        );
        assert_eq!(CliFailure::Usage(UsageError::default()).exit_code(), 2);
    }

    #[test]
    fn internal_timeout_and_path_helpers_have_stable_codes() {
        assert_eq!(internal("boom").code, runtime_errors::INTERNAL);
        assert_eq!(path_rejected("bad").code, workspace::errors::PATH_REJECTED);
        assert_eq!(session_closed().code, runtime_errors::SESSION_CLOSED);
        assert_eq!(interrupted_error().code, runtime_errors::CANCELLED);
    }
}
