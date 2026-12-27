//! Behavior of the public entry points as the command line uses them.

use std::fs;
use std::path::PathBuf;

use mdctrl_protocol::domain::workspace::WorkspaceState;
use mdctrl_server::{
    InitItem, InitOptions, ServerOptions, StartupMode, init_workspace, report_to_error_info,
    start_embedded,
};

/// Empty directory below the system temporary directory, removed on drop.
struct TempDir(PathBuf);

impl TempDir {
    fn new(name: &str) -> Self {
        let path = std::env::temp_dir().join(format!("mdctrl-{name}-{}", std::process::id()));
        fs::create_dir(&path).unwrap();
        Self(path)
    }

    fn is_empty(&self) -> bool {
        fs::read_dir(&self.0).unwrap().next().is_none()
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn initialization_reports_what_it_created() {
    let directory = TempDir::new("public-init");
    let options = InitOptions {
        root_hint: Some(directory.0.clone()),
        cwd: directory.0.join("ignored-because-of-the-hint"),
    };
    let first = init_workspace(options.clone()).unwrap();
    assert_eq!(first.state, WorkspaceState::Ready);
    assert_eq!(first.schema_version.0, 1);
    assert!(first.skipped.is_empty());
    let items = [
        InitItem::LocalStateDir,
        InitItem::LocalConfig,
        InitItem::GitIgnore,
        InitItem::SharedConfig,
        InitItem::MetaFile,
    ];
    assert_eq!(first.created, items);
    for name in ["mdctrl.toml", ".gitignore", ".mdctrl/meta.toml"] {
        assert!(directory.0.join(name).is_file(), "{name}");
    }
    let text = format!("{first:?}");
    assert!(!text.contains(&*directory.0.to_string_lossy()));

    // The lock was released, and nothing is created twice.
    let second = init_workspace(options).unwrap();
    assert_eq!(second.workspace_id, first.workspace_id);
    assert!(second.created.is_empty());
    assert_eq!(second.skipped, items);
}

#[test]
fn a_missing_directory_is_reported_and_not_created() {
    let directory = TempDir::new("public-init-failure");
    let result = init_workspace(InitOptions {
        root_hint: Some(directory.0.join("missing")),
        cwd: directory.0.clone(),
    });
    let info = report_to_error_info(result.unwrap_err());
    assert_eq!(info.code.as_ref(), "workspace.not_found");
    assert!(directory.is_empty());
}

#[test]
fn a_server_that_cannot_start_changes_nothing() {
    let directory = TempDir::new("public-start");
    // Ends the search for a workspace here, whatever the directories above contain.
    fs::write(directory.0.join("mdctrl.toml"), "").unwrap();
    let missing = directory.0.join("missing");
    for (mode, root_hint, code) in [
        (StartupMode::Full, Some(missing), "workspace.not_found"),
        (StartupMode::Inspect, None, "workspace.not_initialized"),
    ] {
        let result = start_embedded(ServerOptions {
            root_hint,
            cwd: directory.0.clone(),
            mode,
        });
        let info = report_to_error_info(result.err().unwrap());
        assert_eq!(info.code.as_ref(), code);
        assert!(!info.retryable);
        assert!(!info.message.contains(&*directory.0.to_string_lossy()));
    }
    assert_eq!(fs::read_dir(&directory.0).unwrap().count(), 1);
}
