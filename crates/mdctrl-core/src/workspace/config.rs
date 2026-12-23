//! Layered configuration.

use std::collections::BTreeMap;

use mdctrl_protocol::{ByteSize, ConfigFingerprint, DurationMs, Value};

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
    // Placeholder (FD-04): mapping values to sections is not implemented. Rejecting any value
    // keeps a caller from running with settings that were silently ignored.
    let filled_layer = layers.iter().find(|layer| !layer.values.is_empty());
    if filled_layer.is_some() || !overrides.values.is_empty() {
        return Err(ErrorReport::new(WorkspaceError::ConfigInvalid {
            layer: filled_layer.map(|layer| layer.kind),
            key_path: None,
            reason: "configuration values are not supported yet".to_owned(),
        }));
    }
    Ok(ConfigAssembly {
        config: EffectiveConfig {
            layers,
            ..EffectiveConfig::default()
        },
        warnings: Vec::new(),
    })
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
