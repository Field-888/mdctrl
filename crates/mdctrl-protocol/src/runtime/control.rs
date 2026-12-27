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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::error::Validate;
    use crate::registry::Primitive;
    use crate::runtime::PingPrimitive;

    #[test]
    fn empty_requests_serialize_as_empty_objects() {
        assert_eq!(serde_json::to_string(&PingRequest {}).unwrap(), "{}");
        assert_eq!(serde_json::to_string(&StatusRequest {}).unwrap(), "{}");
        assert_eq!(serde_json::to_string(&CatalogRequest {}).unwrap(), "{}");
    }

    #[test]
    fn catalog_validates_every_descriptor() {
        let mut descriptor = PingPrimitive::descriptor().clone();
        let mut catalog = Catalog {
            primitives: vec![descriptor.clone()],
            server_capabilities: Vec::new(),
        };
        assert!(catalog.validate().is_ok());

        descriptor.errors.push(descriptor.errors[0].clone());
        catalog.primitives = vec![descriptor];
        assert!(catalog.validate().is_err());
    }

    #[test]
    fn control_replies_round_trip() {
        let cancel = CancelRequest {
            request_id: crate::ids::RequestId::new("r-1").unwrap(),
        };
        let encoded = serde_json::to_string(&cancel).unwrap();
        assert_eq!(
            serde_json::from_str::<CancelRequest>(&encoded).unwrap(),
            cancel
        );
        let status = ServerStatus {
            protocol_version: ProtocolVersion::CURRENT,
            server: ServerInfo {
                name: "mdctrl-server".to_owned(),
                version: "0.1.0".to_owned(),
            },
            uptime_ms: DurationMs(5),
            session_count: 1,
            limits: RuntimeLimits {
                max_message_bytes: crate::base::ByteSize(1024),
                max_inflight_requests: 1,
                max_event_queue: 1,
                max_results: 1,
                max_view_lines: 1,
            },
            server_capabilities: Vec::new(),
        };
        let encoded = serde_json::to_string(&status).unwrap();
        assert_eq!(
            serde_json::from_str::<ServerStatus>(&encoded).unwrap(),
            status
        );
        let result = CancelResult {
            request_id: cancel.request_id,
        };
        assert_eq!(result.request_id.as_ref(), "r-1");
        let encoded = serde_json::to_string(&result).unwrap();
        assert_eq!(
            serde_json::from_str::<CancelResult>(&encoded).unwrap(),
            result
        );
    }
}
