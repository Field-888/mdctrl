//! Initialization, locking and startup checks on a real file system.
//!
//! Tests that need a second process start this test binary again and run only [`child_process`].

use std::collections::BTreeMap;
use std::fs;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use mdctrl_core::{
    ConfigAssembly, ConfigLayer, ConfigLayerKind, ConfigOverrides, ConfigWarningKind,
    EffectiveConfig, ErrorReport,
};
use mdctrl_protocol::domain::workspace::WorkspaceState;
use mdctrl_protocol::{ErrorInfo, Value};

use super::fs::{Fs, FsEntry, FsFile, FsMetadata, RealFs};
use super::lock::{LockError, WorkspaceLock};
use super::open::{Host, OpenedWorkspace, initialize, open};
use super::root::discover_root;
use super::server_file::ServerState;
use super::testing::{Access, HookedFs, isolated};
use crate::assembly::{InitItem, InitOptions, InitReport, StartupMode};
use crate::dispatch::report_to_error_info;
use crate::logging::Log;
use crate::util::testing::TempDir;
use crate::util::{Fallback, ManualClock, create_with};

const ALL_ITEMS: [InitItem; 5] = [
    InitItem::LocalStateDir,
    InitItem::LocalConfig,
    InitItem::GitIgnore,
    InitItem::SharedConfig,
    InitItem::MetaFile,
];
pub(super) const META: &str = ".mdctrl/meta.toml";

pub(super) fn init_with(host: &Host, root: &Path) -> Result<InitReport, ErrorInfo> {
    let options = InitOptions {
        root_hint: None,
        cwd: root.to_path_buf(),
    };
    initialize(host, &options).map_err(report_to_error_info)
}

pub(super) fn init(root: &Path) -> Result<InitReport, ErrorInfo> {
    init_with(&Host::default(), root)
}

pub(super) fn start(
    root: &Path,
    mode: StartupMode,
) -> Result<(WorkspaceLock, OpenedWorkspace), ErrorInfo> {
    open(&Host::default(), root, mode).map_err(report_to_error_info)
}

pub(super) fn code<T>(result: Result<T, ErrorInfo>) -> String {
    result.err().expect("expected a failure").code.to_string()
}

pub(super) fn detail(info: &ErrorInfo, key: &str) -> Option<Value> {
    match &info.details {
        Some(Value::Object(entries)) => entries.get(key).cloned(),
        _ => None,
    }
}

/// Relative path and content of every file. The lock file is left out.
pub(super) fn files(root: &Path) -> BTreeMap<PathBuf, Vec<u8>> {
    fn visit(root: &Path, directory: &Path, found: &mut BTreeMap<PathBuf, Vec<u8>>) {
        for entry in fs::read_dir(directory).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                visit(root, &path, found);
            } else if !path.ends_with(".mdctrl/lock") {
                let name = path.strip_prefix(root).unwrap().to_path_buf();
                found.insert(name, fs::read(&path).unwrap());
            }
        }
    }
    let mut found = BTreeMap::new();
    visit(root, root, &mut found);
    found
}

pub(super) const VALID_META: &str = "workspace_id = \"ws-test\"\nschema_version = 1\n";

// Initialization.

#[test]
fn repeated_initialization_keeps_everything() {
    let directory = TempDir::new();
    let first = init(directory.path()).unwrap();
    assert_eq!(first.created, ALL_ITEMS);
    assert!(first.skipped.is_empty());
    assert_eq!(first.state, WorkspaceState::Ready);
    assert!(first.workspace_id.as_ref().starts_with("ws-"));
    assert_eq!(first.workspace_id.as_ref().len(), 35);
    for name in ["history", "cache/tmp", "sessions", "config", "logs"] {
        assert!(directory.path().join(".mdctrl").join(name).is_dir());
    }
    assert!(!directory.path().join(".mdctrl/server.json").exists());

    directory.write("mdctrl.toml", "# 团队设置\r\n[workspace]\r\n");
    directory.write(".mdctrl/history/history.db", "data");
    directory.write("docs/a.md", "# A");
    fs::remove_dir(directory.path().join(".mdctrl/logs")).unwrap();
    let before = files(directory.path());
    let second = init(directory.path()).unwrap();
    assert!(second.created.is_empty());
    assert_eq!(second.skipped, ALL_ITEMS);
    assert_eq!(second.workspace_id, first.workspace_id);
    assert_eq!(files(directory.path()), before);
    assert!(directory.path().join(".mdctrl/logs").is_dir());
}

