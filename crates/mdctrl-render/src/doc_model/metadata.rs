//! Front matter parsing and metadata extraction.

use std::collections::BTreeMap;
use std::fmt;

use mdctrl_core::{DocumentLifecycle, TagSet};
use mdctrl_protocol::{Timestamp, Value};
use serde::de::{self, MapAccess, SeqAccess, Visitor};
use serde::{Deserialize, Deserializer};

use super::DocDiagnostic;
use super::diagnostic;
use crate::parse::FrontmatterFormat;
use crate::source::{ByteSpan, SourceError, SourceMap};

/// Largest accepted front matter content.
pub(crate) const MAX_METADATA_BYTES: usize = 64 * 1024;

const TITLE_KEY: &str = "title";
const TAGS_KEY: &str = "tags";
const LIFECYCLE_KEY: &str = "lifecycle";
const REVIEWED_AT_KEY: &str = "reviewed_at";
const OWNER_KEY: &str = "owner";

/// Front matter information gathered from the syntax tree.
#[derive(Clone, Copy, Debug)]
pub(crate) struct FrontmatterInput {
    /// Declared format.
    pub(crate) format: FrontmatterFormat,
    /// Content range without delimiters.
    pub(crate) content: ByteSpan,
    /// Complete block range including delimiters.
    pub(crate) span: ByteSpan,
}

/// Parses front matter and extracts typed metadata.
pub(crate) fn parse_metadata(
    source_map: &SourceMap,
    frontmatter: Option<FrontmatterInput>,
    diagnostics: &mut Vec<DocDiagnostic>,
) -> Result<super::DocMetadata, SourceError> {
    let mut metadata = super::DocMetadata::default();
    let Some(frontmatter) = frontmatter else {
        return Ok(metadata);
    };
    metadata.frontmatter_span = Some(frontmatter.span);
    if frontmatter.content.len() as usize > MAX_METADATA_BYTES {
        diagnostics.push(diagnostic::metadata_invalid(
            "front matter exceeds the 64 KiB metadata limit",
            Some(frontmatter.span),
        ));
        return Ok(metadata);
    }
    let raw = source_map.slice(frontmatter.content)?;
    let values = if raw.trim().is_empty() {
        BTreeMap::new()
    } else {
        match frontmatter.format {
            FrontmatterFormat::Yaml => parse_yaml(raw, frontmatter.span, diagnostics),
            FrontmatterFormat::Toml => parse_toml(raw, frontmatter.span, diagnostics),
        }
    };
    metadata.frontmatter = values;
    extract_fields(&mut metadata, frontmatter.span, diagnostics);
    Ok(metadata)
}

fn parse_yaml(
    raw: &str,
    span: ByteSpan,
    diagnostics: &mut Vec<DocDiagnostic>,
) -> BTreeMap<String, Value> {
    let value = match serde_saphyr::from_str_with_options::<RawValue>(raw, yaml_options()) {
        Ok(RawValue::Object(entries)) => entries,
        Ok(_) => {
            diagnostics.push(diagnostic::metadata_invalid(
                "front matter YAML root must be an object",
                Some(span),
            ));
            return BTreeMap::new();
        }
        Err(_) => {
            diagnostics.push(diagnostic::metadata_invalid(
                "front matter is not valid YAML",
                Some(span),
            ));
            return BTreeMap::new();
        }
    };
    let mut values = BTreeMap::new();
    for (key, value) in value {
        match raw_to_value(value) {
            Ok(value) => {
                values.insert(key, value);
            }
            Err(message) => diagnostics.push(diagnostic::metadata_invalid(
                format!("front matter field `{key}` is invalid: {message}"),
                Some(span),
            )),
        }
    }
    values
}

fn yaml_options() -> serde_saphyr::Options {
    let mut options = serde_saphyr::Options::default();
    options.emit_comments = false;
    options.duplicate_keys = serde_saphyr::DuplicateKeyPolicy::Error;
    options.merge_keys = serde_saphyr::MergeKeyPolicy::Error;
    options.reject_unsupported_tags = true;
    options.with_snippet = false;
    if let Some(budget) = options.budget.as_mut() {
        budget.max_reader_input_bytes = Some(MAX_METADATA_BYTES);
        budget.max_depth = 64;
        budget.flow_nesting_limit = 64;
        budget.max_documents = 1;
        budget.max_events = 32_768;
        budget.max_nodes = 16_384;
        budget.max_aliases = 64;
        budget.max_anchors = 64;
        budget.max_recorded_anchor_events = 4_096;
        budget.max_recorded_anchor_bytes = MAX_METADATA_BYTES;
        budget.max_total_scalar_bytes = MAX_METADATA_BYTES;
        budget.max_total_comment_bytes = MAX_METADATA_BYTES;
        budget.max_merge_keys = 0;
        budget.max_inclusion_depth = 0;
    }
    options
}

