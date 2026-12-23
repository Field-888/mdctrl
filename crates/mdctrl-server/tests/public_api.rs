//! The public entry points fail without side effects until they are implemented.

use std::fs;
use std::path::PathBuf;

use mdctrl_server::{
    InitOptions, ServerOptions, StartupMode, init_workspace, report_to_error_info, start_embedded,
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
fn unavailable_entry_points_report_internal_and_change_nothing() {
    let directory = TempDir::new("public-api");
    let init = init_workspace(InitOptions {
        root_hint: Some(directory.0.clone()),
        cwd: directory.0.clone(),
    });
    assert_eq!(
        report_to_error_info(init.unwrap_err()).code.as_ref(),
        "internal"
    );

    for mode in [StartupMode::Full, StartupMode::Inspect] {
        let result = start_embedded(ServerOptions {
            root_hint: None,
            cwd: directory.0.clone(),
            mode,
        });
        let info = report_to_error_info(result.err().unwrap());
        assert_eq!(info.code.as_ref(), "internal");
        assert!(!info.retryable);
        assert!(!info.message.contains(&*directory.0.to_string_lossy()));
    }
    assert!(directory.is_empty());
}