#[test]
fn workspaces_get_different_identifiers() {
    let clock = Arc::new(ManualClock::new(0));
    let host = Host {
        clock,
        ..Host::default()
    };
    let ids = [(); 2].map(|()| {
        let directory = TempDir::new();
        init_with(&host, directory.path()).unwrap().workspace_id
    });
    assert_ne!(ids[0], ids[1]);
}

#[test]
fn a_new_workspace_can_be_opened_with_the_configuration_of_core() {
    let directory = TempDir::new();
    let report = init(directory.path()).unwrap();
    for mode in [StartupMode::Full, StartupMode::Inspect] {
        let (_lock, opened) = start(directory.path(), mode).unwrap();
        let name = directory.path().file_name().unwrap().to_str().unwrap();
        assert_eq!(opened.info().display_name, name);
        assert_eq!(opened.info().workspace_id, report.workspace_id);
        let config = opened.config.active();
        assert_eq!(config.effective.workspace, Default::default());
        assert!(config.shared.is_some() && config.local.is_some());
    }
}

#[test]
fn git_ignore_gains_at_most_one_line() {
    let cases: [(Option<&str>, &str); 11] = [
        (None, ".mdctrl/\n"),
        (Some(""), ".mdctrl/\n"),
        (Some("target/\n"), "target/\n.mdctrl/\n"),
        (Some("target/"), "target/\n.mdctrl/\n"),
        (Some("a\r\nb"), "a\r\nb\r\n.mdctrl/\r\n"),
        (Some("a\r\n"), "a\r\n.mdctrl/\r\n"),
        (Some(".mdctrl/\nb"), ".mdctrl/\nb"),
        (Some("/.mdctrl\n"), "/.mdctrl\n"),
        (Some("\u{feff}.mdctrl/  \n"), "\u{feff}.mdctrl/  \n"),
        (Some("# .mdctrl/\n"), "# .mdctrl/\n.mdctrl/\n"),
        (Some(".mdctrl\n!.mdctrl\n"), ".mdctrl\n!.mdctrl\n.mdctrl/\n"),
    ];
    for (before, after) in cases {
        let directory = TempDir::new();
        if let Some(before) = before {
            directory.write(".gitignore", before);
        }
        for _ in 0..2 {
            init(directory.path()).unwrap();
            let content = fs::read_to_string(directory.path().join(".gitignore")).unwrap();
            assert_eq!(content, after, "from {before:?}");
        }
    }
}

#[test]
fn undecodable_git_ignore_lines_are_kept() {
    let directory = TempDir::new();
    directory.write(".gitignore", b"\xff\xfe[\nx");
    init(directory.path()).unwrap();
    let content = fs::read(directory.path().join(".gitignore")).unwrap();
    assert_eq!(content, b"\xff\xfe[\nx\n.mdctrl/\n");
}

#[test]
fn initialization_uses_the_given_directory_only() {
    let directory = TempDir::new();
    init(directory.path()).unwrap();
    fs::create_dir_all(directory.path().join("docs/nested")).unwrap();
    let nested = directory.path().join("docs/nested");
    let report = initialize(
        &Host::default(),
        &InitOptions {
            root_hint: Some(nested.clone()),
            cwd: directory.path().to_path_buf(),
        },
    )
    .unwrap();
    assert_eq!(report.created, ALL_ITEMS);
    assert!(nested.join(META).is_file());

    for inside in [".mdctrl", ".mdctrl/config"] {
        let info = init(&directory.path().join(inside)).unwrap_err();
        assert_eq!(info.code.as_ref(), "path.rejected");
        let root = directory.path().to_string_lossy().into_owned();
        assert!(!format!("{info:?}").contains(&root));
    }
    fs::create_dir_all(directory.path().join(".GIT/hooks")).unwrap();
    assert_eq!(
        code(init(&directory.path().join(".GIT/hooks"))),
        "path.rejected"
    );
    let file = directory.write("file", "");
    for missing in [directory.path().join("missing"), file] {
        assert_eq!(code(init(&missing)), "workspace.not_found");
    }
}

#[test]
fn entries_of_the_wrong_kind_are_reported_and_kept() {
    for (name, expected) in [
        (".mdctrl", "workspace.state_invalid"),
        (".mdctrl/history", "workspace.state_invalid"),
    ] {
        let directory = TempDir::new();
        directory.write(name, "mine");
        assert_eq!(code(init(directory.path())), expected);
        assert_eq!(fs::read(directory.path().join(name)).unwrap(), b"mine");
    }
    for name in ["mdctrl.toml", ".gitignore", ".mdctrl/config/local.toml"] {
        let directory = TempDir::new();
        fs::create_dir_all(directory.path().join(name)).unwrap();
        let info = init(directory.path()).unwrap_err();
        assert_eq!(info.code.as_ref(), "workspace.not_writable");
        assert_eq!(detail(&info, "area"), Some(Value::String(name.to_owned())));
        assert!(!directory.path().join(META).exists());
    }
}

