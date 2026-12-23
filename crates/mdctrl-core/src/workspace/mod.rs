//! Workspace identity, root state and effective configuration.

mod config;
mod error;
mod model;
mod path;
mod state;

pub use config::{
    AgentConfig, AgentContextConfig, AgentProviderConfig, AgentWorkflowConfig, ConfigAssembly,
    ConfigLayer, ConfigLayerKind, ConfigOverrides, ConfigWarning, ConfigWarningKind,
    EffectiveConfig, GitConfig, HealthConfig, HealthRules, HistoryConfig, HistoryRetentionConfig,
    HistorySeriesConfig, IndexConfig, IndexWeights, LogFormat, LoggingConfig, MediaCacheConfig,
    MediaConfig, MediaImageConfig, MediaRendererConfig, PluginsConfig, RemoteEgressConfig,
    RuleConfig, RuleSeverity, StaleConfig, StaleSource, TagsConfig, Tokenizer, WorkspaceConfig,
    assemble_config,
};
pub use error::{LockHolder, LockMode, WorkspaceError};
pub use model::{Workspace, WorkspaceRoot};
pub use path::validate_document_path;
pub use state::{RootMarkers, WorkspaceState};
