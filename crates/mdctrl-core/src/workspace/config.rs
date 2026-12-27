//! Layered configuration.

use std::collections::BTreeMap;

use mdctrl_protocol::{ByteSize, ConfigFingerprint, DurationMs, Validate, Value};

use super::error::WorkspaceError;
use crate::error::ErrorReport;

/// Configuration layer, ordered by priority.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd)]
pub enum ConfigLayerKind {
    /// Committed `mdctrl.toml`.
    Shared,
    /// Local configuration.
    Local,
}

impl ConfigLayerKind {
    pub(super) fn as_str(self) -> &'static str {
        match self {
            Self::Shared => "shared",
            Self::Local => "local",
        }
    }
}

/// Parsed configuration file.
#[derive(Clone, Debug, PartialEq)]
pub struct ConfigLayer {
    /// Which layer this is.
    pub kind: ConfigLayerKind,
    /// Identity of the file content, computed by the server.
    pub fingerprint: ConfigFingerprint,
    /// Values shaped like the TOML tables, including unknown keys.
    pub values: BTreeMap<String, Value>,
}

/// Values given at startup. They take precedence over every layer.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ConfigOverrides {
    /// Values shaped like the TOML tables.
    pub values: BTreeMap<String, Value>,
}

/// Problem that does not prevent loading.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ConfigWarning {
    /// Affected layer.
    pub layer: ConfigLayerKind,
    /// Dotted key path.
    pub key_path: String,
    /// Kind of problem.
    pub kind: ConfigWarningKind,
}

/// Kind of configuration problem.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ConfigWarningKind {
    /// The key is not known and was ignored.
    UnknownKey,
    /// The shared layer seems to contain a credential.
    SuspectedCredential,
}

/// Result of assembling the configuration.
#[derive(Clone, Debug, PartialEq)]
pub struct ConfigAssembly {
    /// Effective values.
    pub config: EffectiveConfig,
    /// Problems found on the way.
    pub warnings: Vec<ConfigWarning>,
}

/// Combines defaults, the shared layer, the local layer and overrides.
///
/// The order of `layers` does not matter. Each kind may appear once.
pub fn assemble_config(
    layers: &[ConfigLayer],
    overrides: &ConfigOverrides,
) -> Result<ConfigAssembly, ErrorReport> {
    let mut layers = layers.to_vec();
    layers.sort_by_key(|layer| layer.kind);
    for pair in layers.windows(2) {
        if pair[0].kind == pair[1].kind {
            return Err(ErrorReport::new(WorkspaceError::ConfigInvalid {
                layer: Some(pair[0].kind),
                key_path: None,
                reason: "the layer is given more than once".to_owned(),
            }));
        }
    }
    let mut config = EffectiveConfig::default();
    let mut warnings = Vec::new();
    for layer in &layers {
        apply_values(&mut config, Some(layer.kind), &layer.values, &mut warnings)?;
    }
    apply_values(&mut config, None, &overrides.values, &mut warnings)?;
    config.layers = layers;
    Ok(ConfigAssembly { config, warnings })
}

/// Effective configuration. `Default` holds the built-in values.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct EffectiveConfig {
    /// `[workspace]`
    pub workspace: WorkspaceConfig,
    /// `[tags]`
    pub tags: TagsConfig,
    /// `[history]`
    pub history: HistoryConfig,
    /// `[index]`
    pub index: IndexConfig,
    /// `[health]`
    pub health: HealthConfig,
    /// `[media]`
    pub media: MediaConfig,
    /// `[plugins]`
    pub plugins: PluginsConfig,
    /// `[agent]`
    pub agent: AgentConfig,
    /// `[git]`
    pub git: GitConfig,
    /// `[logging]`
    pub logging: LoggingConfig,
    /// Layers that were combined, shared first.
    pub layers: Vec<ConfigLayer>,
}

/// `[workspace]`
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct WorkspaceConfig {
    /// Globs of documents to include.
    pub include: Vec<String>,
    /// Globs of documents to exclude.
    pub exclude: Vec<String>,
    /// Whether to follow symbolic links inside the workspace.
    pub follow_symlinks: bool,
}

impl Default for WorkspaceConfig {
    fn default() -> Self {
        Self {
            include: vec!["**/*.md".to_owned(), "**/*.markdown".to_owned()],
            exclude: Vec::new(),
            follow_symlinks: false,
        }
    }
}

/// `[tags]`
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct TagsConfig {
    /// Registered custom tags.
    pub custom: Vec<String>,
}

/// `[history]`
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct HistoryConfig {
    /// `[history.series]`
    pub series: HistorySeriesConfig,
    /// `[history.retention]`
    pub retention: HistoryRetentionConfig,
}

/// `[history.series]`
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct HistorySeriesConfig {
    /// Longest pause inside a series.
    pub idle_ms: DurationMs,
    /// Longest series.
    pub span_ms: DurationMs,
    /// Most changes in a series.
    pub max_changes: u32,
}