#[cfg(unix)]
#[test]
fn links_never_move_the_state_out_of_the_workspace() {
    use std::os::unix::fs::symlink;
    let outside = TempDir::new();
    let directory = TempDir::new();
    symlink(outside.path(), directory.path().join(".mdctrl")).unwrap();
    assert_eq!(code(init(directory.path())), "workspace.state_invalid");
    assert_eq!(
        code(start(directory.path(), StartupMode::Full)),
        "workspace.state_invalid"
    );

    let directory = TempDir::new();
    fs::create_dir(directory.path().join(".mdctrl")).unwrap();
    symlink(
        outside.path().join("lock"),
        directory.path().join(".mdctrl/lock"),
    )
    .unwrap();
    assert_eq!(code(init(directory.path())), "workspace.not_writable");

    let directory = TempDir::new();
    let target = outside.path().join("ignore");
    fs::write(&target, "x\n").unwrap();
    symlink(&target, directory.path().join(".gitignore")).unwrap();
    assert_eq!(code(init(directory.path())), "workspace.not_writable");
    assert_eq!(outside.names(), ["ignore"]);
    assert_eq!(fs::read(&target).unwrap(), b"x\n");
}

/// Real file system that ends the process after a number of changes.
struct AbortingFs {
    remaining: AtomicUsize,
    /// Counts every step of a creation, and whether hard links exist.
    links: Option<bool>,
}

impl AbortingFs {
    fn count<T>(&self, result: io::Result<T>) -> io::Result<T> {
        if result.is_ok() && self.remaining.fetch_sub(1, Ordering::SeqCst) == 1 {
            std::process::abort();
        }
        result
    }
}

impl Fs for AbortingFs {
    fn open(&self, path: &Path) -> io::Result<Box<dyn FsFile>> {
        RealFs.open(path)
    }
    fn metadata(&self, path: &Path, follow: bool) -> io::Result<FsMetadata> {
        RealFs.metadata(path, follow)
    }
    fn read_dir(&self, path: &Path) -> io::Result<Vec<FsEntry>> {
        RealFs.read_dir(path)
    }
    fn canonicalize(&self, path: &Path) -> io::Result<PathBuf> {
        RealFs.canonicalize(path)
    }
    fn create_dir(&self, path: &Path) -> io::Result<()> {
        self.count(RealFs.create_dir(path))
    }
    fn create_exclusive(&self, path: &Path, bytes: &[u8], fallback: Fallback) -> io::Result<()> {
        let Some(has_links) = self.links else {
            return self.count(RealFs.create_exclusive(path, bytes, fallback));
        };
        let link = |from: &Path, to: &Path| {
            if has_links {
                fs::hard_link(from, to)
            } else {
                Err(io::ErrorKind::Unsupported.into())
            }
        };
        let step = || drop(self.count(Ok(())));
        create_with(path, bytes, fallback, link, &step)
    }
    fn replace(&self, path: &Path, bytes: &[u8]) -> io::Result<()> {
        self.count(RealFs.replace(path, bytes))
    }
    fn append(&self, path: &Path, expected: &FsMetadata, bytes: &[u8]) -> io::Result<()> {
        self.count(RealFs.append(path, expected, bytes))
    }
    fn remove_file(&self, path: &Path) -> io::Result<()> {
        RealFs.remove_file(path)
    }
}

#[test]
fn an_interrupted_initialization_can_be_completed() {
    let mut aborted = 0;
    loop {
        let directory = TempDir::new();
        directory.write(".gitignore", "target/");
        directory.write("docs/a.md", "# A");
        let mut child = TestChild::spawn(directory.path(), &format!("abort {}", aborted + 1));
        let success = child.process.wait().unwrap().success();
        let before = files(directory.path());
        let report = init(directory.path()).unwrap();
        assert_eq!(report.state, WorkspaceState::Ready);
        for (name, content) in &before {
            if name.as_path() != Path::new(".gitignore") {
                assert_eq!(files(directory.path()).get(name), Some(content));
            }
        }
        let ignore = fs::read_to_string(directory.path().join(".gitignore")).unwrap();
        assert_eq!(ignore, "target/\n.mdctrl/\n");
        assert_eq!(files(directory.path()).len(), 5);
        if success {
            assert!(report.created.is_empty());
            break;
        }
        aborted += 1;
    }
    // One local directory, six subdirectories and four files.
    assert_eq!(aborted, 11);
}

