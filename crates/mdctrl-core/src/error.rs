//! Error contract shared by every core module.

use std::collections::BTreeMap;
use std::error::Error;
use std::fmt;

use mdctrl_protocol::{DocumentVersion, ErrorCode, Value};

/// Error with a stable code and public context.
pub trait CoreError: Error + Send + Sync {
    /// Stable wire code.
    fn code(&self) -> ErrorCode;

    /// Public context. Never contains absolute paths, credentials or process handles.
    fn details(&self) -> Option<Value>;
}

/// One or more errors in the order they occurred. Never empty.
pub struct ErrorReport {
    first: Box<dyn CoreError>,
    rest: Vec<Box<dyn CoreError>>,
}

impl ErrorReport {
    /// Creates a report with its primary error.
    pub fn new<E: CoreError + 'static>(error: E) -> Self {
        Self {
            first: Box::new(error),
            rest: Vec::new(),
        }
    }

    /// Appends a related error.
    pub fn push<E: CoreError + 'static>(&mut self, error: E) {
        self.rest.push(Box::new(error));
    }

    /// Number of errors, at least one.
    #[expect(
        clippy::len_without_is_empty,
        reason = "a report always has at least one entry"
    )]
    pub fn len(&self) -> usize {
        1 + self.rest.len()
    }

    /// Returns the first error.
    pub fn primary(&self) -> &(dyn CoreError + 'static) {
        self.first.as_ref()
    }

    /// Iterates over all errors, primary first.
    pub fn entries(&self) -> impl Iterator<Item = &(dyn CoreError + 'static)> + '_ {
        std::iter::once(&self.first)
            .chain(&self.rest)
            .map(|entry| entry.as_ref())
    }
}

impl fmt::Debug for ErrorReport {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.debug_list().entries(self.entries()).finish()
    }
}

/// Boxed cause that keeps its own message and source chain.
#[derive(Debug)]
pub struct ErrorSource(Box<dyn Error + Send + Sync>);

impl ErrorSource {
    /// Wraps a cause.
    pub fn new(source: impl Into<Box<dyn Error + Send + Sync>>) -> Self {
        Self(source.into())
    }
}

impl fmt::Display for ErrorSource {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(formatter)
    }
}

impl Error for ErrorSource {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        self.0.source()
    }
}

/// Builds an object value.
pub(crate) fn object<const N: usize>(entries: [(&str, Value); N]) -> Value {
    Value::Object(BTreeMap::from(
        entries.map(|(key, value)| (key.to_owned(), value)),
    ))
}

/// Converts displayable context to a string value.
pub(crate) fn text(value: impl fmt::Display) -> Value {
    Value::String(value.to_string())
}

/// Converts a counter to an integer, or to text outside the JSON-safe range.
pub(crate) fn number(value: u64) -> Value {
    i64::try_from(value)
        .ok()
        .and_then(|integer| Value::integer(integer).ok())
        .unwrap_or_else(|| text(value))
}

/// Describes a document version.
pub(crate) fn version(value: &DocumentVersion) -> Value {
    object([
        ("fingerprint", text(&value.fingerprint)),
        ("revision", number(value.revision.0)),
    ])
}
