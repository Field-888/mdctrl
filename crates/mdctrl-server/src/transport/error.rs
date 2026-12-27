//! Client errors and construction of wire errors.

use mdctrl_protocol::domain::workspace;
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
    let message = match code.as_ref() {
        "runtime.handshake_required" => "the session requires a handshake",
        "runtime.handshake_timeout" => "the handshake timed out",
        "runtime.session_closed" => "the session is closed",
        "runtime.cancelled" => "the request was cancelled",
        "runtime.timeout" => "the request timed out",
        "runtime.request_id_conflict" => "the request identifier is already in use",
        "runtime.request_in_progress" => {
            "a request with the same idempotency key is still in progress"
        }
        "runtime.request_not_found" => "the request is not in flight",
        "runtime.job_not_found" => "the job is unknown to this session",
        "runtime.subscription_not_found" => "the subscription is unknown to this session",
        "runtime.overloaded" => "the session has too many requests in flight",
        "protocol.invalid_message" => "the message is invalid",
        "protocol.version_mismatch" => "the protocol version is not compatible",
        "protocol.unsupported_primitive" => "the primitive is not supported",
        "protocol.unsupported_capability" => "a required capability is not supported",
        "protocol.limit_exceeded" => "a protocol limit was exceeded",
        "internal" => "internal server error",
        _ if code == workspace::errors::PERMISSION_DENIED => "permission denied",
        _ => "the session refused the request",
    };
    ErrorInfo {
        message: message.to_owned(),
        retryable: is_retryable(&code),
        details: None,
        hint: None,
        code,
    }
}

/// Builds a session error with the standard retry flag and extra details.
pub(super) fn error_info_with_details(code: ErrorCode, details: Option<Value>) -> ErrorInfo {
    ErrorInfo {
        details,
        ..error_info(code)
    }
}

/// Reply for a request that failed in the session layer.
pub(super) fn runtime_error<T>(code: ErrorCode, details: Option<Value>) -> Reply<T> {
    Reply::failure(error_info_with_details(code, details))
}

/// Reply for a malformed message.
pub(super) fn protocol_error<T>(error: ProtocolError) -> Reply<T> {
    Reply::failure(error.into_error_info())
}

/// Wire error for a policy denial.
pub(super) fn policy_error_info(error: &PolicyError) -> ErrorInfo {
    let code = match error {
        PolicyError::UnknownPrimitive { .. } => errors::UNSUPPORTED_PRIMITIVE,
        PolicyError::PrincipalDenied { .. }
        | PolicyError::CapabilityDenied { .. }
        | PolicyError::OwnershipDenied { .. }
        | PolicyError::ApprovalDenied { .. } => workspace::errors::PERMISSION_DENIED,
    };
    ErrorInfo {
        message: error.to_string(),
        ..error_info(code)
    }
}

/// Reply for a denied request.
pub(super) fn policy_error<T>(error: PolicyError) -> Reply<T> {
    Reply::failure(policy_error_info(&error))
}