/// Ends the process between the steps of every creation, with and without hard links.
#[test]
fn an_initialization_can_be_completed_after_every_step_of_a_creation() {
    for links in ["linked", "unlinked"] {
        let mut steps = 0;
        loop {
            steps += 1;
            let directory = TempDir::new();
            directory.write(".gitignore", "target/");
            let action = format!("abort-{links} {steps}");
            let mut child = TestChild::spawn(directory.path(), &action);
            let success = child.process.wait().unwrap().success();
            let meta = directory.path().join(META);
            // The identity is missing or complete, never empty.
            let has_meta = meta.exists();
            assert!(
                !has_meta
                    || fs::read_to_string(&meta)
                        .unwrap()
                        .contains("schema_version = 1")
            );
            let written = files(directory.path());
            let first = init(directory.path()).unwrap();
            assert_eq!(first.created.contains(&InitItem::MetaFile), !has_meta);
            let second = init(directory.path()).unwrap();
            assert!(second.created.is_empty(), "{action}");
            assert_eq!(second.workspace_id, first.workspace_id);
            let (_lock, opened) = start(directory.path(), StartupMode::Full).unwrap();
            assert_eq!(*opened.workspace.id(), first.workspace_id);
            // At most the file of the interrupted write is left, as it was.
            let is_temporary = |name: &Path| name.to_str().unwrap().contains(".tmp-");
            let left = files(directory.path());
            let left: Vec<_> = left.iter().filter(|(name, _)| is_temporary(name)).collect();
            assert!(left.len() <= 1, "{action}: {left:?}");
            for (name, content) in left {
                assert_eq!(written.get(name), Some(content), "{action}");
            }
            if success {
                break;
            }
        }
        // Seven directories, one line, and three files with up to three steps each.
        assert!(steps > 7 + 1 + 3 * 2, "{steps}");
    }
}

// State checks.

const HISTORY: &str = ".mdctrl/history/history.db";
const PENDING_HISTORY: &str = ".mdctrl/history/history.db.ready-7";

#[test]
fn startup_follows_the_state_table() {
    type Case = (
        &'static [(&'static str, &'static str)],
        &'static str,
        &'static str,
    );
    let cases: [Case; 14] = [
        (
            &[("a.md", "")],
            "workspace.not_found",
            "workspace.not_found",
        ),
        (&[("mdctrl.toml", "")], "ready", "workspace.not_initialized"),
        (
            &[(".mdctrl/config/local.toml", "")],
            "workspace.not_initialized",
            "workspace.not_initialized",
        ),
        (
            &[("mdctrl.toml", ""), (".mdctrl/config/local.toml", "")],
            "ready",
            "workspace.not_initialized",
        ),
        (
            &[("mdctrl.toml", ""), (HISTORY, "db")],
            "workspace.state_invalid",
            "workspace.state_invalid",
        ),
        (
            &[(PENDING_HISTORY, "db")],
            "workspace.state_invalid",
            "workspace.state_invalid",
        ),
        (
            &[(META, "not toml")],
            "workspace.state_invalid",
            "workspace.state_invalid",
        ),
        (
            &[(META, "schema_version = 1")],
            "workspace.state_invalid",
            "workspace.state_invalid",
        ),
        (
            &[(META, "workspace_id = \"w\"")],
            "workspace.state_invalid",
            "workspace.state_invalid",
        ),
        (
            &[(META, "workspace_id = \"w\"\nschema_version = 0")],
            "workspace.state_invalid",
            "workspace.state_invalid",
        ),
        (
            &[(META, "workspace_id = \"w\"\nschema_version = 2")],
            "workspace.schema_unsupported",
            "workspace.schema_unsupported",
        ),
        (
            &[(META, "workspace_id = \"w\"\nschema_version = 99999999999")],
            "workspace.schema_unsupported",
            "workspace.schema_unsupported",
        ),
        (&[(META, VALID_META)], "local_only", "local_only"),
        (
            &[(META, VALID_META), ("mdctrl.toml", ""), (HISTORY, "db")],
            "ready",
            "ready",
        ),
    ];
    for (content, full, inspect) in cases {
        for (mode, expected) in [(StartupMode::Full, full), (StartupMode::Inspect, inspect)] {
            let directory = TempDir::new();
            for (name, text) in content {
                directory.write(name, text);
            }
            let before = files(directory.path());
            let host = Host {
                fs: isolated(directory.path()),
                ..Host::default()
            };
            let result = open(&host, directory.path(), mode).map_err(report_to_error_info);
            let actual = match &result {
                Ok((_, opened)) => format!("{:?}", opened.workspace.state()),
                Err(info) => info.code.to_string(),
            };
            let expected_state = match expected {
                "ready" => "Ready",
                "local_only" => "LocalOnly",
                code => code,
            };
            assert_eq!(actual, expected_state, "{content:?} in {mode:?}");
            let after = files(directory.path());
            for (name, bytes) in &before {
                assert_eq!(after.get(name), Some(bytes), "{name:?} changed");
            }
            assert!(!after.contains_key(Path::new(".gitignore")));
            let is_unchanged = result.is_err() || mode == StartupMode::Inspect;
            if is_unchanged {
                let added: Vec<_> = after
                    .keys()
                    .filter(|name| !before.contains_key(*name))
                    .filter(|name| !name.ends_with("server.json"))
                    .collect();
                assert!(added.is_empty(), "{content:?} in {mode:?} added {added:?}");
            }
        }
    }
}

