//! Workspace aggregate.

use std::path::{Path, PathBuf};

use mdctrl_protocol::{WorkspaceId, WorkspaceSchemaVersion};

use super::config::{ConfigLayerKind, EffectiveConfig};
use super::error::WorkspaceError;
use super::state::{RootMarkers, WorkspaceState};
use crate::error::ErrorReport;

/// Absolute workspace root. Used inside the server only and never sent to clients.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct WorkspaceRoot(PathBuf);

impl WorkspaceRoot {
    /// Wraps an absolute path that the server has already normalized.
    pub fn new(path: PathBuf) -> Result<Self, ErrorReport> {
        if path.is_absolute() {
            Ok(Self(path))
        } else {
            Err(state_invalid("the workspace root must be an absolute path"))
        }
    }

    /// Returns the path.
    pub fn path(&self) -> &Path {
        &self.0
    }
}

/// Loaded workspace.
#[derive(Clone, Debug)]
pub struct Workspace {
    id: WorkspaceId,
    schema_version: WorkspaceSchemaVersion,
    root: WorkspaceRoot,
    state: WorkspaceState,
    config: EffectiveConfig,
}

impl Workspace {
    /// Builds a workspace and checks that state, markers and schema agree.
    ///
    /// `schema_version` is the version supported by this program and `observed_schema` the one
    /// found on disk.
    pub fn new(
        id: WorkspaceId,
        schema_version: WorkspaceSchemaVersion,
        root: WorkspaceRoot,
        state: WorkspaceState,
        config: EffectiveConfig,
        markers: RootMarkers,
        observed_schema: Option<WorkspaceSchemaVersion>,
    ) -> Result<Self, ErrorReport> {
        let RootMarkers {
            has_shared_config,
            has_local_state,
        } = markers;
        let has_both = has_shared_config && has_local_state;
        let is_consistent = match state {
            WorkspaceState::Ready => has_both && observed_schema == Some(schema_version),
            WorkspaceState::Migrating => {
                has_both && observed_schema.is_some_and(|found| found < schema_version)
            }
            WorkspaceState::SharedOnly => has_shared_config && !has_local_state,
            WorkspaceState::LocalOnly => has_local_state && !has_shared_config,
            WorkspaceState::Error => {
                has_both && observed_schema.is_none_or(|found| found > schema_version)
            }
        };
        if !is_consistent {
            return Err(state_invalid("the state contradicts the root markers"));
        }
        let layers: Vec<_> = config.layers.iter().map(|layer| layer.kind).collect();
        if !matches!(
            layers[..],
            [] | [ConfigLayerKind::Shared | ConfigLayerKind::Local]
                | [ConfigLayerKind::Shared, ConfigLayerKind::Local]
        ) {
            return Err(state_invalid(
                "configuration layers must be unique and ordered by priority",
            ));
        }
        Ok(Self {
            id,
            schema_version,
            root,
            state,
            config,
        })
    }

    /// Derives the state from root markers and the schema found on disk.
    pub fn classify(
        markers: RootMarkers,
        observed_schema: Option<WorkspaceSchemaVersion>,
        supported_schema: WorkspaceSchemaVersion,
    ) -> Result<WorkspaceState, ErrorReport> {
        match (markers.has_shared_config, markers.has_local_state) {
            (false, false) => Err(ErrorReport::new(WorkspaceError::NotFound)),
            (true, false) => Ok(WorkspaceState::SharedOnly),
            (false, true) => Ok(WorkspaceState::LocalOnly),
            (true, true) => match observed_schema {
                None => Err(state_invalid("the schema version cannot be read")),
                Some(found) if found == supported_schema => Ok(WorkspaceState::Ready),
                Some(found) if found < supported_schema => Ok(WorkspaceState::Migrating),
                Some(_) => Ok(WorkspaceState::Error),
            },
        }
    }

    /// Workspace identifier.
    pub fn id(&self) -> &WorkspaceId {
        &self.id
    }

    /// Schema version supported by this program.
    pub fn schema_version(&self) -> WorkspaceSchemaVersion {
        self.schema_version
    }

    /// Workspace root.
    pub fn root(&self) -> &WorkspaceRoot {
        &self.root
    }

    /// Root state.
    pub fn state(&self) -> WorkspaceState {
        self.state
    }

    /// Effective configuration.
    pub fn config(&self) -> &EffectiveConfig {
        &self.config
    }
}

fn state_invalid(reason: &str) -> ErrorReport {
    ErrorReport::new(WorkspaceError::StateInvalid {
        reason: reason.to_owned(),
    })
}
