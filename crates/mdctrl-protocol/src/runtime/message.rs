//! Request, response and event envelopes.

use serde::{Deserialize, Serialize};

use crate::base::{DocumentPath, DurationMs, Reply, ViewGeneration};
use crate::error::{Validate, ValidationError, always_valid};
use crate::ids::{EventTopic, JobId, PluginId, PrimitiveId, RequestId, RunId};
use crate::value::Value;

/// Request envelope.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Request<P> {
    /// Client-generated identifier, unique within the session.
    pub id: RequestId,
    /// Requested primitive.
    pub primitive: PrimitiveId,
    /// Optional delivery settings.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub meta: Option<RequestMeta>,
    /// Primitive payload.
    pub payload: P,
}

/// Response envelope.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Response<P> {
    /// Identifier of the request.
    pub id: RequestId,
    /// Primitive of the request.
    pub primitive: PrimitiveId,
    /// Optional echoed values.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub meta: Option<ResponseMeta>,
    /// Outcome.
    pub reply: Reply<P>,
}

/// Event envelope.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Event<P> {
    /// Event name.
    pub topic: EventTopic,
    /// Object the event refers to.
    pub scope: EventScope,
    /// Event payload.
    pub payload: P,
}

/// Request with an undecoded payload.
pub type WireRequest = Request<Value>;
/// Response with an undecoded payload.
pub type WireResponse = Response<Value>;
/// Event with an undecoded payload.
pub type WireEvent = Event<Value>;

/// Delivery settings of a request.
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub struct RequestMeta {
    /// View generation, echoed in the response.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub generation: Option<ViewGeneration>,
    /// Requested time limit. The server applies its own maximum.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timeout_ms: Option<DurationMs>,
    /// Key that makes a repeated request return the first outcome.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub idempotency_key: Option<String>,
}

/// Values echoed in a response.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub struct ResponseMeta {
    /// View generation of the request.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub generation: Option<ViewGeneration>,
}

/// Object an event refers to and a subscription selects.
#[derive(Clone, Debug, Eq, PartialEq, Ord, PartialOrd, Hash, Serialize, Deserialize)]
#[serde(tag = "kind", content = "id", rename_all = "snake_case")]
pub enum EventScope {
    /// The current session.
    Session,
    /// The workspace.
    Workspace,
    /// One document.
    Document(DocumentPath),
    /// The search index.
    Index,
    /// Workspace health.
    Health,
    /// One job.
    Job(JobId),
    /// One agent run.
    Agent(RunId),
    /// One plugin.
    Plugin(PluginId),
}

always_valid!(ResponseMeta, EventScope);

impl Validate for RequestMeta {
    fn validate(&self) -> Result<(), ValidationError> {
        match &self.idempotency_key {
            Some(key) if key.is_empty() || key.chars().any(char::is_control) => {
                Err(ValidationError::invalid(
                    "idempotency key must not be empty or contain control characters",
                ))
            }
            _ => Ok(()),
        }
    }
}

impl<P: Validate> Validate for Request<P> {
    fn validate(&self) -> Result<(), ValidationError> {
        self.meta.validate()?;
        self.payload.validate()
    }
}

impl<P: Validate> Validate for Response<P> {
    fn validate(&self) -> Result<(), ValidationError> {
        Validate::validate(&self.reply)
    }
}

impl<P: Validate> Validate for Event<P> {
    fn validate(&self) -> Result<(), ValidationError> {
        self.payload.validate()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::base::ErrorInfo;
    use crate::ids::ErrorCode;
    use crate::runtime::{PingRequest, RequestMeta};

    fn request_id() -> RequestId {
        RequestId::new("r-1").unwrap()
    }

    #[test]
    fn envelopes_validate_their_meta_and_payload() {
        let valid = Request {
            id: request_id(),
            primitive: PrimitiveId::new("runtime.ping").unwrap(),
            meta: Some(RequestMeta {
                generation: Some(ViewGeneration(7)),
                timeout_ms: Some(DurationMs(10)),
                idempotency_key: Some("retry-1".to_owned()),
            }),
            payload: PingRequest {},
        };
        assert!(valid.validate().is_ok());

        let mut invalid = valid.clone();
        invalid.meta = Some(RequestMeta {
            idempotency_key: Some("bad\nkey".to_owned()),
            ..RequestMeta::default()
        });
        assert!(invalid.validate().is_err());

        let response = Response {
            id: request_id(),
            primitive: PrimitiveId::new("runtime.ping").unwrap(),
            meta: Some(ResponseMeta {
                generation: Some(ViewGeneration(7)),
            }),
            reply: Reply::success(Value::Null),
        };
        assert!(response.validate().is_ok());

        let error = ErrorInfo {
            code: ErrorCode::new("internal").unwrap(),
            message: "failed".to_owned(),
            retryable: false,
            details: None,
            hint: None,
        };
        let failed = Response::<Value> {
            reply: Reply::failure(error),
            ..response
        };
        assert!(failed.validate().is_ok());
    }

    #[test]
    fn event_scopes_use_tagged_wire_shape() {
        let cases = [
            (EventScope::Session, r#"{"kind":"session"}"#.to_owned()),
            (EventScope::Workspace, r#"{"kind":"workspace"}"#.to_owned()),
            (EventScope::Index, r#"{"kind":"index"}"#.to_owned()),
            (EventScope::Health, r#"{"kind":"health"}"#.to_owned()),
            (
                EventScope::Document(DocumentPath::new("docs/指南.md").unwrap()),
                r#"{"kind":"document","id":"docs/指南.md"}"#.to_owned(),
            ),
            (
                EventScope::Job(JobId::new("job-1").unwrap()),
                r#"{"kind":"job","id":"job-1"}"#.to_owned(),
            ),
            (
                EventScope::Agent(RunId::new("run-1").unwrap()),
                r#"{"kind":"agent","id":"run-1"}"#.to_owned(),
            ),
            (
                EventScope::Plugin(PluginId::new("plugin-1").unwrap()),
                r#"{"kind":"plugin","id":"plugin-1"}"#.to_owned(),
            ),
        ];
        for (scope, expected) in cases {
            let encoded = serde_json::to_string(&scope).unwrap();
            assert_eq!(encoded, expected);
            let decoded: EventScope = serde_json::from_str(&encoded).unwrap();
            assert_eq!(decoded, scope);
        }
        assert!(serde_json::from_str::<EventScope>(r#"{"kind":"unknown"}"#).is_err());
    }

    #[test]
    fn envelopes_omit_absent_meta_and_preserve_event_fields() {
        let request = Request {
            id: request_id(),
            primitive: PrimitiveId::new("runtime.ping").unwrap(),
            meta: None,
            payload: PingRequest {},
        };
        let value = serde_json::to_value(&request).unwrap();
        assert!(!value.as_object().unwrap().contains_key("meta"));

        let event = Event {
            topic: EventTopic::new("document.changed").unwrap(),
            scope: EventScope::Document(DocumentPath::new("a.md").unwrap()),
            payload: Value::Bool(true),
        };
        assert!(event.validate().is_ok());
        let encoded = serde_json::to_string(&event).unwrap();
        assert!(encoded.contains(r#""topic":"document.changed""#));
        assert!(encoded.contains(r#""kind":"document""#));
    }
}