impl Default for HistorySeriesConfig {
    fn default() -> Self {
        Self {
            idle_ms: DurationMs(300_000),
            span_ms: DurationMs(3_600_000),
            max_changes: 100,
        }
    }
}

/// `[history.retention]`. Zero means unlimited.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct HistoryRetentionConfig {
    /// Oldest node to keep, in days.
    pub max_age_days: u32,
    /// Most nodes to keep.
    pub max_nodes: u32,
}

/// `[index]`
#[derive(Clone, Debug, Default, PartialEq)]
pub struct IndexConfig {
    /// Tokenizer of the full-text index.
    pub tokenizer: Tokenizer,
    /// Whether pinyin matching is requested.
    pub pinyin: bool,
    /// `[index.weights]`
    pub weights: IndexWeights,
    /// Whether ignored documents are indexed.
    pub include_ignored: bool,
}

/// Tokenizer of the full-text index.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum Tokenizer {
    /// Chinese-aware tokenizer.
    #[default]
    Simple,
    /// Built-in trigram tokenizer.
    Trigram,
}

/// `[index.weights]`
#[derive(Clone, Debug, PartialEq)]
pub struct IndexWeights {
    /// Weight of the title.
    pub title: f64,
    /// Weight of the body.
    pub body: f64,
    /// Weight of the path.
    pub path: f64,
}

impl Default for IndexWeights {
    fn default() -> Self {
        Self {
            title: 3.0,
            body: 1.0,
            path: 1.5,
        }
    }
}

/// `[health]`
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct HealthConfig {
    /// `[health.rules]`
    pub rules: HealthRules,
    /// Glob to required front matter fields.
    pub required_metadata: BTreeMap<String, Vec<String>>,
    /// `[health.stale]`
    pub stale: StaleConfig,
    /// Documents that need no incoming link.
    pub entry_documents: Vec<String>,
}

impl Default for HealthConfig {
    fn default() -> Self {
        Self {
            rules: HealthRules::default(),
            required_metadata: BTreeMap::new(),
            stale: StaleConfig::default(),
            entry_documents: vec!["README.md".to_owned()],
        }
    }
}

/// `[health.rules]`
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct HealthRules {
    /// `broken-link`
    pub broken_link: RuleConfig,
    /// `orphan`
    pub orphan: RuleConfig,
    /// `stale`
    pub stale: RuleConfig,
    /// `missing-metadata`
    pub missing_metadata: RuleConfig,
}

impl Default for HealthRules {
    fn default() -> Self {
        let enabled = |severity| RuleConfig {
            enabled: true,
            severity,
        };
        Self {
            broken_link: enabled(RuleSeverity::Error),
            orphan: enabled(RuleSeverity::Info),
            stale: enabled(RuleSeverity::Warning),
            missing_metadata: enabled(RuleSeverity::Warning),
        }
    }
}

/// Settings of one health rule.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct RuleConfig {
    /// Whether the rule runs.
    pub enabled: bool,
    /// Severity of its findings.
    pub severity: RuleSeverity,
}

/// Severity of a health finding.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RuleSeverity {
    /// Error.
    Error,
    /// Warning.
    Warning,
    /// Information.
    Info,
}

/// `[health.stale]`
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct StaleConfig {
    /// Days without change before a document is stale.
    pub period_days: u32,
    /// Where the last change is read from.
    pub source: StaleSource,
    /// Front matter field with the review date.
    pub review_field: String,
    /// Pattern of a review date in the document header.
    pub review_header_pattern: String,
}

impl Default for StaleConfig {
    fn default() -> Self {
        Self {
            period_days: 180,
            source: StaleSource::Latest,
            review_field: "reviewed_at".to_owned(),
            review_header_pattern: String::new(),
        }
    }
}

/// Where the last change of a document is read from.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum StaleSource {
    /// Document history.
    History,
    /// Git.
    Git,
    /// The latest of all sources.
    Latest,
}

/// `[media]`
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct MediaConfig {
    /// `[media.renderer]`
    pub renderer: MediaRendererConfig,
    /// Time limit of one renderer run.
    pub timeout_ms: DurationMs,
    /// Most renderers at the same time.
    pub concurrency: u32,
    /// `[media.cache]`
    pub cache: MediaCacheConfig,
    /// `[media.image]`
    pub image: MediaImageConfig,
    /// Whether remote images may be loaded.
    pub remote_images: bool,
}

impl Default for MediaConfig {
    fn default() -> Self {
        Self {
            renderer: MediaRendererConfig::default(),
            timeout_ms: DurationMs(30_000),
            concurrency: 1,
            cache: MediaCacheConfig::default(),
            image: MediaImageConfig::default(),
            remote_images: false,
        }
    }
}

/// `[media.renderer]`. An empty command disables the renderer.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct MediaRendererConfig {
    /// MathJax command.
    pub mathjax: String,
    /// Typst command.
    pub typst: String,
    /// Mermaid command.
    pub mermaid: String,
}

