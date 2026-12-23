//! Base values shared by every message.

pub mod error;
mod path;
mod range;
mod reply;
mod time;
mod version;

use serde::{Deserialize, Serialize};

pub use error::{ErrorInfo, ProtocolError, Warning};
pub use path::{DocumentPath, MAX_PATH_BYTES};
pub use range::{CoverageReason, PageInfo, PageRequest, SourcePosition, SourceSpan, Viewport};
pub use reply::Reply;
pub use time::{ByteSize, DurationMs, Timestamp};
pub use version::{
    ConfigFingerprint, DocumentFingerprint, DocumentRevision, DocumentVersion, IndexVersion,
    ProtocolVersion, ViewGeneration, WireSchemaVersion, WorkspaceSchemaVersion,
};

/// Whether a primitive controls the session or calls a service.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PrimitiveKind {
    /// A `runtime.*` primitive handled by the transport.
    Control,
    /// A primitive handled by a service.
    Service,
}

/// Effect of a service primitive on workspace state.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Access {
    /// Reads state.
    Read,
    /// Changes state.
    Write,
}

/// How a primitive delivers its result.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Execution {
    /// One request, one reply.
    Unary,
    /// Replies with `Accepted` and continues as a job.
    Job,
    /// Opens a stream of events.
    Subscription,
}

/// Kind of client that opened a session.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ClientKind {
    /// Terminal user interface.
    Tui,
    /// Command line.
    Cli,
    /// MCP host.
    Mcp,
    /// Test client.
    Test,
    /// Any other client.
    Other,
}

/// Subject on whose behalf a request runs.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Principal {
    /// The local user.
    User,
    /// An agent run.
    Agent,
    /// A plugin.
    Plugin,
    /// An MCP client.
    Mcp,
}
