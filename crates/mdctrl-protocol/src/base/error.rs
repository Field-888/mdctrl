//! Error and warning payloads.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::error::{LimitKind, ValidationError, validate_fields};
use crate::ids::{ErrorCode, PrimitiveId, string_constants};
use crate::value::Value;

string_constants! {
    ErrorCode;
    /// A message is malformed or violates a cross-field rule.
    INVALID_MESSAGE = "protocol.invalid_message",
    /// Protocol or wire versions are incompatible.
    VERSION_MISMATCH = "protocol.version_mismatch",
    /// The primitive is not in the current catalog.
    UNSUPPORTED_PRIMITIVE = "protocol.unsupported_primitive",
    /// A required server capability is missing.
    UNSUPPORTED_CAPABILITY = "protocol.unsupported_capability",
    /// A limit was exceeded.
    LIMIT_EXCEEDED = "protocol.limit_exceeded",
    /// Unexpected failure inside the server.
    INTERNAL = "internal",
}

/// Key under which additional errors are stored in [`ErrorInfo::details`].
const RELATED: &str = "related";

/// Error returned to a client.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ErrorInfo {
    /// Stable code. Clients branch on this value only.
    pub code: ErrorCode,
    /// English technical message.
    pub message: String,
    /// Whether the same request may succeed later.
    pub retryable: bool,
    /// Structured public context.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub details: Option<Value>,
    /// Suggested next step.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hint: Option<String>,
}

impl ErrorInfo {
    /// Stores additional errors in `details.related`, in order.
    ///
    /// Existing object details are kept. Non-object details cannot carry related errors and are
    /// reported as invalid.
    pub fn with_related(mut self, related: Vec<ErrorInfo>) -> Result<Self, ProtocolError> {
        if related.is_empty() {
            return Ok(self);
        }
        let mut entries = match self.details.take() {
            None => BTreeMap::new(),
            Some(Value::Object(entries)) => entries,
            Some(_) => {
                return Err(ProtocolError::InvalidMessage {
                    message: "error details must be an object".to_owned(),
                });
            }
        };
        let related = crate::codec::encode_value(&related)?;
        entries.insert(RELATED.to_owned(), related);
        self.details = Some(Value::Object(entries));
        Ok(self)
    }

    /// Reads the errors stored by [`ErrorInfo::with_related`].
    pub fn related(&self) -> Result<Vec<ErrorInfo>, ProtocolError> {
        match &self.details {
            Some(Value::Object(entries)) => entries
                .get(RELATED)
                .map_or_else(|| Ok(Vec::new()), crate::codec::decode_value),
            _ => Ok(Vec::new()),
        }
    }
}

/// Condition that does not change whether the operation succeeded.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Warning {
    /// Stable code.
    pub code: ErrorCode,
    /// English technical message.
    pub message: String,
    /// Structured public context.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub details: Option<Value>,
}

impl crate::error::Validate for ErrorInfo {
    fn validate(&self) -> Result<(), ValidationError> {
        if let Some(details) = &self.details {
            if !matches!(details, Value::Object(_)) {
                return Err(ValidationError::invalid("error details must be an object"));
            }
            crate::error::Validate::validate(details)?;
        }
        Ok(())
    }
}
validate_fields!(Warning { details });

/// Failure while encoding, decoding or checking a message.
#[derive(Debug, thiserror::Error)]
pub enum ProtocolError {
    /// The message does not match the expected type.
    #[error("invalid message: {message}")]
    InvalidMessage {
        /// English description.
        message: String,
    },
    /// The primitive is not in the current catalog.
    #[error("unsupported primitive: {primitive}")]
    UnsupportedPrimitive {
        /// The requested primitive.
        primitive: PrimitiveId,
    },
    /// A limit was exceeded.
    #[error("limit exceeded: {kind:?}")]
    LimitExceeded {
        /// The limit that was exceeded.
        kind: LimitKind,
    },
    /// A value could not be serialized.
    #[error("serialization failed: {source}")]
    Serialization {
        /// Underlying failure.
        #[source]
        source: Box<dyn std::error::Error + Send + Sync + 'static>,
    },
    /// A value violates its own invariants.
    #[error(transparent)]
    Validation(#[from] ValidationError),
}

impl ProtocolError {
    /// Maps the failure to its wire code.
    pub fn code(&self) -> ErrorCode {
        match self {
            Self::InvalidMessage { .. }
            | Self::Serialization { .. }
            | Self::Validation(ValidationError::Invalid { .. }) => INVALID_MESSAGE,
            Self::UnsupportedPrimitive { .. } => UNSUPPORTED_PRIMITIVE,
            Self::LimitExceeded { .. }
            | Self::Validation(ValidationError::LimitExceeded { .. }) => LIMIT_EXCEEDED,
        }
    }