/// `[media.cache]`
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct MediaCacheConfig {
    /// Largest cache size.
    pub max_bytes: ByteSize,
}

impl Default for MediaCacheConfig {
    fn default() -> Self {
        Self {
            max_bytes: ByteSize(268_435_456),
        }
    }
}

/// `[media.image]`
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct MediaImageConfig {
    /// Largest image file.
    pub max_bytes: ByteSize,
    /// Most pixels of an image.
    pub max_pixels: u64,
}

impl Default for MediaImageConfig {
    fn default() -> Self {
        Self {
            max_bytes: ByteSize(16_777_216),
            max_pixels: 40_000_000,
        }
    }
}

/// `[plugins]`. The plugin stage defines the structure of the values.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct PluginsConfig {
    /// Declared plugins.
    pub declarations: Vec<Value>,
    /// Locked plugin versions.
    pub lock: BTreeMap<String, Value>,
    /// Capabilities approved on this machine.
    pub capabilities: BTreeMap<String, Value>,
}

/// `[agent]`
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct AgentConfig {
    /// `[agent.provider]`
    pub provider: AgentProviderConfig,
    /// `[agent.context]`
    pub context: AgentContextConfig,
    /// `[agent.workflow]`
    pub workflow: AgentWorkflowConfig,
    /// `[agent.remote_egress]`
    pub remote_egress: RemoteEgressConfig,
}

/// `[agent.provider]`
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AgentProviderConfig {
    /// Provider address.
    pub endpoint: String,
    /// Model name.
    pub model: String,
    /// Time limit of one request.
    pub timeout_ms: DurationMs,
}

impl Default for AgentProviderConfig {
    fn default() -> Self {
        Self {
            endpoint: String::new(),
            model: String::new(),
            timeout_ms: DurationMs(60_000),
        }
    }
}

/// `[agent.context]`
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AgentContextConfig {
    /// Largest context sent to a provider.
    pub max_bytes: ByteSize,
}

impl Default for AgentContextConfig {
    fn default() -> Self {
        Self {
            max_bytes: ByteSize(262_144),
        }
    }
}

/// `[agent.workflow]`
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AgentWorkflowConfig {
    /// Most tool rounds in a run.
    pub max_tool_rounds: u32,
    /// Longest run.
    pub max_run_ms: DurationMs,
}

impl Default for AgentWorkflowConfig {
    fn default() -> Self {
        Self {
            max_tool_rounds: 8,
            max_run_ms: DurationMs(600_000),
        }
    }
}

/// `[agent.remote_egress]`
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct RemoteEgressConfig {
    /// Whether the user confirmed sending content to a remote provider.
    pub confirmed: bool,
}

/// `[git]`
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct GitConfig {
    /// Git command.
    pub executable: String,
    /// Time between refreshes.
    pub refresh_interval_ms: DurationMs,
    /// Whether author addresses are shown.
    pub show_author_email: bool,
}

impl Default for GitConfig {
    fn default() -> Self {
        Self {
            executable: "git".to_owned(),
            refresh_interval_ms: DurationMs(30_000),
            show_author_email: false,
        }
    }
}

/// `[logging]`
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct LoggingConfig {
    /// Log level, interpreted by the server.
    pub level: String,
    /// Log format.
    pub format: LogFormat,
}

impl Default for LoggingConfig {
    fn default() -> Self {
        Self {
            level: "info".to_owned(),
            format: LogFormat::Text,
        }
    }
}

/// Log format.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum LogFormat {
    /// Human-readable lines.
    Text,
    /// One JSON object per line.
    Json,
}

#[derive(Clone, Copy)]
enum KeyLayer {
    Shared,
    Local,
}

struct Parser<'a> {
    layer: Option<ConfigLayerKind>,
    warnings: &'a mut Vec<ConfigWarning>,
}

impl<'a> Parser<'a> {
    fn invalid(&self, path: &str, reason: impl Into<String>) -> ErrorReport {
        config_invalid(self.layer, Some(path), reason)
    }

