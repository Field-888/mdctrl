//! Shared protocol types for mdctrl.
//!
//! This crate is the only place where wire types are defined. Base values, envelopes, errors and
//! the primitive registry are re-exported from the crate root; domain payloads are reached through
//! [`domain`], and runtime control payloads through [`runtime`].

#![forbid(unsafe_code)]

pub mod base;
pub mod codec;
pub mod domain;
pub mod error;
pub mod ids;
pub mod registry;
pub mod runtime;
pub mod validate;
pub mod value;

pub use base::{
    Access, ByteSize, ClientKind, ConfigFingerprint, CoverageReason, DocumentFingerprint,
    DocumentPath, DocumentRevision, DocumentVersion, DurationMs, ErrorInfo, Execution,
    IndexVersion, MAX_PATH_BYTES, PageInfo, PageRequest, PrimitiveKind, Principal, ProtocolError,
    ProtocolVersion, Reply, SourcePosition, SourceSpan, Timestamp, ViewGeneration, Viewport,
    Warning, WireSchemaVersion, WorkspaceSchemaVersion,
};
pub use error::{LimitKind, Validate, ValidationError};
pub use ids::{
    AnchorId, BlockId, CapabilityId, ChangeId, ErrorCode, EventTopic, HistoryNodeId, JobId,
    PluginId, PrimitiveId, ProvenanceId, RequestId, ResourceId, RunId, SessionId, StyleToken,
    SubscriptionId, WorkspaceId,
};
pub use registry::{
    ApprovalPolicy, Deprecation, JobPrimitive, OwnershipPolicy, PayloadType, Policy, Primitive,
    PrimitiveDescriptor, PrimitiveRegistry,
};
pub use runtime::{
    Event, EventScope, Request, RequestMeta, Response, ResponseMeta, WireEvent, WireRequest,
    WireResponse,
};
pub use validate::ValueLimits;
pub use value::Value;
