//! Stateless checks shared by servers and clients.

use crate::base::{ByteSize, DocumentPath};
pub use crate::error::Validate;
use crate::error::{LimitKind, ValidationError};
use crate::value::{Value, check_float, check_integer};

/// Limits applied to an open [`Value`].
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ValueLimits {
    /// Deepest allowed nesting. A scalar has depth 1.
    pub max_depth: u32,
    /// Longest allowed string or object key.
    pub max_string_bytes: ByteSize,
    /// Largest allowed array or object.
    pub max_collection_len: u32,
}

/// Checks numbers and limits of an open value.
pub fn check_value(value: &Value, limits: &ValueLimits) -> Result<(), ValidationError> {
    check_nested(value, limits, limits.max_depth)
}

fn check_nested(
    value: &Value,
    limits: &ValueLimits,
    remaining_depth: u32,
) -> Result<(), ValidationError> {
    let Some(remaining_depth) = remaining_depth.checked_sub(1) else {
        return exceeded(LimitKind::ValueDepth);
    };
    let check_len = |len: usize| {
        if u32::try_from(len).is_ok_and(|len| len <= limits.max_collection_len) {
            Ok(())
        } else {
            exceeded(LimitKind::ValueCollectionLen)
        }
    };
    let check_text = |text: &str| {
        check_bytes(
            text.len(),
            limits.max_string_bytes,
            LimitKind::ValueStringBytes,
        )
    };
    match value {
        Value::Null | Value::Bool(_) => Ok(()),
        Value::Integer(value) => check_integer(*value),
        Value::Float(value) => check_float(*value),
        Value::String(text) => check_text(text),
        Value::Array(items) => {
            check_len(items.len())?;
            items
                .iter()
                .try_for_each(|item| check_nested(item, limits, remaining_depth))
        }
        Value::Object(entries) => {
            check_len(entries.len())?;
            entries.iter().try_for_each(|(key, value)| {
                check_text(key)?;
                check_nested(value, limits, remaining_depth)
            })
        }
    }
}

/// Checks the encoded size of a message.
pub fn check_message_size(size: usize, limit: ByteSize) -> Result<(), ValidationError> {
    check_bytes(size, limit, LimitKind::MessageBytes)
}

/// Checks the number of results in a page.
pub fn check_result_count(count: usize, limit: u32) -> Result<(), ValidationError> {
    if u32::try_from(count).is_ok_and(|count| count <= limit) {
        Ok(())
    } else {
        exceeded(LimitKind::ResultCount)
    }
}

/// Checks the path prefix used by `document.list`, `search.query` and `search.find`.
///
/// An empty prefix selects the whole workspace. After removing at most one trailing `/`, any other
/// prefix must be a valid [`DocumentPath`]. Callers report a failure as `path.rejected`.
pub fn validate_path_prefix(prefix: &str) -> Result<(), ValidationError> {
    if prefix.is_empty() {
        return Ok(());
    }
    DocumentPath::new(prefix.strip_suffix('/').unwrap_or(prefix)).map(|_| ())
}

fn check_bytes(size: usize, limit: ByteSize, kind: LimitKind) -> Result<(), ValidationError> {
    if u64::try_from(size).is_ok_and(|size| size <= limit.0) {
        Ok(())
    } else {
        exceeded(kind)
    }
}

fn exceeded(kind: LimitKind) -> Result<(), ValidationError> {
    Err(ValidationError::LimitExceeded { kind })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn path_prefixes_keep_their_trailing_separator_meaning() {
        for valid in ["", "docs", "docs/", "docs/dev", "docs/设计/"] {
            let original = valid.to_owned();
            assert!(validate_path_prefix(valid).is_ok(), "{valid}");
            assert_eq!(valid, original);
        }
        for invalid in [
            "/docs",
            "docs//",
            "../docs",
            "..\\docs",
            "docs\\..\\x",
            ".git/",
            "/",
            "C:/docs",
            "C:\\docs",
        ] {
            assert!(validate_path_prefix(invalid).is_err(), "{invalid}");
        }
        let too_long = "a".repeat(crate::base::MAX_PATH_BYTES + 1);
        assert_eq!(
            validate_path_prefix(&too_long),
            Err(ValidationError::LimitExceeded {
                kind: LimitKind::PathBytes
            })
        );
    }

    #[test]
    fn open_values_respect_every_limit() {
        let limits = ValueLimits {
            max_depth: 2,
            max_string_bytes: ByteSize(3),
            max_collection_len: 1,
        };
        let text = |text: &str| Value::String(text.to_owned());
        let kind = |value: Value| match check_value(&value, &limits) {
            Err(ValidationError::LimitExceeded { kind }) => Some(kind),
            _ => None,
        };
        assert_eq!(kind(Value::Array(vec![text("abc")])), None);
        assert_eq!(kind(text("abcd")), Some(LimitKind::ValueStringBytes));
        assert_eq!(
            kind(Value::Array(vec![Value::Null, Value::Null])),
            Some(LimitKind::ValueCollectionLen)
        );
        assert_eq!(
            kind(Value::Array(vec![Value::Array(vec![Value::Null])])),
            Some(LimitKind::ValueDepth)
        );
        assert_eq!(
            kind(Value::Object([("abcd".to_owned(), Value::Null)].into())),
            Some(LimitKind::ValueStringBytes)
        );
        let scalar_limits = ValueLimits {
            max_depth: 1,
            max_string_bytes: ByteSize(3),
            max_collection_len: 1,
        };
        assert!(check_value(&Value::Null, &scalar_limits).is_ok());
        assert_eq!(
            check_value(
                &Value::Array(vec![Value::Null]),
                &ValueLimits {
                    max_depth: 0,
                    ..scalar_limits
                }
            ),
            Err(ValidationError::LimitExceeded {
                kind: LimitKind::ValueDepth
            })
        );
        assert!(check_message_size(5, ByteSize(4)).is_err());
        assert!(check_result_count(4, 4).is_ok());
    }
}