    fn table<'b>(
        &self,
        path: &str,
        value: &'b Value,
    ) -> Result<&'b BTreeMap<String, Value>, ErrorReport> {
        match value {
            Value::Object(entries) => Ok(entries),
            _ => Err(self.invalid(path, "expected a table")),
        }
    }

    fn bool(&self, path: &str, value: &Value) -> Result<bool, ErrorReport> {
        match value {
            Value::Bool(value) => Ok(*value),
            _ => Err(self.invalid(path, "expected a boolean")),
        }
    }

    fn string(&self, path: &str, value: &Value) -> Result<String, ErrorReport> {
        match value {
            Value::String(value) => Ok(value.clone()),
            _ => Err(self.invalid(path, "expected a string")),
        }
    }

    fn string_array(&self, path: &str, value: &Value) -> Result<Vec<String>, ErrorReport> {
        let Value::Array(items) = value else {
            return Err(self.invalid(path, "expected an array of strings"));
        };
        items
            .iter()
            .map(|item| match item {
                Value::String(value) => Ok(value.clone()),
                _ => Err(self.invalid(path, "expected an array of strings")),
            })
            .collect()
    }

    fn u64(&self, path: &str, value: &Value) -> Result<u64, ErrorReport> {
        match value {
            Value::Integer(value) if *value >= 0 => Ok(*value as u64),
            _ => Err(self.invalid(path, "expected a non-negative integer")),
        }
    }

    fn u32(&self, path: &str, value: &Value) -> Result<u32, ErrorReport> {
        let value = self.u64(path, value)?;
        u32::try_from(value).map_err(|_| self.invalid(path, "integer is out of range"))
    }

    fn duration(&self, path: &str, value: &Value) -> Result<DurationMs, ErrorReport> {
        Ok(DurationMs(self.u64(path, value)?))
    }

    fn bytes(&self, path: &str, value: &Value) -> Result<ByteSize, ErrorReport> {
        Ok(ByteSize(self.u64(path, value)?))
    }

    fn finite_f64(&self, path: &str, value: &Value) -> Result<f64, ErrorReport> {
        let number = match value {
            Value::Integer(value) => *value as f64,
            Value::Float(value) if value.is_finite() => *value,
            _ => return Err(self.invalid(path, "expected a finite number")),
        };
        Ok(number)
    }

    fn raw_value(&self, path: &str, value: &Value) -> Result<Value, ErrorReport> {
        value
            .validate()
            .map_err(|error| self.invalid(path, error.to_string()))?;
        Ok(value.clone())
    }

    fn check_layer(&self, path: &str, allowed: KeyLayer) -> Result<(), ErrorReport> {
        let Some(layer) = self.layer else {
            return Ok(());
        };
        let expected = match allowed {
            KeyLayer::Shared => ConfigLayerKind::Shared,
            KeyLayer::Local => ConfigLayerKind::Local,
        };
        if layer != expected {
            return Err(ErrorReport::new(WorkspaceError::ConfigForbidden {
                layer,
                key_path: path.to_owned(),
                reason: format!("only allowed in the {} layer", expected.as_str()),
            }));
        }
        Ok(())
    }

    fn note_credential(&mut self, path: &str) {
        if self.layer == Some(ConfigLayerKind::Shared) && is_sensitive_key(path) {
            self.warnings.push(ConfigWarning {
                layer: ConfigLayerKind::Shared,
                key_path: path.to_owned(),
                kind: ConfigWarningKind::SuspectedCredential,
            });
        }
    }

    fn unknown(&mut self, path: &str) -> Result<(), ErrorReport> {
        match self.layer {
            Some(layer) => {
                self.warnings.push(ConfigWarning {
                    layer,
                    key_path: path.to_owned(),
                    kind: ConfigWarningKind::UnknownKey,
                });
                Ok(())
            }
            None => Err(config_invalid(
                None,
                Some(path),
                "unknown configuration override key",
            )),
        }
    }
}

fn config_invalid(
    layer: Option<ConfigLayerKind>,
    key_path: Option<&str>,
    reason: impl Into<String>,
) -> ErrorReport {
    ErrorReport::new(WorkspaceError::ConfigInvalid {
        layer,
        key_path: key_path.map(str::to_owned),
        reason: reason.into(),
    })
}

fn is_sensitive_key(path: &str) -> bool {
    let name = path.rsplit('.').next().unwrap_or(path).to_ascii_lowercase();
    name == "api_key"
        || name == "secret"
        || name == "token"
        || name == "password"
        || name == "credential"
        || name.ends_with("_api_key")
        || name.ends_with("_secret")
        || name.ends_with("_token")
        || name.ends_with("_password")
        || name.ends_with("_credential")
}

fn validate_glob_pattern(pattern: &str) -> Result<(), &'static str> {
    if pattern.is_empty() {
        return Err("glob must not be empty");
    }
    if pattern.contains('\0') {
        return Err("glob must not contain NUL");
    }
    if pattern.starts_with('/') || pattern.starts_with('\\') {
        return Err("glob must be relative to the workspace root");
    }
    let bytes = pattern.as_bytes();
    if bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
        return Err("glob must be relative to the workspace root");
    }
    if pattern.split(['/', '\\']).any(|segment| segment == "..") {
        return Err("glob must not contain `..` segments");
    }
    Ok(())
}

fn path_join(prefix: &str, key: &str) -> String {
    if prefix.is_empty() {
        key.to_owned()
    } else {
        format!("{prefix}.{key}")
    }
}

fn apply_values(
    config: &mut EffectiveConfig,
    layer: Option<ConfigLayerKind>,
    values: &BTreeMap<String, Value>,
    warnings: &mut Vec<ConfigWarning>,
) -> Result<(), ErrorReport> {
    let mut parser = Parser { layer, warnings };
    for (section, value) in values {
        parser.note_credential(section);
        match section.as_str() {
            "workspace" => apply_workspace(config, &mut parser, section, value)?,
            "tags" => apply_tags(config, &mut parser, section, value)?,
            "history" => apply_history(config, &mut parser, section, value)?,
            "index" => apply_index(config, &mut parser, section, value)?,
            "health" => apply_health(config, &mut parser, section, value)?,
            "media" => apply_media(config, &mut parser, section, value)?,
            "plugins" => apply_plugins(config, &mut parser, section, value)?,
            "agent" => apply_agent(config, &mut parser, section, value)?,
            "git" => apply_git(config, &mut parser, section, value)?,
            "logging" => apply_logging(config, &mut parser, section, value)?,
            _ => parser.unknown(section)?,
        }
    }
    Ok(())
}