#[test]
fn a_lost_identity_is_never_replaced() {
    for name in ["history.db", "history.db.ready-1766476800000"] {
        let directory = TempDir::new();
        init(directory.path()).unwrap();
        directory.write(&format!(".mdctrl/history/{name}"), "history");
        directory.write(".gitignore", "own\n");
        fs::remove_file(directory.path().join(META)).unwrap();
        let before = files(directory.path());
        assert_eq!(code(init(directory.path())), "workspace.state_invalid");
        for mode in [StartupMode::Full, StartupMode::Inspect] {
            assert_eq!(
                code(start(directory.path(), mode)),
                "workspace.state_invalid"
            );
        }
        assert_eq!(files(directory.path()), before);
    }
}

#[test]
fn a_completed_start_keeps_its_identity() {
    let directory = TempDir::new();
    directory.write("mdctrl.toml", "[workspace]\n");
    let first = start(directory.path(), StartupMode::Full).unwrap();
    let id = first.1.workspace.id().clone();
    assert!(directory.path().join(".mdctrl/config/local.toml").is_file());
    drop(first);
    let second = start(directory.path(), StartupMode::Full).unwrap();
    assert_eq!(*second.1.workspace.id(), id);
    assert_eq!(init_code_while_locked(directory.path()), "workspace.locked");
}

fn init_code_while_locked(root: &Path) -> String {
    code(init(root))
}

#[test]
fn the_nearest_marked_directory_is_the_root() {
    let directory = TempDir::new();
    let root = directory.path();
    init(root).unwrap();
    fs::create_dir_all(root.join("docs/deep")).unwrap();
    fs::create_dir_all(root.join("sub/.mdctrl/config")).unwrap();
    fs::create_dir_all(root.join("file/mdctrl.toml")).unwrap();
    for (start, expected) in [
        ("", ""),
        ("docs/deep", ""),
        ("docs/../docs", ""),
        (".mdctrl/config", ""),
        ("sub", "sub"),
        ("sub/.mdctrl/config", "sub"),
        ("file", ""),
    ] {
        let found = discover_root(&RealFs, &root.join(start)).unwrap();
        assert_eq!(found, root.join(expected), "from {start}");
    }
    let missing = discover_root(&RealFs, &root.join("none")).unwrap_err();
    assert_eq!(missing.primary().code().as_ref(), "workspace.not_found");
}

