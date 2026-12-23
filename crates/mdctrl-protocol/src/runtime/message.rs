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
