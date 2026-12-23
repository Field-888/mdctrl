//! Payloads of simple control primitives.

use serde::{Deserialize, Serialize};

use super::handshake::{RuntimeLimits, ServerInfo};
use crate::base::{DurationMs, ProtocolVersion, Timestamp};
use crate::error::{always_valid, validate_fields};
use crate::ids::{CapabilityId, RequestId};
use crate::registry::PrimitiveDescriptor;

/// Empty payload of `runtime.ping`.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub struct PingRequest {}

/// Empty payload of `runtime.status`.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub struct StatusRequest {}

/// Empty payload of `runtime.catalog`.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub struct CatalogRequest {}

/// Reply of `runtime.ping`.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct Pong {
    /// Current server time.
    pub server_time: Timestamp,
}

/// Reply of `runtime.status`.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct ServerStatus {
    /// Protocol version of the server.
    pub protocol_version: ProtocolVersion,
    /// Server identity.
    pub server: ServerInfo,
    /// Time since start.
    pub uptime_ms: DurationMs,
    /// Number of open sessions.
    pub session_count: u32,
    /// Effective limits.
    pub limits: RuntimeLimits,
    /// Capabilities granted to the session.
    pub server_capabilities: Vec<CapabilityId>,
}

/// Reply of `runtime.catalog`.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct Catalog {
    /// Descriptors in identifier order.
    pub primitives: Vec<PrimitiveDescriptor>,
    /// Capabilities granted to the session.
    pub server_capabilities: Vec<CapabilityId>,
}

/// Request of `runtime.cancel`.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct CancelRequest {
    /// Request to cancel.
    pub request_id: RequestId,
}

/// Reply of `runtime.cancel`. The original request still receives its own reply.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct CancelResult {
    /// Request whose cancellation was accepted.
    pub request_id: RequestId,
}

always_valid!(
    PingRequest,
    StatusRequest,
    CatalogRequest,
    Pong,
    ServerStatus,
    CancelRequest,
    CancelResult,
);
validate_fields!(Catalog { primitives });