fn parse_toml(
    raw: &str,
    span: ByteSpan,
    diagnostics: &mut Vec<DocDiagnostic>,
) -> BTreeMap<String, Value> {
    let table: toml::Table = match toml::from_str(raw) {
        Ok(table) => table,
        Err(_) => {
            diagnostics.push(diagnostic::metadata_invalid(
                "front matter is not valid TOML",
                Some(span),
            ));
            return BTreeMap::new();
        }
    };
    let mut values = BTreeMap::new();
    for (key, value) in table {
        match toml_to_value(value) {
            Ok(value) => {
                values.insert(key, value);
            }
            Err(message) => diagnostics.push(diagnostic::metadata_invalid(
                format!("front matter field `{key}` is invalid: {message}"),
                Some(span),
            )),
        }
    }
    values
}

fn raw_to_value(value: RawValue) -> Result<Value, String> {
    match value {
        RawValue::Null => Ok(Value::Null),
        RawValue::Bool(value) => Ok(Value::Bool(value)),
        RawValue::Integer(value) => {
            let value = i64::try_from(value).map_err(|_| "integer is out of range".to_owned())?;
            Value::integer(value).map_err(|error| error.to_string())
        }
        RawValue::Float(value) => Value::float(value).map_err(|error| error.to_string()),
        RawValue::String(value) => Ok(Value::String(value)),
        RawValue::Array(items) => {
            let mut array = Vec::with_capacity(items.len());
            for item in items {
                array.push(raw_to_value(item)?);
            }
            Ok(Value::Array(array))
        }
        RawValue::Object(entries) => {
            let mut object = BTreeMap::new();
            for (key, value) in entries {
                object.insert(key, raw_to_value(value)?);
            }
            Ok(Value::Object(object))
        }
    }
}

fn toml_to_value(value: toml::Value) -> Result<Value, String> {
    match value {
        toml::Value::String(value) => Ok(Value::String(value)),
        toml::Value::Integer(value) => Value::integer(value).map_err(|error| error.to_string()),
        toml::Value::Float(value) => Value::float(value).map_err(|error| error.to_string()),
        toml::Value::Boolean(value) => Ok(Value::Bool(value)),
        toml::Value::Datetime(_) => Err("TOML datetime values are not supported".to_owned()),
        toml::Value::Array(items) => {
            let mut array = Vec::with_capacity(items.len());
            for item in items {
                array.push(toml_to_value(item)?);
            }
            Ok(Value::Array(array))
        }
        toml::Value::Table(entries) => {
            let mut object = BTreeMap::new();
            for (key, value) in entries {
                object.insert(key, toml_to_value(value)?);
            }
            Ok(Value::Object(object))
        }
    }
}

