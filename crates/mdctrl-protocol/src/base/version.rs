//! Versions and content fingerprints.

use std::fmt;

use serde::{Deserialize, Serialize};

use crate::error::{ValidationError, always_valid};

/// Semantic version of the protocol, negotiated during the handshake.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Hash, Serialize, Deserialize)]
pub struct ProtocolVersion {
    /// Incompatible revisions differ in this number.
    pub major: u16,
    /// Both sides use the lower minor.
    pub minor: u16,
}

impl ProtocolVersion {
    /// Version implemented by this crate.
    pub const CURRENT: Self = Self { major: 0, minor: 1 };
}

macro_rules! numeric_version {
    ($($(#[$meta:meta])* $name:ident($inner:ty)),+ $(,)?) => {
        $(
            $(#[$meta])*
            #[derive(
                Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Hash, Serialize, Deserialize,
            )]
            #[serde(transparent)]
            pub struct $name(pub $inner);

            always_valid!($name);
        )+
    };
}

numeric_version! {
    /// Structure version of the message envelope.
    WireSchemaVersion(u32),
    /// Structure version of the server's persistent state.
    WorkspaceSchemaVersion(u32),
    /// Monotonic publication number within one server run.
    DocumentRevision(u64),
    /// Version of the published index. Zero when no index exists.
    IndexVersion(u64),
    /// Client-owned view generation, echoed by the server as an opaque value.
    ViewGeneration(u64),
}

impl WireSchemaVersion {
    /// Envelope version implemented by this crate.
    pub const CURRENT: Self = Self(1);
}

macro_rules! fingerprint {
    ($($(#[$meta:meta])* $name:ident),+ $(,)?) => {
        $(
            $(#[$meta])*
            #[derive(Clone, Debug, Eq, PartialEq, Hash, Serialize, Deserialize)]
            #[serde(try_from = "String", into = "String")]
            pub struct $name(String);

            impl $name {
                /// Wraps a non-empty opaque fingerprint.
                pub fn new(value: impl Into<String>) -> Result<Self, ValidationError> {
                    let value = value.into();
                    if value.is_empty() {
                        return Err(ValidationError::invalid("fingerprint must not be empty"));
                    }
                    Ok(Self(value))
                }

                /// Returns the fingerprint as text.
                pub fn as_str(&self) -> &str {
                    &self.0
                }
            }

            impl TryFrom<String> for $name {
                type Error = ValidationError;

                fn try_from(value: String) -> Result<Self, Self::Error> {
                    Self::new(value)
                }
            }

            impl From<$name> for String {
                fn from(value: $name) -> Self {
                    value.0
                }
            }

            impl fmt::Display for $name {
                fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                    formatter.write_str(&self.0)
                }
            }

            always_valid!($name);
        )+
    };
}

fingerprint! {
    /// Identity of document content.
    DocumentFingerprint,
    /// Identity of a configuration layer.
    ConfigFingerprint,
}

/// Published version of a document.
#[derive(Clone, Debug, Eq, PartialEq, Hash, Serialize, Deserialize)]
pub struct DocumentVersion {
    /// Content identity.
    pub fingerprint: DocumentFingerprint,
    /// Publication order within one server run.
    pub revision: DocumentRevision,
}

impl DocumentVersion {
    /// Compares content identity and ignores the revision, as exact requests require.
    pub fn matches_fingerprint(&self, other: &Self) -> bool {
        self.fingerprint == other.fingerprint
    }
}

always_valid!(ProtocolVersion, DocumentVersion);
