//! Protocol-owned JSON value.

use std::collections::BTreeMap;
use std::fmt;

use serde::de::{self, MapAccess, SeqAccess, Visitor};
use serde::ser::{self, SerializeMap, SerializeSeq};
use serde::{Deserialize, Deserializer, Serialize, Serializer};

use crate::error::{Validate, ValidationError};

/// Largest integer that JSON peers can represent exactly.
const MAX_SAFE_INTEGER: i64 = (1 << 53) - 1;

/// Open JSON value with JSON-safe integers and finite floats.
///
/// The variants are public, so serialization and [`Validate`] both re-check numbers.
#[derive(Clone, Debug, PartialEq)]
pub enum Value {
    /// JSON `null`.
    Null,
    /// JSON boolean.
    Bool(bool),
    /// Integer within `-(2^53 - 1)..=(2^53 - 1)`.
    Integer(i64),
    /// Finite floating-point number.
    Float(f64),
    /// JSON string.
    String(String),
    /// JSON array.
    Array(Vec<Value>),
    /// JSON object with a deterministic key order.
    Object(BTreeMap<String, Value>),
}

impl Value {
    /// Builds an integer, rejecting values outside the JSON-safe range.
    pub fn integer(value: i64) -> Result<Self, ValidationError> {
        check_integer(value)?;
        Ok(Self::Integer(value))
    }

    /// Builds a float, rejecting NaN and infinities.
    pub fn float(value: f64) -> Result<Self, ValidationError> {
        check_float(value)?;
        Ok(Self::Float(value))
    }
}

pub(crate) fn check_integer(value: i64) -> Result<(), ValidationError> {
    if (-MAX_SAFE_INTEGER..=MAX_SAFE_INTEGER).contains(&value) {
        Ok(())
    } else {
        Err(ValidationError::invalid(
            "integer is outside the JSON-safe range",
        ))
    }
}

pub(crate) fn check_float(value: f64) -> Result<(), ValidationError> {
    if value.is_finite() {
        Ok(())
    } else {
        Err(ValidationError::invalid("float must be finite"))
    }
}

impl Validate for Value {
    fn validate(&self) -> Result<(), ValidationError> {
        match self {
            Self::Integer(value) => check_integer(*value),
            Self::Float(value) => check_float(*value),
            Self::Array(items) => items.validate(),
            Self::Object(entries) => entries.validate(),
            Self::Null | Self::Bool(_) | Self::String(_) => Ok(()),
        }
    }
}

impl Serialize for Value {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::Null => serializer.serialize_unit(),
            Self::Bool(value) => serializer.serialize_bool(*value),
            Self::Integer(value) => {
                check_integer(*value).map_err(ser::Error::custom)?;
                serializer.serialize_i64(*value)
            }
            Self::Float(value) => {
                check_float(*value).map_err(ser::Error::custom)?;
                serializer.serialize_f64(*value)
            }
            Self::String(value) => serializer.serialize_str(value),
            Self::Array(items) => {
                let mut sequence = serializer.serialize_seq(Some(items.len()))?;
                for item in items {
                    sequence.serialize_element(item)?;
                }
                sequence.end()
            }
            Self::Object(entries) => {
                let mut map = serializer.serialize_map(Some(entries.len()))?;
                for (key, value) in entries {
                    map.serialize_entry(key, value)?;
                }
                map.end()
            }
        }
    }
}

impl<'de> Deserialize<'de> for Value {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        deserializer.deserialize_any(ValueVisitor)
    }
}

struct ValueVisitor;

impl<'de> Visitor<'de> for ValueVisitor {
    type Value = Value;

    fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("a JSON value")
    }

    fn visit_unit<E: de::Error>(self) -> Result<Value, E> {
        Ok(Value::Null)
    }

    fn visit_none<E: de::Error>(self) -> Result<Value, E> {
        Ok(Value::Null)
    }

    fn visit_some<D: Deserializer<'de>>(self, deserializer: D) -> Result<Value, D::Error> {
        Value::deserialize(deserializer)
    }

    fn visit_bool<E: de::Error>(self, value: bool) -> Result<Value, E> {
        Ok(Value::Bool(value))
    }

    fn visit_i64<E: de::Error>(self, value: i64) -> Result<Value, E> {
        Value::integer(value).map_err(E::custom)
    }

    fn visit_u64<E: de::Error>(self, value: u64) -> Result<Value, E> {
        let value = i64::try_from(value).map_err(E::custom)?;
        self.visit_i64(value)
    }

    fn visit_f64<E: de::Error>(self, value: f64) -> Result<Value, E> {
        Value::float(value).map_err(E::custom)
    }

    fn visit_str<E: de::Error>(self, value: &str) -> Result<Value, E> {
        Ok(Value::String(value.to_owned()))
    }

    fn visit_string<E: de::Error>(self, value: String) -> Result<Value, E> {
        Ok(Value::String(value))
    }

    fn visit_seq<A: SeqAccess<'de>>(self, mut access: A) -> Result<Value, A::Error> {
        let mut items = Vec::new();
        while let Some(item) = access.next_element()? {
            items.push(item);
        }
        Ok(Value::Array(items))
    }

    fn visit_map<A: MapAccess<'de>>(self, mut access: A) -> Result<Value, A::Error> {
        let mut entries = BTreeMap::new();
        while let Some((key, value)) = access.next_entry()? {
            entries.insert(key, value);
        }
        Ok(Value::Object(entries))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_are_checked_on_every_path() {
        let limit = MAX_SAFE_INTEGER;
        assert!(Value::integer(limit).is_ok());
        assert!(Value::integer(limit + 1).is_err());
        assert!(Value::float(f64::NAN).is_err());
        assert!(Value::Integer(limit + 1).validate().is_err());
        assert!(Value::Float(f64::NAN).validate().is_err());
        assert!(Value::Float(f64::INFINITY).validate().is_err());
        assert!(serde_json::to_string(&Value::Float(f64::INFINITY)).is_err());
        assert!(serde_json::from_str::<Value>("9007199254740992").is_err());
        assert!(serde_json::from_str::<Value>("[1, {\"a\": -9007199254740991}]").is_ok());
        assert!(serde_json::from_str::<Value>("{\"a\": [1e999]}").is_err());
    }

    #[test]
    fn objects_serialize_in_key_order() {
        let value: Value = serde_json::from_str(r#"{"b":1,"a":[null,true,1.5,"x"]}"#).unwrap();
        assert_eq!(
            serde_json::to_string(&value).unwrap(),
            r#"{"a":[null,true,1.5,"x"],"b":1}"#
        );
    }
}