fn visit_section(
    parser: &mut Parser<'_>,
    section: &str,
    value: &Value,
) -> Result<BTreeMap<String, Value>, ErrorReport> {
    parser.table(section, value).cloned()
}

fn apply_workspace(
    config: &mut EffectiveConfig,
    parser: &mut Parser<'_>,
    section: &str,
    value: &Value,
) -> Result<(), ErrorReport> {
    for (key, value) in visit_section(parser, section, value)? {
        let path = path_join(section, &key);
        parser.note_credential(&path);
        match key.as_str() {
            "include" => {
                parser.check_layer(&path, KeyLayer::Shared)?;
                let patterns = parser.string_array(&path, &value)?;
                for pattern in &patterns {
                    validate_glob_pattern(pattern)
                        .map_err(|reason| parser.invalid(&path, reason))?;
                }
                config.workspace.include = patterns;
            }
            "exclude" => {
                parser.check_layer(&path, KeyLayer::Shared)?;
                let patterns = parser.string_array(&path, &value)?;
                for pattern in &patterns {
                    validate_glob_pattern(pattern)
                        .map_err(|reason| parser.invalid(&path, reason))?;
                }
                config.workspace.exclude = patterns;
            }
            "follow_symlinks" => {
                parser.check_layer(&path, KeyLayer::Shared)?;
                config.workspace.follow_symlinks = parser.bool(&path, &value)?;
            }
            _ => parser.unknown(&path)?,
        }
    }
    Ok(())
}

fn apply_tags(
    config: &mut EffectiveConfig,
    parser: &mut Parser<'_>,
    section: &str,
    value: &Value,
) -> Result<(), ErrorReport> {
    for (key, value) in visit_section(parser, section, value)? {
        let path = path_join(section, &key);
        parser.note_credential(&path);
        match key.as_str() {
            "custom" => {
                parser.check_layer(&path, KeyLayer::Shared)?;
                config.tags.custom = parser.string_array(&path, &value)?;
            }
            _ => parser.unknown(&path)?,
        }
    }
    Ok(())
}

fn apply_history(
    config: &mut EffectiveConfig,
    parser: &mut Parser<'_>,
    section: &str,
    value: &Value,
) -> Result<(), ErrorReport> {
    for (key, value) in visit_section(parser, section, value)? {
        let path = path_join(section, &key);
        parser.note_credential(&path);
        match key.as_str() {
            "series" => {
                parser.check_layer(&path, KeyLayer::Shared)?;
                for (child, value) in parser.table(&path, &value)?.clone() {
                    let child_path = path_join(&path, &child);
                    parser.note_credential(&child_path);
                    match child.as_str() {
                        "idle_ms" => {
                            parser.check_layer(&child_path, KeyLayer::Shared)?;
                            config.history.series.idle_ms = parser.duration(&child_path, &value)?;
                        }
                        "span_ms" => {
                            parser.check_layer(&child_path, KeyLayer::Shared)?;
                            config.history.series.span_ms = parser.duration(&child_path, &value)?;
                        }
                        "max_changes" => {
                            parser.check_layer(&child_path, KeyLayer::Shared)?;
                            config.history.series.max_changes = parser.u32(&child_path, &value)?;
                        }
                        _ => parser.unknown(&child_path)?,
                    }
                }
            }
            "retention" => {
                parser.check_layer(&path, KeyLayer::Shared)?;
                for (child, value) in parser.table(&path, &value)?.clone() {
                    let child_path = path_join(&path, &child);
                    parser.note_credential(&child_path);
                    match child.as_str() {
                        "max_age_days" => {
                            parser.check_layer(&child_path, KeyLayer::Shared)?;
                            config.history.retention.max_age_days =
                                parser.u32(&child_path, &value)?;
                        }
                        "max_nodes" => {
                            parser.check_layer(&child_path, KeyLayer::Shared)?;
                            config.history.retention.max_nodes = parser.u32(&child_path, &value)?;
                        }
                        _ => parser.unknown(&child_path)?,
                    }
                }
            }
            _ => parser.unknown(&path)?,
        }
    }
    Ok(())
}