/// File system that denies access to one name.
fn denying(name: &'static str) -> Arc<dyn Fs> {
    HookedFs::shared(move |access, path| {
        if access != Access::Canonicalize && path.ends_with(name) {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        Ok(())
    })
}

#[test]
fn entries_that_cannot_be_checked_are_not_missing() {
    for name in [
        "mdctrl.toml",
        ".mdctrl",
        ".mdctrl/meta.toml",
        ".mdctrl/history",
    ] {
        let directory = TempDir::new();
        directory.write("mdctrl.toml", "");
        directory.write(".mdctrl/history/history.db", "db");
        let before = files(directory.path());
        let host = Host {
            fs: denying(name),
            ..Host::default()
        };
        assert_eq!(
            code(init_with(&host, directory.path())),
            "workspace.state_invalid"
        );
        let opened = open(&host, directory.path(), StartupMode::Full);
        assert_eq!(
            code(opened.map_err(report_to_error_info)),
            "workspace.state_invalid"
        );
        assert_eq!(files(directory.path()), before);
    }
}

#[test]
fn a_failed_server_file_does_not_stop_the_start() {
    let directory = TempDir::new();
    init(directory.path()).unwrap();
    let (log, messages) = Log::recording();
    let host = Host {
        fs: denying("server.json"),
        log,
        ..Host::default()
    };
    let opened = open(&host, directory.path(), StartupMode::Full);
    assert!(opened.is_ok());
    let messages = messages.lock().unwrap();
    assert!(
        messages
            .iter()
            .any(|text| text.contains("write server.json"))
    );
    let root = directory.path().to_string_lossy().into_owned();
    assert!(messages.iter().all(|text| !text.contains(&root)));
}

// Configuration.

#[test]
fn invalid_configuration_stops_the_start_and_names_its_layer() {
    let large = "#".repeat(1024 * 1024 + 1);
    let cases: [(&str, &[u8], &str); 6] = [
        ("mdctrl.toml", b"[workspace", "shared"),
        ("mdctrl.toml", b"\xff\xfe", "shared"),
        ("mdctrl.toml", large.as_bytes(), "shared"),
        (".mdctrl/config/local.toml", b"a = 1\na = 2", "local"),
        ("mdctrl.toml", b"[index]\nx = 9223372036854775807", "shared"),
        // The syntax is valid, but core rejects the type.
        ("mdctrl.toml", b"[workspace]\nexclude = 1", "shared"),
    ];
    for (name, content, layer) in cases {
        let directory = TempDir::new();
        init(directory.path()).unwrap();
        directory.write(name, content);
        let info = start(directory.path(), StartupMode::Full).err().unwrap();
        assert_eq!(info.code.as_ref(), "workspace.config_invalid");
        assert_eq!(detail(&info, "layer"), Some(Value::String(layer.into())));
        // The lock is free again.
        directory.write(name, "");
        start(directory.path(), StartupMode::Full).unwrap();
    }
}

/// Only the empty section of the template is left out until FD-04. Core decides about the rest.
#[test]
fn a_syntax_error_names_its_line() {
    let directory = TempDir::new();
    init(directory.path()).unwrap();
    for (text, line) in [
        ("= 1\n", "line 1:"),
        ("a = 1\n= 2\n", "line 2:"),
        ("\u{feff}= 1\n", "line 1:"),
        ("\u{feff}a = 1\n= 2\n", "line 2:"),
    ] {
        directory.write("mdctrl.toml", text);
        let info = start(directory.path(), StartupMode::Full)
            .map(drop)
            .unwrap_err();
        assert!(info.message.contains(line), "{text:?}: {}", info.message);
    }
}

#[test]
fn unknown_sections_reach_core_even_if_they_are_empty() {
    for (text, unknown) in [
        ("[workspace]\n", None),
        ("# nothing\n", None),
        ("[workspac]\n", Some("workspac")),
        ("[workspace]\n[unknown]\n", Some("unknown")),
        ("[workspace.unknown]\n", Some("workspace.unknown")),
    ] {
        let directory = TempDir::new();
        init(directory.path()).unwrap();
        directory.write("mdctrl.toml", text);
        let (_lock, opened) = start(directory.path(), StartupMode::Full).unwrap();
        let warnings = &opened.config.active().warnings;
        let found: Vec<_> = warnings
            .iter()
            .map(|warning| (warning.layer, warning.key_path.as_str(), warning.kind))
            .collect();
        let expected: Vec<_> = unknown
            .map(|path| (ConfigLayerKind::Shared, path, ConfigWarningKind::UnknownKey))
            .into_iter()
            .collect();
        assert_eq!(found, expected, "{text}");
    }
}

/// A key can hold any text, for example a path that somebody pasted at the wrong place.
#[test]
fn a_key_with_an_absolute_path_is_not_sent_to_clients() {
    for key in [
        "/srv/private docs",
        "C:\\\\private",
        "a/b \\\"c\\\" /private",
    ] {
        let directory = TempDir::new();
        init(directory.path()).unwrap();
        let text = format!("[index]\n\"{key}\" = 9223372036854775807\n");
        directory.write("mdctrl.toml", text);
        let info = start(directory.path(), StartupMode::Full).err().unwrap();
        assert_eq!(info.code.as_ref(), "workspace.config_invalid");
        let Some(Value::String(path)) = detail(&info, "key_path") else {
            panic!("the key path is missing");
        };
        assert!(path.starts_with("index.\""), "{path}");
        if !key.starts_with('a') {
            assert_eq!(path, "index.\"<path>\"");
            assert!(!format!("{info:?}").contains("private"));
        }
    }
}

/// Stands in for the section mapping of FD-04 and understands one key.
fn assemble_exclude(
    layers: &[ConfigLayer],
    _: &ConfigOverrides,
) -> Result<ConfigAssembly, ErrorReport> {
    let mut config = EffectiveConfig {
        layers: layers.to_vec(),
        ..EffectiveConfig::default()
    };
    for layer in layers {
        if let Some(Value::Object(section)) = layer.values.get("workspace")
            && let Some(Value::Array(items)) = section.get("exclude")
        {
            config.workspace.exclude = items.iter().map(|item| format!("{item:?}")).collect();
        }
    }
    Ok(ConfigAssembly {
        config,
        warnings: Vec::new(),
    })
}

#[test]
fn layers_reach_the_assembly_with_all_value_types() {
    let directory = TempDir::new();
    init(directory.path()).unwrap();
    let text = "\u{feff}when = 2026-12-23T08:00:00Z\n[workspace]\nexclude = [1, 0.5, true, 'x']\n";
    directory.write("mdctrl.toml", text);
    let host = Host {
        assemble_config: assemble_exclude,
        ..Host::default()
    };
    let (_lock, opened) = open(&host, directory.path(), StartupMode::Full).unwrap();
    let active = opened.config.active();
    assert_eq!(
        active.effective.workspace.exclude,
        ["Integer(1)", "Float(0.5)", "Bool(true)", "String(\"x\")"]
    );
    let shared = &active.effective.layers[0];
    assert_eq!(
        shared.values.get("when"),
        Some(&Value::String("2026-12-23T08:00:00Z".to_owned()))
    );
    let expected = crate::util::fingerprint(text.as_bytes());
    assert_eq!(active.shared.as_ref().unwrap().as_str(), expected);
}

// Lock and server.json.

#[test]
fn one_process_cannot_hold_the_lock_twice() {
    let directory = TempDir::new();
    let first = WorkspaceLock::acquire(directory.path()).unwrap();
    assert!(matches!(
        WorkspaceLock::acquire(directory.path()),
        Err(LockError::Held)
    ));
    drop(first);
    assert_eq!(fs::read(directory.path().join("lock")).unwrap(), b"");
    let second = WorkspaceLock::acquire(directory.path()).unwrap();
    second.leak_until_exit();
    assert!(matches!(
        WorkspaceLock::acquire(directory.path()),
        Err(LockError::Held)
    ));
}

/// Another thread that starts processes inherits the open lock file for a moment.
#[cfg(unix)]
#[test]
fn a_released_lock_is_free_while_other_threads_start_processes() {
    let is_done = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let spawners = [(); 4].map(|()| {
        let is_done = Arc::clone(&is_done);
        std::thread::spawn(move || {
            while !is_done.load(Ordering::SeqCst) {
                let _ = Command::new("true").status();
            }
        })
    });
    let directory = TempDir::new();
    for _ in 0..2000 {
        drop(WorkspaceLock::acquire(directory.path()).unwrap());
    }
    is_done.store(true, Ordering::SeqCst);
    for spawner in spawners {
        spawner.join().unwrap();
    }
}

#[test]
fn the_holder_is_described_only_by_a_valid_file() {
    let directory = TempDir::new();
    init(directory.path()).unwrap();
    let (lock, mut opened) = start(directory.path(), StartupMode::Full).unwrap();
    opened
        .server_file
        .write(ServerState::Serving, &Log::default());
    let path = directory.path().join(".mdctrl/server.json");
    let valid = fs::read_to_string(&path).unwrap();
    let written: serde_json::Value = serde_json::from_str(&valid).unwrap();
    assert_eq!(written["format"], 1);
    assert_eq!(written["mode"], "embedded");
    assert_eq!(written["state"], "serving");
    assert!(written.get("endpoint").is_none());

    let info = start(directory.path(), StartupMode::Full).err().unwrap();
    assert_eq!(info.code.as_ref(), "workspace.locked");
    assert!(info.retryable);
    let pid = Value::Integer(std::process::id().into());
    assert_eq!(detail(&info, "pid"), Some(pid));

    let other = valid.replace(opened.workspace.id().as_ref(), "ws-other");
    let oversized = format!("{valid}{}", " ".repeat(64 * 1024));
    for content in ["", "{", "[]", &other, &oversized] {
        fs::write(&path, content).unwrap();
        for mode in [StartupMode::Full, StartupMode::Inspect] {
            let info = start(directory.path(), mode).err().unwrap();
            assert_eq!(info.code.as_ref(), "workspace.locked");
            assert_eq!(info.details, None);
        }
    }
    fs::remove_file(&path).unwrap();
    let info = init(directory.path()).unwrap_err();
    assert_eq!(
        (info.code.as_ref(), info.details),
        ("workspace.locked", None)
    );
    drop(lock);
    start(directory.path(), StartupMode::Full).unwrap();
}

#[test]
fn exactly_one_of_two_processes_opens_the_workspace() {
    for _ in 0..5 {
        let directory = TempDir::new();
        init(directory.path()).unwrap();
        let mut children = [(); 2].map(|()| TestChild::spawn(directory.path(), "hold"));
        for child in &mut children {
            child.send("go");
        }
        let mut results = children.each_mut().map(TestChild::result);
        results.sort();
        assert_eq!(results, ["opened", "workspace.locked"]);
    }
}

#[test]
fn a_killed_holder_does_not_block_the_next_start() {
    let directory = TempDir::new();
    init(directory.path()).unwrap();
    let mut child = TestChild::spawn(directory.path(), "hold");
    child.send("go");
    assert_eq!(child.result(), "opened");
    let info = start(directory.path(), StartupMode::Full).err().unwrap();
    assert_eq!(info.code.as_ref(), "workspace.locked");
    let pid = Value::Integer(child.process.id().into());
    assert_eq!(detail(&info, "pid"), Some(pid));
    assert_eq!(init_code_while_locked(directory.path()), "workspace.locked");

    child.process.kill().unwrap();
    child.process.wait().unwrap();
    let path = directory.path().join(".mdctrl/server.json");
    assert!(path.is_file());
    let (_lock, opened) = start(directory.path(), StartupMode::Full).unwrap();
    assert_eq!(opened.server_file.lock_info().pid, std::process::id());
    opened.server_file.remove().unwrap();
    assert!(!path.exists());
}

// Second process.

const CHILD_ROOT: &str = "MDCTRL_TEST_ROOT";
const CHILD_ACTION: &str = "MDCTRL_TEST_ACTION";

struct TestChild {
    process: Child,
    input: ChildStdin,
    output: BufReader<ChildStdout>,
}

impl TestChild {
    fn spawn(root: &Path, action: &str) -> Self {
        let mut process = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "workspace::tests::child_process", "--nocapture"])
            .env(CHILD_ROOT, root)
            .env(CHILD_ACTION, action)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        Self {
            input: process.stdin.take().unwrap(),
            output: BufReader::new(process.stdout.take().unwrap()),
            process,
        }
    }

    fn send(&mut self, line: &str) {
        writeln!(self.input, "{line}").unwrap();
    }

    fn result(&mut self) -> String {
        let mut line = String::new();
        loop {
            line.clear();
            assert_ne!(self.output.read_line(&mut line).unwrap(), 0);
            if let Some((_, result)) = line.split_once("RESULT ") {
                return result.trim_end().to_owned();
            }
        }
    }
}

impl Drop for TestChild {
    fn drop(&mut self) {
        let _ = self.process.kill();
        let _ = self.process.wait();
    }
}

/// Does nothing in a normal run. [`TestChild`] runs it with an action.
#[test]
fn child_process() {
    let (Some(root), Ok(action)) = (std::env::var_os(CHILD_ROOT), std::env::var(CHILD_ACTION))
    else {
        return;
    };
    let root = PathBuf::from(root);
    if let Some((action, steps)) = action.split_once(' ') {
        let links = match action {
            "abort-linked" => Some(true),
            "abort-unlinked" => Some(false),
            _ => None,
        };
        let host = Host {
            fs: Arc::new(AbortingFs {
                remaining: AtomicUsize::new(steps.parse().unwrap()),
                links,
            }),
            ..Host::default()
        };
        init_with(&host, &root).unwrap();
        return;
    }
    let mut line = String::new();
    io::stdin().read_line(&mut line).unwrap();
    let opened = start(&root, StartupMode::Full);
    match &opened {
        Ok(_) => println!("RESULT opened"),
        Err(info) => println!("RESULT {}", info.code),
    }
    // Keeps the lock until the parent closes the pipe or ends this process.
    let _ = io::stdin().read_to_end(&mut Vec::new());
}