    /// Converts the failure to a wire error. Protocol errors are never retryable.
    pub fn into_error_info(self) -> ErrorInfo {
        ErrorInfo {
            code: self.code(),
            message: self.to_string(),
            retryable: false,
            details: None,
            hint: None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::error::Validate;
    use crate::value::Value;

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
    fn related_errors_keep_order_and_error_info_shape() {
        let primary = error("internal");
        let related = vec![error("path.rejected"), error("document.not_found")];
        let combined = primary.with_related(related.clone()).unwrap();
        let decoded = combined.related().unwrap();
        assert_eq!(decoded, related);
        let value = combined.details.as_ref().unwrap();
        let Value::Object(entries) = value else {
            panic!("details must be an object");
        };
        let Some(Value::Array(items)) = entries.get(RELATED) else {
            panic!("related errors must be an array");
        };
        for item in items {
            let Value::Object(fields) = item else {
                panic!("related entry must be an object");
            };
            for field in ["code", "message", "retryable"] {
                assert!(fields.contains_key(field), "missing {field}");
            }
        }
        assert!(ErrorInfo::validate(&combined).is_ok());
    }

    #[test]
    fn error_fields_preserve_control_characters_for_k06() {
        let raw = "A\u{1b}B\u{07}C\u{7f}D\u{9b}E\u{202e}F\u{2066}G\rH\nI\u{2028}J\tK👨‍👩‍👧‍👦";
        let error = ErrorInfo {
            code: ErrorCode::new("internal").unwrap(),
            message: raw.to_owned(),
            retryable: false,
            details: None,
            hint: Some(raw.to_owned()),
        };
        let encoded = serde_json::to_string(&error).unwrap();
        let decoded: ErrorInfo = serde_json::from_str(&encoded).unwrap();
        assert_eq!(decoded.message, raw);
        assert_eq!(decoded.hint.as_deref(), Some(raw));
        assert_eq!(decoded.code, error.code);

        let warning = Warning {
            code: ErrorCode::new("history.lagged").unwrap(),
            message: raw.to_owned(),
            details: None,
        };
        let decoded: Warning =
            serde_json::from_str(&serde_json::to_string(&warning).unwrap()).unwrap();
        assert_eq!(decoded.message, raw);
    }

    #[test]
    fn related_errors_reject_non_object_details() {
        let primary = error("internal");
        let primary = ErrorInfo {
            details: Some(Value::String("not an object".to_owned())),
            ..primary
        };
        assert!(
            primary
                .clone()
                .with_related(vec![error("path.rejected")])
                .is_err()
        );
        assert!(primary.related().unwrap().is_empty());
    }

    #[test]
    fn warnings_and_error_details_are_validated() {
        let warning = Warning {
            code: ErrorCode::new("history.lagged").unwrap(),
            message: "history lags".to_owned(),
            details: Some(Value::Integer(1 << 53)),
        };
        assert!(warning.validate().is_err());
        let invalid_details = ErrorInfo {
            code: ErrorCode::new("internal").unwrap(),
            message: "failed".to_owned(),
            retryable: false,
            details: Some(Value::Integer(42)),
            hint: Some("retry".to_owned()),
        };
        assert!(invalid_details.validate().is_err());
        let valid = ErrorInfo {
            code: ErrorCode::new("internal").unwrap(),
            message: "failed".to_owned(),
            retryable: false,
            details: Some(Value::Object(BTreeMap::from([(
                "reason".to_owned(),
                Value::String("failed".to_owned()),
            )]))),
            hint: Some("retry".to_owned()),
        };
        assert!(valid.validate().is_ok());
    }
}
