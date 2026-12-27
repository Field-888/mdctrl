//! Error codes of session control.

use crate::ids::{ErrorCode, string_constants};

pub use crate::base::error::{
    INTERNAL, INVALID_MESSAGE, LIMIT_EXCEEDED, UNSUPPORTED_CAPABILITY, UNSUPPORTED_PRIMITIVE,
    VERSION_MISMATCH,
};

string_constants! {
    ErrorCode;
    /// A request arrived before the handshake.
    HANDSHAKE_REQUIRED = "runtime.handshake_required",
    /// The handshake took too long.
    HANDSHAKE_TIMEOUT = "runtime.handshake_timeout",
    /// The session is closing or closed.
    SESSION_CLOSED = "runtime.session_closed",
    /// The request was cancelled.
    CANCELLED = "runtime.cancelled",
    /// The request exceeded its deadline.
    TIMEOUT = "runtime.timeout",
    /// The request identifier is already in use.
    REQUEST_ID_CONFLICT = "runtime.request_id_conflict",
    /// A request with the same idempotency key is still running.
    REQUEST_IN_PROGRESS = "runtime.request_in_progress",
    /// The request is unknown or already answered.
    REQUEST_NOT_FOUND = "runtime.request_not_found",
    /// The job is unknown to this session.
    JOB_NOT_FOUND = "runtime.job_not_found",
    /// The subscription is unknown to this session.
    SUBSCRIPTION_NOT_FOUND = "runtime.subscription_not_found",
    /// Too many requests are in flight.
    OVERLOADED = "runtime.overloaded",
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn runtime_error_codes_are_valid_error_codes() {
        let codes = [
            HANDSHAKE_REQUIRED,
            HANDSHAKE_TIMEOUT,
            SESSION_CLOSED,
            CANCELLED,
            TIMEOUT,
            REQUEST_ID_CONFLICT,
            REQUEST_IN_PROGRESS,
            REQUEST_NOT_FOUND,
            JOB_NOT_FOUND,
            SUBSCRIPTION_NOT_FOUND,
            OVERLOADED,
            INTERNAL,
            INVALID_MESSAGE,
            LIMIT_EXCEEDED,
            UNSUPPORTED_CAPABILITY,
            UNSUPPORTED_PRIMITIVE,
            VERSION_MISMATCH,
        ];
        for code in codes {
            assert_eq!(ErrorCode::new(code.as_ref()).unwrap(), code);
        }
    }
}