fn apply_index(
    config: &mut EffectiveConfig,
    parser: &mut Parser<'_>,
    section: &str,
    value: &Value,
) -> Result<(), ErrorReport> {
    for (key, value) in visit_section(parser, section, value)? {
        let path = path_join(section, &key);
        parser.note_credential(&path);
        match key.as_str() {
            "tokenizer" => {
                parser.check_layer(&path, KeyLayer::Shared)?;
                let raw = parser.string(&path, &value)?;
                config.index.tokenizer = match raw.as_str() {
                    "simple" => Tokenizer::Simple,
                    "trigram" => Tokenizer::Trigram,
                    _ => {
                        return Err(parser.invalid(&path, "expected `simple` or `trigram`"));
                    }
                };
            }
            "pinyin" => {
                parser.check_layer(&path, KeyLayer::Shared)?;
                config.index.pinyin = parser.bool(&path, &value)?;
            }
            "include_ignored" => {
                parser.check_layer(&path, KeyLayer::Shared)?;
                config.index.include_ignored = parser.bool(&path, &value)?;
            }
            "weights" => {
                parser.check_layer(&path, KeyLayer::Shared)?;
                for (child, value) in parser.table(&path, &value)?.clone() {
                    let child_path = path_join(&path, &child);
                    parser.note_credential(&child_path);
                    let target = match child.as_str() {
                        "title" => &mut config.index.weights.title,
                        "body" => &mut config.index.weights.body,
                        "path" => &mut config.index.weights.path,
                        _ => {
                            parser.unknown(&child_path)?;
                            continue;
                        }
                    };
                    parser.check_layer(&child_path, KeyLayer::Shared)?;
                    let weight = parser.finite_f64(&child_path, &value)?;
                    if weight < 0.0 {
                        return Err(parser.invalid(&child_path, "weight must not be negative"));
                    }
                    *target = weight;
                }
            }
            _ => parser.unknown(&path)?,
        }
    }
    Ok(())
}

fn apply_health(
    config: &mut EffectiveConfig,
    parser: &mut Parser<'_>,
    section: &str,
    value: &Value,
) -> Result<(), ErrorReport> {
    for (key, value) in visit_section(parser, section, value)? {
        let path = path_join(section, &key);
        parser.note_credential(&path);
        match key.as_str() {
            "rules" => {
                parser.check_layer(&path, KeyLayer::Shared)?;
                for (rule_id, value) in parser.table(&path, &value)?.clone() {
                    let rule_path = path_join(&path, &rule_id);
                    parser.note_credential(&rule_path);
                    parser.check_layer(&rule_path, KeyLayer::Shared)?;
                    let target = match rule_id.as_str() {
                        "broken-link" => &mut config.health.rules.broken_link,
                        "orphan" => &mut config.health.rules.orphan,
                        "stale" => &mut config.health.rules.stale,
                        "missing-metadata" => &mut config.health.rules.missing_metadata,
                        _ => {
                            parser.unknown(&rule_path)?;
                            continue;
                        }
                    };
                    for (field, value) in parser.table(&rule_path, &value)?.clone() {
                        let field_path = path_join(&rule_path, &field);
                        parser.note_credential(&field_path);
                        match field.as_str() {
                            "enabled" => {
                                parser.check_layer(&field_path, KeyLayer::Shared)?;
                                target.enabled = parser.bool(&field_path, &value)?;
                            }
                            "severity" => {
                                parser.check_layer(&field_path, KeyLayer::Shared)?;
                                let raw = parser.string(&field_path, &value)?;
                                target.severity = match raw.as_str() {
                                    "error" => RuleSeverity::Error,
                                    "warning" => RuleSeverity::Warning,
                                    "info" => RuleSeverity::Info,
                                    _ => {
                                        return Err(parser.invalid(
                                            &field_path,
                                            "expected `error`, `warning` or `info`",
                                        ));
                                    }
                                };
                            }
                            _ => parser.unknown(&field_path)?,
                        }
                    }
                }
            }
            "required_metadata" => {
                parser.check_layer(&path, KeyLayer::Shared)?;
                let mut required = BTreeMap::new();
                for (pattern, value) in parser.table(&path, &value)?.clone() {
                    validate_glob_pattern(&pattern)
                        .map_err(|reason| parser.invalid(&path, reason))?;
                    let fields = parser.string_array(&path, &value)?;
                    required.insert(pattern, fields);
                }
                config.health.required_metadata = required;
            }
            "stale" => {
                parser.check_layer(&path, KeyLayer::Shared)?;
                for (child, value) in parser.table(&path, &value)?.clone() {
                    let child_path = path_join(&path, &child);
                    parser.note_credential(&child_path);
                    match child.as_str() {
                        "period_days" => {
                            parser.check_layer(&child_path, KeyLayer::Shared)?;
                            config.health.stale.period_days = parser.u32(&child_path, &value)?;
                        }
                        "source" => {
                            parser.check_layer(&child_path, KeyLayer::Shared)?;
                            let raw = parser.string(&child_path, &value)?;
                            config.health.stale.source = match raw.as_str() {
                                "history" => StaleSource::History,
                                "git" => StaleSource::Git,
                                "latest" => StaleSource::Latest,
                                _ => {
                                    return Err(parser.invalid(
                                        &child_path,
                                        "expected `history`, `git` or `latest`",
                                    ));
                                }
                            };
                        }
                        "review_field" => {
                            parser.check_layer(&child_path, KeyLayer::Shared)?;
                            config.health.stale.review_field =
                                parser.string(&child_path, &value)?;
                        }
                        "review_header_pattern" => {
                            parser.check_layer(&child_path, KeyLayer::Shared)?;
                            config.health.stale.review_header_pattern =
                                parser.string(&child_path, &value)?;
                        }
                        _ => parser.unknown(&child_path)?,
                    }
                }
            }
            "entry_documents" => {
                parser.check_layer(&path, KeyLayer::Shared)?;
                config.health.entry_documents = parser.string_array(&path, &value)?;
            }
            _ => parser.unknown(&path)?,
        }
    }
    Ok(())
}

