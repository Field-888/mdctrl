//! Client errors and construction of wire errors.

use mdctrl_protocol::runtime::errors;
use mdctrl_protocol::{ErrorCode, ErrorInfo, ProtocolError, Reply, Value};

use crate::dispatch::is_retryable;
use crate::policy::PolicyError;

/// Local or session failure of an [`EmbeddedClient`](super::EmbeddedClient) call.
#[derive(Debug, thiserror::Error)]
pub enum ClientError {
    /// The server refused a control call, or a message failed validation.
    #[error("{}: {}", .0.code, .0.message)]
    Protocol(ErrorInfo),
    /// The session has ended.
    #[error("the session is closed")]
    Disconnected,
    /// The local wait expired. The server may still be working.
    #[error("timed out waiting for the server")]
    Timeout,
    /// The call is not possible in the current state.
    #[error("invalid client state: {0}")]
    InvalidState(&'static str),
}

/// Builds a session error with its standard message.
pub(super) fn error_info(code: ErrorCode) -> ErrorInfo {
    let message = if code == errors::HANDSHAKE_REQUIRED {
        "the session requires a handshake"
    } else if code == errors::SESSION_CLOSED {
        "the session is closed"
    } else {
        "the session refused the request"
    };
    ErrorInfo {
        message: message.to_owned(),
        retryable: is_retryable(&code),
        details: None,
        hint: None,
        code,
    }
}

/// Reply for a request that failed in the session layer.
#[cfg_attr(
    not(test),
    expect(dead_code, reason = "used by active sessions, clients task 2")
)]
pub(super) fn runtime_error<T>(code: ErrorCode, details: Option<Value>) -> Reply<T> {
    Reply::failure(ErrorInfo {
        details,
        ..error_info(code)
    })
}

/// Reply for a malformed message.
#[cfg_attr(
    not(test),
    expect(dead_code, reason = "used by active sessions, clients task 2")
)]
pub(super) fn protocol_error<T>(error: ProtocolError) -> Reply<T> {
    Reply::failure(error.into_error_info())
}

/// Reply for a denied request.
#[cfg_attr(
    not(test),
    expect(dead_code, reason = "used by active sessions, clients task 2")
)]
pub(super) fn policy_error<T>(error: PolicyError) -> Reply<T> {
    let code = match &error {
        PolicyError::UnknownPrimitive { .. } => errors::UNSUPPORTED_PRIMITIVE,
        PolicyError::PrincipalDenied { .. }
        | PolicyError::CapabilityDenied { .. }
        | PolicyError::OwnershipDenied { .. }
        | PolicyError::ApprovalDenied { .. } => {
            mdctrl_protocol::domain::workspace::errors::PERMISSION_DENIED
        }
    };
    Reply::failure(ErrorInfo {
        message: error.to_string(),
        ..error_info(code)
    })
}
