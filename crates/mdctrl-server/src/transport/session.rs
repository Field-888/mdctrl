//! Session state and `runtime.hello` negotiation.

use std::collections::{BTreeMap, BTreeSet};
use std::time::Instant;

use mdctrl_protocol::runtime::{
    Hello, RuntimeLimits, ServerInfo, TerminalProfile, Welcome, WorkspaceInfo,
};
use mdctrl_protocol::{
    CapabilityId, ErrorInfo, PrimitiveId, PrimitiveRegistry, Principal, ProtocolError,
    ProtocolVersion, SessionId, Value, WireSchemaVersion, codec,
};

use super::error::{error_info, error_info_with_details, policy_error_info};
use crate::policy::{PolicyChecker, SessionContext};

/// Upper bound for completing the handshake after the session was created.
const HANDSHAKE_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(10);

/// Life cycle of the embedded session.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum SessionState {
    Handshaking,
    Active,
    Draining,
    Closed,
}

/// State and negotiated values of the single session.
pub(super) struct Session {
    pub state: SessionState,
    pub created_at: Instant,
    pub context: Option<SessionContext>,
    pub primitives: BTreeSet<PrimitiveId>,
    pub terminal: Option<TerminalProfile>,
    pub limits: RuntimeLimits,
    pub protocol: ProtocolVersion,
}

impl Session {
    pub(super) fn new(limits: RuntimeLimits) -> Self {
        Self {
            state: SessionState::Handshaking,
            created_at: Instant::now(),
            context: None,
            primitives: BTreeSet::new(),
            terminal: None,
            limits,
            protocol: ProtocolVersion::CURRENT,
        }
    }

    pub(super) fn timed_out(&self) -> bool {
        self.created_at.elapsed() > HANDSHAKE_TIMEOUT
    }
}

/// Values installed in the session after a successful handshake.
pub(super) struct Negotiated {
    pub welcome: Welcome,
    pub context: SessionContext,
    pub primitives: BTreeSet<PrimitiveId>,
    pub terminal: TerminalProfile,
    pub protocol: ProtocolVersion,
}