fn apply_media(
    config: &mut EffectiveConfig,
    parser: &mut Parser<'_>,
    section: &str,
    value: &Value,
) -> Result<(), ErrorReport> {
    for (key, value) in visit_section(parser, section, value)? {
        let path = path_join(section, &key);
        parser.note_credential(&path);
        match key.as_str() {
            "renderer" => {
                parser.check_layer(&path, KeyLayer::Local)?;
                for (child, value) in parser.table(&path, &value)?.clone() {
                    let child_path = path_join(&path, &child);
                    parser.note_credential(&child_path);
                    let target = match child.as_str() {
                        "mathjax" => &mut config.media.renderer.mathjax,
                        "typst" => &mut config.media.renderer.typst,
                        "mermaid" => &mut config.media.renderer.mermaid,
                        _ => {
                            parser.unknown(&child_path)?;
                            continue;
                        }
                    };
                    parser.check_layer(&child_path, KeyLayer::Local)?;
                    *target = parser.string(&child_path, &value)?;
                }
            }
            "timeout_ms" => {
                parser.check_layer(&path, KeyLayer::Shared)?;
                config.media.timeout_ms = parser.duration(&path, &value)?;
            }
            "concurrency" => {
                parser.check_layer(&path, KeyLayer::Shared)?;
                config.media.concurrency = parser.u32(&path, &value)?;
            }
            "cache" => {
                parser.check_layer(&path, KeyLayer::Shared)?;
                for (child, value) in parser.table(&path, &value)?.clone() {
                    let child_path = path_join(&path, &child);
                    parser.note_credential(&child_path);
                    match child.as_str() {
                        "max_bytes" => {
                            parser.check_layer(&child_path, KeyLayer::Shared)?;
                            config.media.cache.max_bytes = parser.bytes(&child_path, &value)?;
                        }
                        _ => parser.unknown(&child_path)?,
                    }
                }
            }
            "image" => {
                parser.check_layer(&path, KeyLayer::Shared)?;
                for (child, value) in parser.table(&path, &value)?.clone() {
                    let child_path = path_join(&path, &child);
                    parser.note_credential(&child_path);
                    match child.as_str() {
                        "max_bytes" => {
                            parser.check_layer(&child_path, KeyLayer::Shared)?;
                            config.media.image.max_bytes = parser.bytes(&child_path, &value)?;
                        }
                        "max_pixels" => {
                            parser.check_layer(&child_path, KeyLayer::Shared)?;
                            config.media.image.max_pixels = parser.u64(&child_path, &value)?;
                        }
                        _ => parser.unknown(&child_path)?,
                    }
                }
            }
            "remote_images" => {
                parser.check_layer(&path, KeyLayer::Shared)?;
                config.media.remote_images = parser.bool(&path, &value)?;
            }
            _ => parser.unknown(&path)?,
        }
    }
    Ok(())
}

fn apply_plugins(
    config: &mut EffectiveConfig,
    parser: &mut Parser<'_>,
    section: &str,
    value: &Value,
) -> Result<(), ErrorReport> {
    for (key, value) in visit_section(parser, section, value)? {
        let path = path_join(section, &key);
        parser.note_credential(&path);
        match key.as_str() {
            "declarations" => {
                parser.check_layer(&path, KeyLayer::Shared)?;
                let Value::Array(items) = &value else {
                    return Err(parser.invalid(&path, "expected an array"));
                };
                config.plugins.declarations = items
                    .iter()
                    .map(|item| parser.raw_value(&path, item))
                    .collect::<Result<Vec<_>, _>>()?;
            }
            "lock" => {
                parser.check_layer(&path, KeyLayer::Shared)?;
                let mut entries = BTreeMap::new();
                for (key, value) in parser.table(&path, &value)?.clone() {
                    entries.insert(key, parser.raw_value(&path, &value)?);
                }
                config.plugins.lock = entries;
            }
            "capabilities" => {
                parser.check_layer(&path, KeyLayer::Local)?;
                let mut entries = BTreeMap::new();
                for (key, value) in parser.table(&path, &value)?.clone() {
                    entries.insert(key, parser.raw_value(&path, &value)?);
                }
                config.plugins.capabilities = entries;
            }
            _ => parser.unknown(&path)?,
        }
    }
    Ok(())
}

