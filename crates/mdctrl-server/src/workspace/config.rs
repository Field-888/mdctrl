//! Reading of the two configuration files.
//!
//! This module turns files into layers. Defaults, layer rules, unknown keys and credentials are
//! decided by [`assemble_config`](mdctrl_core::assemble_config) alone.

use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::path::Path;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use mdctrl_core::{
    ConfigAssembly, ConfigLayer, ConfigLayerKind, ConfigOverrides, ConfigWarning, EffectiveConfig,
    ErrorReport, WorkspaceError,
};
use mdctrl_protocol::domain::index::warnings::PINYIN_UNSUPPORTED;
use mdctrl_protocol::{ConfigFingerprint, Value, Warning};

use super::fs::{Fs, probe, read_limited};
use super::init::LOCAL_CONFIG;
use super::path::WorkspaceHandle;
use super::root::SHARED_CONFIG;
use super::rules::ScanRules;
use crate::dispatch::{CommandBody, internal};
use crate::util::fingerprint;

const MAX_BYTES: u64 = 1024 * 1024;
/// Most keys that a change lists.
const MAX_CHANGED: usize = 256;

/// Combines the layers. Tests replace the implementation of core.
pub(crate) type AssembleConfig =
    fn(&[ConfigLayer], &ConfigOverrides) -> Result<ConfigAssembly, ErrorReport>;

/// Configuration in effect. Every clone shows the same one, also after it was reloaded.
#[derive(Clone, Debug)]
pub(crate) struct ConfigStore(Arc<Mutex<Current>>);

#[derive(Debug)]
struct Current {
    active: Arc<ActiveConfig>,
    failure: Option<ReloadFailure>,
}

/// Why the files do not have the configuration that is in effect.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) struct ReloadFailure {
    pub layer: ConfigLayerKind,
    /// Empty when the whole layer is affected.
    pub key_path: String,
    pub message: String,
}

/// What is different in one layer.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) struct LayerChange {
    pub layer: ConfigLayerKind,
    pub sections: Vec<String>,
    /// Dotted paths of the changed keys. Empty when there are too many.
    pub key_paths: Vec<String>,
}

type Found = Result<(ActiveConfig, ScanRules), (ConfigLayerKind, ErrorReport)>;

/// Both files as the scan thread has found them.
#[derive(Default)]
pub(super) struct ConfigRead {
    /// `None` when nothing is known, because the root is not available.
    pub found: Option<Found>,
    /// Read in passing. Somebody may be writing the files right now, so another read has to confirm
    /// a change.
    pub is_glance: bool,
}

impl CommandBody for ConfigRead {
    const NAME: &'static str = "workspace.config_read";
}

impl ConfigRead {
    pub(super) fn of(
        workspace: &WorkspaceHandle,
        assemble: AssembleConfig,
        is_glance: bool,
    ) -> Self {
        let (fs, root) = (workspace.fs.as_ref(), workspace.root.as_path());
        let found = match read_layers(fs, root) {
            Ok(layers) => {
                let found = ActiveConfig::of(&layers, assemble).and_then(|active| {
                    let rules = ScanRules::new(root, &active.effective)?;
                    Ok((active, rules))
                });
                found.map_err(|report| (layer_of(&report, &layers), report))
            }
            Err(report) => Err((layer_of(&report, &[]), report)),
        };
        // Without the root, both files would seem to be deleted.
        Self {
            found: workspace.is_root_available().then_some(found),
            is_glance,
        }
    }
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
    /// Returns whether both come from the same files.
    fn is_same(&self, other: &Self) -> bool {
        (&self.shared, &self.local) == (&other.shared, &other.local)
    }