fn extract_fields(
    metadata: &mut super::DocMetadata,
    span: ByteSpan,
    diagnostics: &mut Vec<DocDiagnostic>,
) {
    if let Some(value) = metadata.frontmatter.get(TITLE_KEY) {
        match value {
            Value::String(title) if !title.trim().is_empty() => {
                metadata.title = Some(title.clone());
            }
            Value::String(_) => {}
            _ => diagnostics.push(diagnostic::metadata_invalid(
                "front matter field `title` must be a string",
                Some(span),
            )),
        }
    }

    let mut raw_tags = None;
    if let Some(value) = metadata.frontmatter.get(TAGS_KEY) {
        match value {
            Value::String(tag) => raw_tags = Some(vec![tag.clone()]),
            Value::Array(items) => {
                let mut tags = Vec::with_capacity(items.len());
                let valid = items.iter().all(|item| match item {
                    Value::String(tag) => {
                        tags.push(tag.clone());
                        true
                    }
                    _ => false,
                });
                if valid {
                    raw_tags = Some(tags);
                } else {
                    diagnostics.push(diagnostic::metadata_invalid(
                        "front matter field `tags` must be a string or an array of strings",
                        Some(span),
                    ));
                }
            }
            _ => diagnostics.push(diagnostic::metadata_invalid(
                "front matter field `tags` must be a string or an array of strings",
                Some(span),
            )),
        }
    }
    if let Some(raw_tags) = raw_tags {
        metadata.tags = TagSet::classify(&raw_tags).tags;
    }

    let state = match metadata.frontmatter.get(LIFECYCLE_KEY) {
        Some(Value::String(state)) => Some(state.clone()),
        Some(_) => {
            diagnostics.push(diagnostic::metadata_invalid(
                "front matter field `lifecycle` must be a string",
                Some(span),
            ));
            None
        }
        None => None,
    };
    let reviewed_at = match metadata.frontmatter.get(REVIEWED_AT_KEY) {
        Some(Value::String(value)) => match Timestamp::new(value.clone()) {
            Ok(timestamp) => Some(timestamp),
            Err(_) => {
                diagnostics.push(diagnostic::metadata_invalid(
                    "front matter field `reviewed_at` must be a canonical RFC 3339 UTC timestamp",
                    Some(span),
                ));
                None
            }
        },
        Some(_) => {
            diagnostics.push(diagnostic::metadata_invalid(
                "front matter field `reviewed_at` must be a string",
                Some(span),
            ));
            None
        }
        None => None,
    };
    let owner = match metadata.frontmatter.get(OWNER_KEY) {
        Some(Value::String(owner)) => Some(owner.clone()),
        Some(_) => {
            diagnostics.push(diagnostic::metadata_invalid(
                "front matter field `owner` must be a string",
                Some(span),
            ));
            None
        }
        None => None,
    };
    metadata.lifecycle = DocumentLifecycle::normalize(state.as_deref(), reviewed_at, owner);
}

enum RawValue {
    Null,
    Bool(bool),
    Integer(i128),
    Float(f64),
    String(String),
    Array(Vec<RawValue>),
    Object(BTreeMap<String, RawValue>),
}

impl<'de> Deserialize<'de> for RawValue {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        deserializer.deserialize_any(RawValueVisitor)
    }
}

struct RawValueVisitor;

impl<'de> Visitor<'de> for RawValueVisitor {
    type Value = RawValue;

    fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("a YAML value")
    }

    fn visit_unit<E>(self) -> Result<Self::Value, E> {
        Ok(RawValue::Null)
    }

    fn visit_none<E>(self) -> Result<Self::Value, E> {
        Ok(RawValue::Null)
    }

    fn visit_some<D>(self, deserializer: D) -> Result<Self::Value, D::Error>
    where
        D: Deserializer<'de>,
    {
        RawValue::deserialize(deserializer)
    }

    fn visit_bool<E>(self, value: bool) -> Result<Self::Value, E> {
        Ok(RawValue::Bool(value))
    }

    fn visit_i64<E>(self, value: i64) -> Result<Self::Value, E> {
        Ok(RawValue::Integer(i128::from(value)))
    }

    fn visit_i128<E>(self, value: i128) -> Result<Self::Value, E> {
        Ok(RawValue::Integer(value))
    }

    fn visit_u64<E>(self, value: u64) -> Result<Self::Value, E> {
        Ok(RawValue::Integer(i128::from(value)))
    }

    fn visit_u128<E>(self, value: u128) -> Result<Self::Value, E>
    where
        E: de::Error,
    {
        i128::try_from(value)
            .map(RawValue::Integer)
            .map_err(|_| E::custom("integer is out of range"))
    }

    fn visit_f64<E>(self, value: f64) -> Result<Self::Value, E> {
        Ok(RawValue::Float(value))
    }

    fn visit_str<E>(self, value: &str) -> Result<Self::Value, E> {
        Ok(RawValue::String(value.to_owned()))
    }

    fn visit_string<E>(self, value: String) -> Result<Self::Value, E> {
        Ok(RawValue::String(value))
    }

    fn visit_bytes<E>(self, _value: &[u8]) -> Result<Self::Value, E>
    where
        E: de::Error,
    {
        Err(E::custom("binary YAML values are not supported"))
    }

    fn visit_seq<A>(self, mut access: A) -> Result<Self::Value, A::Error>
    where
        A: SeqAccess<'de>,
    {
        let mut items = Vec::new();
        while let Some(item) = access.next_element()? {
            items.push(item);
        }
        Ok(RawValue::Array(items))
    }

    fn visit_map<A>(self, mut access: A) -> Result<Self::Value, A::Error>
    where
        A: MapAccess<'de>,
    {
        let mut entries = BTreeMap::new();
        while let Some((key, value)) = access.next_entry::<String, RawValue>()? {
            entries.insert(key, value);
        }
        Ok(RawValue::Object(entries))
    }
}