fn apply_agent(
    config: &mut EffectiveConfig,
    parser: &mut Parser<'_>,
    section: &str,
    value: &Value,
) -> Result<(), ErrorReport> {
    for (key, value) in visit_section(parser, section, value)? {
        let path = path_join(section, &key);
        parser.note_credential(&path);
        match key.as_str() {
            "provider" => {
                parser.check_layer(&path, KeyLayer::Local)?;
                for (child, value) in parser.table(&path, &value)?.clone() {
                    let child_path = path_join(&path, &child);
                    parser.note_credential(&child_path);
                    match child.as_str() {
                        "endpoint" => {
                            parser.check_layer(&child_path, KeyLayer::Local)?;
                            config.agent.provider.endpoint = parser.string(&child_path, &value)?;
                        }
                        "model" => {
                            parser.check_layer(&child_path, KeyLayer::Local)?;
                            config.agent.provider.model = parser.string(&child_path, &value)?;
                        }
                        "timeout_ms" => {
                            parser.check_layer(&child_path, KeyLayer::Local)?;
                            config.agent.provider.timeout_ms =
                                parser.duration(&child_path, &value)?;
                        }
                        _ => parser.unknown(&child_path)?,
                    }
                }
            }
            "context" => {
                parser.check_layer(&path, KeyLayer::Shared)?;
                for (child, value) in parser.table(&path, &value)?.clone() {
                    let child_path = path_join(&path, &child);
                    parser.note_credential(&child_path);
                    match child.as_str() {
                        "max_bytes" => {
                            parser.check_layer(&child_path, KeyLayer::Shared)?;
                            config.agent.context.max_bytes = parser.bytes(&child_path, &value)?;
                        }
                        _ => parser.unknown(&child_path)?,
                    }
                }
            }
            "workflow" => {
                parser.check_layer(&path, KeyLayer::Shared)?;
                for (child, value) in parser.table(&path, &value)?.clone() {
                    let child_path = path_join(&path, &child);
                    parser.note_credential(&child_path);
                    match child.as_str() {
                        "max_tool_rounds" => {
                            parser.check_layer(&child_path, KeyLayer::Shared)?;
                            config.agent.workflow.max_tool_rounds =
                                parser.u32(&child_path, &value)?;
                        }
                        "max_run_ms" => {
                            parser.check_layer(&child_path, KeyLayer::Shared)?;
                            config.agent.workflow.max_run_ms =
                                parser.duration(&child_path, &value)?;
                        }
                        _ => parser.unknown(&child_path)?,
                    }
                }
            }
            "remote_egress" => {
                parser.check_layer(&path, KeyLayer::Local)?;
                for (child, value) in parser.table(&path, &value)?.clone() {
                    let child_path = path_join(&path, &child);
                    parser.note_credential(&child_path);
                    match child.as_str() {
                        "confirmed" => {
                            parser.check_layer(&child_path, KeyLayer::Local)?;
                            config.agent.remote_egress.confirmed =
                                parser.bool(&child_path, &value)?;
                        }
                        _ => parser.unknown(&child_path)?,
                    }
                }
            }
            _ => parser.unknown(&path)?,
        }
    }
    Ok(())
}

fn apply_git(
    config: &mut EffectiveConfig,
    parser: &mut Parser<'_>,
    section: &str,
    value: &Value,
) -> Result<(), ErrorReport> {
    for (key, value) in visit_section(parser, section, value)? {
        let path = path_join(section, &key);
        parser.note_credential(&path);
        match key.as_str() {
            "executable" => {
                parser.check_layer(&path, KeyLayer::Local)?;
                config.git.executable = parser.string(&path, &value)?;
            }
            "refresh_interval_ms" => {
                parser.check_layer(&path, KeyLayer::Local)?;
                config.git.refresh_interval_ms = parser.duration(&path, &value)?;
            }
            "show_author_email" => {
                parser.check_layer(&path, KeyLayer::Local)?;
                config.git.show_author_email = parser.bool(&path, &value)?;
            }
            _ => parser.unknown(&path)?,
        }
    }
    Ok(())
}

fn apply_logging(
    config: &mut EffectiveConfig,
    parser: &mut Parser<'_>,
    section: &str,
    value: &Value,
) -> Result<(), ErrorReport> {
    for (key, value) in visit_section(parser, section, value)? {
        let path = path_join(section, &key);
        parser.note_credential(&path);
        match key.as_str() {
            "level" => {
                parser.check_layer(&path, KeyLayer::Local)?;
                config.logging.level = parser.string(&path, &value)?;
            }
            "format" => {
                parser.check_layer(&path, KeyLayer::Local)?;
                let raw = parser.string(&path, &value)?;
                config.logging.format = match raw.as_str() {
                    "text" => LogFormat::Text,
                    "json" => LogFormat::Json,
                    _ => return Err(parser.invalid(&path, "expected `text` or `json`")),
                };
            }
            _ => parser.unknown(&path)?,
        }
    }
    Ok(())
}
