//! Handshake payloads.

use serde::{Deserialize, Serialize};

use crate::base::{
    ByteSize, ClientKind, Principal, ProtocolVersion, WireSchemaVersion, WorkspaceSchemaVersion,
};
use crate::error::always_valid;
use crate::ids::{CapabilityId, PrimitiveId, SessionId, WorkspaceId};

/// First message of a session.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct Hello {
    /// Protocol version of the client.
    pub protocol: ProtocolVersion,
    /// Envelope version of the client.
    pub wire_schema_version: WireSchemaVersion,
    /// Client identity.
    pub client: ClientInfo,
    /// Primitives without which the client cannot work.
    pub required_primitives: Vec<PrimitiveId>,
    /// Primitives the client can use when present.
    pub optional_primitives: Vec<PrimitiveId>,
    /// Server capabilities without which the client cannot work.
    pub required_server_capabilities: Vec<CapabilityId>,
    /// Server capabilities the client can use when present.
    pub optional_server_capabilities: Vec<CapabilityId>,
    /// Capabilities the client offers.
    pub client_capabilities: Vec<CapabilityId>,
    /// Terminal properties.
    pub terminal: TerminalProfile,
}

/// Identity of a client program.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct ClientInfo {
    /// Kind of client.
    pub kind: ClientKind,
    /// Program name.
    pub name: String,
    /// Program version.
    pub version: String,
}

/// Terminal properties reported by the client.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct TerminalProfile {
    /// Width in cells.
    pub width: u32,
    /// Height in cells.
    pub height: u32,
    /// Cell width in pixels.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cell_width_px: Option<u32>,
    /// Cell height in pixels.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cell_height_px: Option<u32>,
    /// Supported colors.
    pub color_depth: ColorDepth,
    /// Supported image protocol.
    pub image_protocol: ImageProtocol,
    /// Background brightness.
    pub theme_mode: ThemeMode,
}

/// Colors a terminal can show.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ColorDepth {
    /// No color.
    Mono,
    /// 16 colors.
    Ansi16,
    /// 256 colors.
    Ansi256,
    /// 24-bit color.
    TrueColor,
}

/// Image protocol of a terminal.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ImageProtocol {
    /// No images.
    None,
    /// Unicode half blocks.
    HalfBlock,
    /// Kitty graphics.
    Kitty,
    /// Sixel graphics.
    Sixel,
    /// iTerm2 inline images.
    #[serde(rename = "iterm2")]
    ITerm2,
}

/// Background brightness of a terminal.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ThemeMode {
    /// Light background.
    Light,
    /// Dark background.
    Dark,
    /// Unknown, including values added by later versions.
    #[serde(other)]
    Unknown,
}

/// Successful handshake.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct Welcome {
    /// Negotiated protocol version.
    pub protocol: ProtocolVersion,
    /// Envelope version of the server.
    pub wire_schema_version: WireSchemaVersion,
    /// New session.
    pub session_id: SessionId,
    /// Server identity.
    pub server: ServerInfo,
    /// Workspace identity.
    pub workspace: WorkspaceInfo,
    /// Subject assigned to the session.
    pub principal: Principal,
    /// Every primitive in the catalog.
    pub primitives: Vec<PrimitiveId>,
    /// Capabilities granted to the session.
    pub server_capabilities: Vec<CapabilityId>,
    /// Client capabilities the server accepted.
    pub client_capabilities: Vec<CapabilityId>,
    /// Effective limits.
    pub limits: RuntimeLimits,
}

/// Identity of a server program.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct ServerInfo {
    /// Program name.
    pub name: String,
    /// Program version.
    pub version: String,
}

/// Identity of a workspace. The local path is never included.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct WorkspaceInfo {
    /// Workspace identifier.
    pub workspace_id: WorkspaceId,
    /// Version of the persistent state.
    pub schema_version: WorkspaceSchemaVersion,
    /// Name of the root directory.
    pub display_name: String,
}

/// Limits in effect for a session.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct RuntimeLimits {
    /// Largest encoded message.
    pub max_message_bytes: ByteSize,
    /// Most requests in flight.
    pub max_inflight_requests: u32,
    /// Most events waiting for the client.
    pub max_event_queue: u32,
    /// Most results in one page.
    pub max_results: u32,
    /// Most lines in one view.
    pub max_view_lines: u32,
}

always_valid!(
    Hello,
    ClientInfo,
    TerminalProfile,
    Welcome,
    ServerInfo,
    WorkspaceInfo,
    RuntimeLimits,
);
