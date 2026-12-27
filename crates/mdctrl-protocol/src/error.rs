//! Validation primitives shared by every protocol type.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

/// Context-free structural validation of a protocol value.
///
/// Limits that depend on server configuration are checked by the helpers in
/// [`validate`](crate::validate) instead.
pub trait Validate {
    /// Checks the invariants that hold independently of any session or machine.
    fn validate(&self) -> Result<(), ValidationError>;
}

/// Category of a limit that a value exceeded.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LimitKind {
    /// Encoded size of one message.
    MessageBytes,
    /// Length of a document path.
    PathBytes,
    /// Length of a query string.
    QueryChars,
    /// Number of results in one page.
    ResultCount,
    /// Size of document metadata.
    MetadataBytes,
    /// Size of a media resource.
    ResourceBytes,
    /// Number of lines in one view.
    ViewLines,
    /// Nesting depth of an open value.
    ValueDepth,
    /// Length of a string inside an open value.
    ValueStringBytes,
    /// Number of elements in a collection inside an open value.
    ValueCollectionLen,
}

/// Failure reported by constructors and by [`Validate`].
#[derive(Clone, Debug, Eq, PartialEq, thiserror::Error)]
pub enum ValidationError {
    /// The value does not have the required shape.
    #[error("{message}")]
    Invalid {
        /// English description of the violated rule.
        message: String,
    },
    /// The value is well formed but too large.
    #[error("limit exceeded: {kind:?}")]
    LimitExceeded {
        /// The limit that was exceeded.
        kind: LimitKind,
    },
}

impl ValidationError {
    pub(crate) fn invalid(message: impl Into<String>) -> Self {
        Self::Invalid {
            message: message.into(),
        }
    }
}

impl<T: Validate> Validate for Option<T> {
    fn validate(&self) -> Result<(), ValidationError> {
        self.as_ref().map_or(Ok(()), Validate::validate)
    }
}

impl<T: Validate> Validate for Vec<T> {
    fn validate(&self) -> Result<(), ValidationError> {
        self.iter().try_for_each(Validate::validate)
    }
}

impl<K, V: Validate> Validate for BTreeMap<K, V> {
    fn validate(&self) -> Result<(), ValidationError> {
        self.values().try_for_each(Validate::validate)
    }
}

/// Implements [`Validate`] for types whose fields already enforce every rule.
macro_rules! always_valid {
    ($($name:ty),+ $(,)?) => {
        $(
            impl $crate::error::Validate for $name {
                fn validate(&self) -> Result<(), $crate::error::ValidationError> {
                    Ok(())
                }
            }
        )+
    };
}

/// Implements [`Validate`] by delegating to the listed fields.
macro_rules! validate_fields {
    ($name:ty { $($field:ident),+ $(,)? }) => {
        impl $crate::error::Validate for $name {
            fn validate(&self) -> Result<(), $crate::error::ValidationError> {
                $( $crate::error::Validate::validate(&self.$field)?; )+
                Ok(())
            }
        }
    };
}

pub(crate) use {always_valid, validate_fields};