    fn of(layers: &[ConfigLayer], assemble: AssembleConfig) -> Result<Self, ErrorReport> {
        let find = |kind| {
            let layer = layers.iter().find(|layer| layer.kind == kind);
            layer.map(|layer| layer.fingerprint.clone())
        };
        let assembly = assemble(layers, &ConfigOverrides::default())?;
        Ok(Self {
            effective: assembly.config,
            warnings: assembly.warnings,
            shared: find(ConfigLayerKind::Shared),
            local: find(ConfigLayerKind::Local),
        })
    }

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
        let active = ActiveConfig::of(&read_layers(fs, root)?, assemble)?;
        Ok(Self(Arc::new(Mutex::new(Current {
            active: Arc::new(active),
            failure: None,
        }))))
    }

    /// Configuration in effect.
    pub(crate) fn active(&self) -> Arc<ActiveConfig> {
        Arc::clone(&self.current().active)
    }

    /// Why the last reload has failed, unless a later one has not.
    pub(super) fn failure(&self) -> Option<ReloadFailure> {
        self.current().failure.clone()
    }

    /// Returns whether a read has found nothing but what is in effect.
    pub(super) fn is_current(&self, active: &ActiveConfig) -> bool {
        let current = self.current();
        current.failure.is_none() && current.active.is_same(active)
    }

    /// Puts another configuration into effect. Returns the previous one if a file has changed.
    pub(super) fn replace(&self, active: ActiveConfig) -> Option<Arc<ActiveConfig>> {
        let mut current = self.current();
        current.failure = None;
        let is_same = current.active.is_same(&active);
        (!is_same).then(|| std::mem::replace(&mut current.active, Arc::new(active)))
    }

    /// Keeps the configuration in effect. Returns whether the failure is another one than before.
    pub(super) fn fail(&self, failure: ReloadFailure) -> bool {
        let previous = self.current().failure.replace(failure.clone());
        previous != Some(failure)
    }

    /// No code that can panic runs while the values are locked.
    fn current(&self) -> MutexGuard<'_, Current> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// Compares the values of every layer.
pub(super) fn changes(old: &EffectiveConfig, new: &EffectiveConfig) -> Vec<LayerChange> {
    let values = |config: &EffectiveConfig, kind| {
        let layer = config.layers.iter().find(|layer| layer.kind == kind);
        layer.map(|layer| layer.values.clone())
    };
    let kinds = [ConfigLayerKind::Shared, ConfigLayerKind::Local].into_iter();
    let changes = kinds.map(|kind| {
        let (old, new) = (values(old, kind), values(new, kind));
        let (old, new) = (old.unwrap_or_default(), new.unwrap_or_default());
        let mut key_paths = Vec::new();
        compare(&old, &new, "", &mut key_paths);
        if key_paths.len() > MAX_CHANGED {
            key_paths.clear();
        }
        let names: BTreeSet<_> = old.keys().chain(new.keys()).collect();
        let changed = names
            .into_iter()
            .filter(|name| old.get(*name) != new.get(*name));
        LayerChange {
            layer: kind,
            sections: changed.cloned().collect(),
            key_paths,
        }
    });
    changes
        .filter(|change| !change.sections.is_empty())
        .collect()
}

/// Collects the paths of the keys that differ, as deep as both sides are tables.
fn compare(
    old: &BTreeMap<String, Value>,
    new: &BTreeMap<String, Value>,
    parent: &str,
    paths: &mut Vec<String>,
) {
    let nothing = BTreeMap::new();
    let names: BTreeSet<_> = old.keys().chain(new.keys()).collect();
    for name in names {
        let (old, new) = (old.get(name), new.get(name));
        if old == new {
            continue;
        }
        let path = match parent {
            "" => key_segment(name),
            parent => format!("{parent}.{}", key_segment(name)),
        };
        let before = paths.len();
        match (old, new) {
            (Some(Value::Object(old)), Some(Value::Object(new))) => {
                compare(old, new, &path, paths);
            }
            (Some(Value::Object(old)), None) => compare(old, &nothing, &path, paths),
            (None, Some(Value::Object(new))) => compare(&nothing, new, &path, paths),
            _ => {}
        }
        // An empty table has no keys that could be named instead.
        if paths.len() == before {
            paths.push(path);
        }
    }
}