/// Validates `Hello` and produces the negotiated session values.
pub(super) fn negotiate(
    hello: &Hello,
    catalog: &PrimitiveRegistry,
    workspace: &WorkspaceInfo,
    session_id: SessionId,
    limits: RuntimeLimits,
    policy: &PolicyChecker,
    server: &ServerInfo,
) -> Result<Negotiated, ErrorInfo> {
    if hello.protocol.major != ProtocolVersion::CURRENT.major {
        let mut info = error_info(mdctrl_protocol::runtime::errors::VERSION_MISMATCH);
        info.message = format!(
            "protocol major {} is not supported; server uses {}",
            hello.protocol.major,
            ProtocolVersion::CURRENT.major
        );
        return Err(info);
    }
    if hello.wire_schema_version != WireSchemaVersion::CURRENT {
        let mut info = error_info(mdctrl_protocol::runtime::errors::VERSION_MISMATCH);
        info.message = format!(
            "wire schema version {} is not supported; server uses {}",
            hello.wire_schema_version.0,
            WireSchemaVersion::CURRENT.0
        );
        return Err(info);
    }
    if has_duplicates(&hello.required_primitives)
        || has_duplicates(&hello.optional_primitives)
        || has_duplicates(&hello.required_server_capabilities)
        || has_duplicates(&hello.optional_server_capabilities)
        || has_duplicates(&hello.client_capabilities)
        || overlap(&hello.required_primitives, &hello.optional_primitives)
        || overlap(
            &hello.required_server_capabilities,
            &hello.optional_server_capabilities,
        )
    {
        return Err(invalid(
            "hello lists must not contain duplicates or overlap",
        ));
    }

    let mut catalog_ids = BTreeSet::new();
    for descriptor in catalog.descriptors() {
        catalog_ids.insert(descriptor.id.clone());
    }
    let missing_primitives: Vec<PrimitiveId> = hello
        .required_primitives
        .iter()
        .filter(|id| !catalog_ids.contains(*id))
        .cloned()
        .collect();
    if !missing_primitives.is_empty() {
        let details = missing_primitive_details(&missing_primitives);
        let mut info = error_info_with_details(
            mdctrl_protocol::runtime::errors::UNSUPPORTED_PRIMITIVE,
            details,
        );
        info.message = format!(
            "missing required primitives: {}",
            missing_primitives
                .iter()
                .map(ToString::to_string)
                .collect::<Vec<_>>()
                .join(", ")
        );
        return Err(info);
    }

    // MVP1 advertises no capabilities; any required capability is therefore missing.
    let server_capabilities = BTreeSet::new();
    let missing_capabilities: Vec<CapabilityId> = hello
        .required_server_capabilities
        .iter()
        .filter(|capability| !server_capabilities.contains(*capability))
        .cloned()
        .collect();
    if !missing_capabilities.is_empty() {
        let details = missing_capability_details(&missing_capabilities);
        let mut info = error_info_with_details(
            mdctrl_protocol::runtime::errors::UNSUPPORTED_CAPABILITY,
            details,
        );
        info.message = format!(
            "missing required server capabilities: {}",
            missing_capabilities
                .iter()
                .map(ToString::to_string)
                .collect::<Vec<_>>()
                .join(", ")
        );
        return Err(info);
    }
    let accepted_client_capabilities = BTreeSet::new();

    let negotiated_protocol = ProtocolVersion {
        major: hello.protocol.major,
        minor: hello.protocol.minor.min(ProtocolVersion::CURRENT.minor),
    };
    let context = SessionContext {
        session_id: session_id.clone(),
        workspace_id: workspace.workspace_id.clone(),
        principal: Principal::User,
        client_kind: hello.client.kind,
        server_capabilities: server_capabilities.clone(),
        client_capabilities: accepted_client_capabilities.clone(),
    };

    for id in &hello.required_primitives {
        if let Some(descriptor) = catalog.get(id)
            && let Err(error) = policy.authorize(&context, descriptor)
        {
            return Err(policy_error_info(&error));
        }
    }

    let primitive_ids: Vec<PrimitiveId> = catalog
        .descriptors()
        .map(|descriptor| descriptor.id.clone())
        .collect();
    let primitives: BTreeSet<PrimitiveId> = primitive_ids.iter().cloned().collect();
    let welcome = Welcome {
        protocol: negotiated_protocol,
        wire_schema_version: WireSchemaVersion::CURRENT,
        session_id,
        server: server.clone(),
        workspace: workspace.clone(),
        principal: Principal::User,
        primitives: primitive_ids,
        server_capabilities: server_capabilities.into_iter().collect(),
        client_capabilities: accepted_client_capabilities.into_iter().collect(),
        limits,
    };
    Ok(Negotiated {
        welcome,
        context,
        primitives,
        terminal: hello.terminal.clone(),
        protocol: negotiated_protocol,
    })
}

fn invalid(message: &str) -> ErrorInfo {
    ProtocolError::InvalidMessage {
        message: message.to_owned(),
    }
    .into_error_info()
}

fn has_duplicates<T: PartialEq>(items: &[T]) -> bool {
    items
        .iter()
        .enumerate()
        .any(|(index, item)| items[..index].contains(item))
}

fn overlap<T: PartialEq>(left: &[T], right: &[T]) -> bool {
    left.iter().any(|item| right.contains(item))
}

fn missing_primitive_details(missing: &[PrimitiveId]) -> Option<Value> {
    let encoded = codec::encode_value(&missing.to_vec()).ok()?;
    Some(missing_value(encoded))
}

fn missing_capability_details(missing: &[CapabilityId]) -> Option<Value> {
    let encoded = codec::encode_value(&missing.to_vec()).ok()?;
    Some(missing_value(encoded))
}

fn missing_value(encoded: Value) -> Value {
    let mut entries = BTreeMap::new();
    entries.insert("missing".to_owned(), encoded);
    Value::Object(entries)
}
