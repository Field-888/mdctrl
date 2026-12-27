//! `init` command.

use mdctrl_protocol::domain::workspace::WorkspaceState;
use mdctrl_protocol::{WorkspaceId, WorkspaceSchemaVersion};
use mdctrl_server::{InitItem, InitOptions, init_workspace, report_to_error_info};
use serde::Serialize;

use crate::CliIo;
use crate::cli::GlobalOptions;
use crate::error::CliFailure;
use crate::output::{CliEnvelope, human, write_envelope};

/// JSON data of `init`.
#[derive(Debug, Serialize)]
pub(crate) struct InitData {
    pub state: WorkspaceState,
    pub workspace_id: WorkspaceId,
    pub schema_version: WorkspaceSchemaVersion,
    pub created: Vec<&'static str>,
    pub skipped: Vec<&'static str>,
}

/// Executes `init`.
pub(crate) fn run(global: &GlobalOptions, io: &mut CliIo) -> Result<(), CliFailure> {
    let report = init_workspace(InitOptions {
        root_hint: global.workspace.clone(),
        cwd: io.cwd.clone(),
    })
    .map_err(|report| CliFailure::from_error(report_to_error_info(report)))?;
    let data = InitData {
        state: report.state,
        workspace_id: report.workspace_id,
        schema_version: report.schema_version,
        created: report.created.into_iter().map(item_name).collect(),
        skipped: report.skipped.into_iter().map(item_name).collect(),
    };
    if global.json {
        let envelope = CliEnvelope::success("init", &data, Vec::new());
        write_envelope(&mut *io.out, &envelope).map_err(CliFailure::Io)
    } else {
        human::write_init(&mut *io.out, &data).map_err(CliFailure::Io)
    }
}

fn item_name(item: InitItem) -> &'static str {
    match item {
        InitItem::LocalStateDir => "local_state_dir",
        InitItem::LocalConfig => "local_config",
        InitItem::MetaFile => "meta_file",
        InitItem::SharedConfig => "shared_config",
        InitItem::GitIgnore => "git_ignore",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn item_names_are_stable() {
        assert_eq!(item_name(InitItem::LocalStateDir), "local_state_dir");
        assert_eq!(item_name(InitItem::LocalConfig), "local_config");
        assert_eq!(item_name(InitItem::MetaFile), "meta_file");
        assert_eq!(item_name(InitItem::SharedConfig), "shared_config");
        assert_eq!(item_name(InitItem::GitIgnore), "git_ignore");
    }

    #[test]
    fn init_data_serializes_with_the_documented_shape() {
        let data = InitData {
            state: WorkspaceState::Ready,
            workspace_id: WorkspaceId::new("opaque-id").unwrap(),
            schema_version: WorkspaceSchemaVersion(1),
            created: vec!["local_state_dir"],
            skipped: vec!["git_ignore"],
        };
        let value = serde_json::to_value(&data).unwrap();
        assert_eq!(value["state"], "ready");
        assert_eq!(value["workspace_id"], "opaque-id");
        assert_eq!(value["schema_version"], 1);
        assert_eq!(value["created"], serde_json::json!(["local_state_dir"]));
        assert_eq!(value["skipped"], serde_json::json!(["git_ignore"]));
    }
}