/// Layer that an error comes from. If the error does not say so, it is the one that wins.
fn layer_of(report: &ErrorReport, layers: &[ConfigLayer]) -> ConfigLayerKind {
    let details = report.primary().details();
    let text = |name: &str| match &details {
        Some(Value::Object(details)) => match details.get(name) {
            Some(Value::String(text)) => Some(text.as_str()),
            _ => None,
        },
        _ => None,
    };
    if let Some(layer) = text("layer") {
        return match layer {
            "local" => ConfigLayerKind::Local,
            _ => ConfigLayerKind::Shared,
        };
    }
    let key_path = text("key_path").unwrap_or_default();
    let defines = |layer: &ConfigLayer| {
        let mut segments = key_path.split('.');
        let first = segments.next().and_then(|name| layer.values.get(name));
        let found = segments.try_fold(first?, |value, name| match value {
            Value::Object(entries) => entries.get(name),
            _ => None,
        });
        found.map(|_| layer.kind)
    };
    let found = layers.iter().filter_map(defines).max();
    found.unwrap_or(ConfigLayerKind::Shared)
}

fn read_layers(fs: &dyn Fs, root: &Path) -> Result<Vec<ConfigLayer>, ErrorReport> {
    let mut layers = Vec::new();
    for (kind, name) in [
        (ConfigLayerKind::Shared, SHARED_CONFIG),
        (ConfigLayerKind::Local, LOCAL_CONFIG),
    ] {
        layers.extend(read_layer(fs, &root.join(name), kind)?);
    }
    Ok(layers)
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

#[cfg(test)]
mod tests {
    use super::*;

    fn layer(kind: ConfigLayerKind, text: &str) -> ConfigLayer {
        let table: toml::Table = text.parse().unwrap();
        let values = table.into_iter().map(|(key, value)| {
            let value = convert(value, &key).unwrap();
            (key, value)
        });
        ConfigLayer {
            kind,
            fingerprint: ConfigFingerprint::new(fingerprint(text.as_bytes())).unwrap(),
            values: values.collect(),
        }
    }

    fn shared(text: &str) -> EffectiveConfig {
        EffectiveConfig {
            layers: vec![layer(ConfigLayerKind::Shared, text)],
            ..EffectiveConfig::default()
        }
    }

    #[test]
    fn a_change_names_the_keys_that_differ() {
        for (old, new, expected) in [
            ("[a]\nx = 1\ny = 2", "[a]\nx = 1\ny = 3", vec!["a.y"]),
            ("", "[a.b]\nx = 1\ny = 2", vec!["a.b.x", "a.b.y"]),
            ("[a.b]\nx = 1", "", vec!["a.b.x"]),
            ("[a]", "", vec!["a"]),
            ("a = 1", "[a]\nx = 1", vec!["a"]),
            ("a = [1, 2]", "a = [1]", vec!["a"]),
            ("", "\"x.y\" = 1", vec!["\"x.y\""]),
            ("x = 1", "# only a comment\nx = 1", vec![]),
        ] {
            let changes = changes(&shared(old), &shared(new));
            let paths = changes.iter().flat_map(|change| &change.key_paths);
            assert_eq!(paths.collect::<Vec<_>>(), expected, "{old:?} -> {new:?}");
            assert_eq!(changes.is_empty(), expected.is_empty());
        }
    }

    #[test]
    fn very_many_keys_are_not_listed() {
        let text: String = (0..=MAX_CHANGED).map(|n| format!("k{n} = 1\n")).collect();
        let changes = changes(&shared(""), &shared(&format!("[a]\n{text}")));
        assert_eq!(changes[0].sections, ["a"]);
        assert!(changes[0].key_paths.is_empty());
    }

    #[test]
    fn an_error_without_a_layer_belongs_to_the_last_one_with_the_key() {
        let layers = [
            layer(ConfigLayerKind::Shared, "[a]\nx = 1\ny = 1"),
            layer(ConfigLayerKind::Local, "[a]\ny = 1"),
        ];
        let find = |layer, key_path: &str| {
            let error = WorkspaceError::ConfigInvalid {
                layer,
                key_path: Some(key_path.to_owned()),
                reason: String::new(),
            };
            layer_of(&ErrorReport::new(error), &layers)
        };
        assert_eq!(find(None, "a.x"), ConfigLayerKind::Shared);
        assert_eq!(find(None, "a.y"), ConfigLayerKind::Local);
        assert_eq!(find(None, "a.z"), ConfigLayerKind::Shared);
        let local = Some(ConfigLayerKind::Local);
        assert_eq!(find(local, "a.x"), ConfigLayerKind::Local);
    }
}
