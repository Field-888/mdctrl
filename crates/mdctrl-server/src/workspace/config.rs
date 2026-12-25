//! Reading of the two configuration files.
//!
//! This module turns files into layers. Defaults, layer rules, unknown keys and credentials are
//! decided by [`assemble_config`](mdctrl_core::assemble_config) alone.

use std::collections::BTreeMap;
use std::io;
use std::path::Path;
use std::sync::Arc;

use mdctrl_core::{
    ConfigAssembly, ConfigLayer, ConfigLayerKind, ConfigOverrides, ConfigWarning, EffectiveConfig,
    ErrorReport, WorkspaceError,
};
use mdctrl_protocol::domain::index::warnings::PINYIN_UNSUPPORTED;
use mdctrl_protocol::{ConfigFingerprint, Value, Warning};

use super::fs::{Fs, probe, read_limited};
use super::init::LOCAL_CONFIG;
use super::root::SHARED_CONFIG;
use crate::dispatch::internal;
use crate::util::fingerprint;

const MAX_BYTES: u64 = 1024 * 1024;

/// Combines the layers. Tests replace the implementation of core.
pub(crate) type AssembleConfig =
    fn(&[ConfigLayer], &ConfigOverrides) -> Result<ConfigAssembly, ErrorReport>;

/// Configuration in effect. SV-14 adds reloading.
#[derive(Clone, Debug)]
pub(crate) struct ConfigStore {
    active: Arc<ActiveConfig>,
}

/// One consistent result of reading both files.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct ActiveConfig {
    pub effective: EffectiveConfig,
    pub warnings: Vec<ConfigWarning>,
    /// Fingerprint of the shared file, or `None` when it does not exist.
    pub shared: Option<ConfigFingerprint>,
    /// Fingerprint of the local file, or `None` when it does not exist.
    pub local: Option<ConfigFingerprint>,
}

impl ActiveConfig {
    /// Goes with every reply that pinyin would have an influence on.
    pub(crate) fn pinyin_warning(&self) -> Option<Warning> {
        self.effective.index.pinyin.then(|| Warning {
            code: PINYIN_UNSUPPORTED,
            message: "pinyin is not supported, only the text itself is compared".to_owned(),
            details: None,
        })
    }
}

impl ConfigStore {
    /// Reads both files. A missing file contributes nothing, an invalid one is an error.
    pub(crate) fn load(
        fs: &dyn Fs,
        root: &Path,
        assemble: AssembleConfig,
    ) -> Result<Self, ErrorReport> {
        let mut layers = Vec::new();
        for (kind, name) in [
            (ConfigLayerKind::Shared, SHARED_CONFIG),
            (ConfigLayerKind::Local, LOCAL_CONFIG),
        ] {
            layers.extend(read_layer(fs, &root.join(name), kind)?);
        }
        let find = |kind| {
            let layer = layers.iter().find(|layer| layer.kind == kind);
            layer.map(|layer| layer.fingerprint.clone())
        };
        let (shared, local) = (find(ConfigLayerKind::Shared), find(ConfigLayerKind::Local));
        let assembly = assemble(&layers, &ConfigOverrides::default())?;
        Ok(Self {
            active: Arc::new(ActiveConfig {
                effective: assembly.config,
                warnings: assembly.warnings,
                shared,
                local,
            }),
        })
    }

    /// Configuration in effect.
    pub(crate) fn active(&self) -> &Arc<ActiveConfig> {
        &self.active
    }
}

fn read_layer(
    fs: &dyn Fs,
    path: &Path,
    kind: ConfigLayerKind,
) -> Result<Option<ConfigLayer>, ErrorReport> {
    let fail = |key_path: Option<String>, reason: &str| {
        ErrorReport::new(WorkspaceError::ConfigInvalid {
            layer: Some(kind),
            key_path,
            reason: reason.to_owned(),
        })
    };
    let unreadable = |error: io::Error| match error.kind() {
        io::ErrorKind::FileTooLarge => fail(None, "the file is larger than 1 MiB"),
        _ => fail(None, "the file cannot be read"),
    };
    if probe(fs, path, false).map_err(unreadable)?.is_none() {
        return Ok(None);
    }
    let bytes = read_limited(fs, path, MAX_BYTES).map_err(unreadable)?;
    let text = std::str::from_utf8(&bytes).map_err(|_| fail(None, "the file is not UTF-8"))?;
    let text = text.trim_start_matches('\u{feff}');
    let table: toml::Table = text
        .parse()
        .map_err(|error: toml::de::Error| fail(None, &describe(text, &error)))?;
    let mut values = BTreeMap::new();
    for (key, value) in table {
        let value = convert(value, &key_segment(&key))
            .map_err(|path| fail(Some(path), "the number is outside the supported range"))?;
        values.insert(key, value);
    }
    Ok(Some(ConfigLayer {
        kind,
        fingerprint: ConfigFingerprint::new(fingerprint(&bytes)).map_err(internal)?,
        values,
    }))
}

/// Position and cause of a syntax error, without quoting the file.
fn describe(text: &str, error: &toml::de::Error) -> String {
    let before = error.span().and_then(|span| text.get(..span.start));
    match before {
        Some(before) => {
            let line = before.matches('\n').count() + 1;
            format!("line {line}: {}", error.message())
        }
        None => error.message().to_owned(),
    }
}

/// Writes a key as TOML does, so that its end is visible. Clients never see absolute paths, which
/// can only be recognized as a whole.
fn key_segment(key: &str) -> String {
    let is_bare = |byte: u8| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-');
    if !key.is_empty() && key.bytes().all(is_bare) {
        key.to_owned()
    } else {
        format!("\"{}\"", key.replace('\\', "\\\\").replace('"', "\\\""))
    }
}

/// Converts a value. The error is the key path of a number that the protocol cannot represent.
fn convert(value: toml::Value, path: &str) -> Result<Value, String> {
    let invalid = |_| path.to_owned();
    Ok(match value {
        toml::Value::String(text) => Value::String(text),
        toml::Value::Integer(number) => Value::integer(number).map_err(invalid)?,
        toml::Value::Float(number) => Value::float(number).map_err(invalid)?,
        toml::Value::Boolean(flag) => Value::Bool(flag),
        toml::Value::Datetime(time) => Value::String(time.to_string()),
        toml::Value::Array(items) => Value::Array(
            items
                .into_iter()
                .map(|item| convert(item, path))
                .collect::<Result<_, _>>()?,
        ),
        toml::Value::Table(entries) => Value::Object(
            entries
                .into_iter()
                .map(|(key, value)| {
                    let value = convert(value, &format!("{path}.{}", key_segment(&key)))?;
                    Ok((key, value))
                })
                .collect::<Result<_, String>>()?,
        ),
    })
}
