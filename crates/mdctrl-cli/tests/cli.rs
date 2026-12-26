//! Help, version, parsing, output, and exit codes of the CLI entry point.

use std::cell::RefCell;
use std::ffi::OsString;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use mdctrl_cli::{CliEnv, CliIo, run};
use mdctrl_server::{ServerOptions, StartupMode, start_embedded};
use serde_json::Value;

const VERSION: &str = concat!("mdctrl ", env!("CARGO_PKG_VERSION"), "\n");

#[derive(Clone, Default)]
struct Buffer(Rc<RefCell<Vec<u8>>>);

impl Buffer {
    fn text(&self) -> String {
        String::from_utf8(self.0.borrow().clone()).unwrap()
    }
}

impl Write for Buffer {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.0.borrow_mut().write(bytes)
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

struct Failing(io::ErrorKind);

impl Write for Failing {
    fn write(&mut self, _bytes: &[u8]) -> io::Result<usize> {
        Err(self.0.into())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

struct TempDir(PathBuf);

impl TempDir {
    fn new(label: &str) -> Self {
        let path =
            std::env::temp_dir().join(format!("mdctrl-cli-test-{label}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&path);
        std::fs::create_dir_all(&path).unwrap();
        Self(path)
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn cli_io(out: impl Write + 'static, err: impl Write + 'static, cwd: &Path) -> CliIo {
    CliIo {
        out: Box::new(out),
        err: Box::new(err),
        cwd: cwd.to_path_buf(),
        env: CliEnv::default(),
        interrupt: Arc::new(AtomicBool::new(false)),
    }
}

fn run_entry(args: &[&str], cwd: &Path) -> (String, String, ExitCode) {
    let (stdout, stderr) = (Buffer::default(), Buffer::default());
    let mut io = cli_io(stdout.clone(), stderr.clone(), cwd);
    let code = run(args.iter().map(OsString::from), &mut io);
    (stdout.text(), stderr.text(), code)
}

fn run_binary(args: &[&str], cwd: &Path) -> (String, String, Option<i32>) {
    let output = Command::new(env!("CARGO_BIN_EXE_mdctrl"))
        .args(args)
        .current_dir(cwd)
        .output()
        .unwrap();
    (
        String::from_utf8(output.stdout).unwrap(),
        String::from_utf8(output.stderr).unwrap(),
        output.status.code(),
    )
}

#[test]
fn real_server_drives_search_find_and_first_index() {
    let cwd = TempDir::new("real-search");
    let docs = cwd.path().join("docs");
    std::fs::create_dir_all(&docs).unwrap();
    std::fs::write(docs.join("alpha.md"), "# Alpha\n\nA needle in the body.\n").unwrap();
    std::fs::write(docs.join("beta.md"), "# Beta\n\nOther text.\n").unwrap();

    let (stdout, stderr, code) = run_entry(&["init", "--json"], cwd.path());
    assert_eq!(code, ExitCode::SUCCESS);
    assert!(stderr.is_empty());
    assert_eq!(serde_json::from_str::<Value>(&stdout).unwrap()["ok"], true);

    // A small corpus on a fresh workspace builds the index and returns the hit.
    let (stdout, stderr, code) = run_binary(&["search", "needle", "--json"], cwd.path());
    assert_eq!(code, Some(0), "{stderr}");
    let envelope: Value = serde_json::from_str(&stdout).unwrap();
    assert_eq!(envelope["ok"], true);
    let hits = envelope["data"]["hits"].as_array().unwrap();
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0]["path"], "docs/alpha.md");
    assert_eq!(hits[0]["title"], "Alpha");
    assert!(
        hits[0]["snippet"]["text"]
            .as_str()
            .is_some_and(|text| text.contains("needle"))
    );
    assert!(envelope["data"]["index_version"].as_u64().unwrap() >= 1);
    let first_version = envelope["data"]["index_version"].clone();

    let (stdout, stderr, code) = run_binary(
        &["search", "needle", "--json", "--path", "./docs/"],
        cwd.path(),
    );
    assert_eq!(code, Some(0), "{stderr}");
    let prefixed: Value = serde_json::from_str(&stdout).unwrap();
    assert_eq!(prefixed["data"]["hits"].as_array().unwrap().len(), 1);

    let (stdout, stderr, code) = run_binary(
        &["search", "needle", "--json", "--path", "other/"],
        cwd.path(),
    );
    assert_eq!(code, Some(0), "{stderr}");
    let empty: Value = serde_json::from_str(&stdout).unwrap();
    assert!(empty["data"]["hits"].as_array().unwrap().is_empty());

    let (stdout, stderr, code) = run_binary(&["search", "needle", "--no-color"], cwd.path());
    assert_eq!(code, Some(0), "{stderr}");
    assert!(stdout.contains("docs/alpha.md:3"));
    assert!(stdout.contains("Alpha"));
    assert!(stdout.contains("1 result, index version"));
    assert!(!stdout.contains('\u{1b}'));

    let (stdout, stderr, code) = run_binary(&["find", "alpha", "--json"], cwd.path());
    assert_eq!(code, Some(0), "{stderr}");
    let found: Value = serde_json::from_str(&stdout).unwrap();
    assert_eq!(found["ok"], true);
    let hits = found["data"]["hits"].as_array().unwrap();
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0]["path"], "docs/alpha.md");
    assert_eq!(found["data"]["page"]["total"], 1);

    // After a document changes, the next real query observes a newer index version.
    let first_version = first_version.as_u64().unwrap();
    std::fs::write(
        docs.join("alpha.md"),
        "# Alpha\n\nA needle in the body. Fresh horizon added.\n",
    )
    .unwrap();
    let (stdout, stderr, code) = run_binary(&["search", "horizon", "--json"], cwd.path());
    assert_eq!(code, Some(0), "{stderr}");
    let updated: Value = serde_json::from_str(&stdout).unwrap();
    assert_eq!(updated["ok"], true);
    let hits = updated["data"]["hits"].as_array().unwrap();
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0]["path"], "docs/alpha.md");
    assert!(updated["data"]["index_version"].as_u64().unwrap() > first_version);
}

#[test]
fn open_starts_a_real_server_and_always_releases_the_lock() {
    let cwd = TempDir::new("open-real");
    let docs = cwd.path().join("docs");
    std::fs::create_dir_all(&docs).unwrap();
    std::fs::write(docs.join("alpha.md"), "# Alpha\n\nBody.\n").unwrap();
    let (_, _, code) = run_entry(&["init", "--json"], cwd.path());
    assert_eq!(code, ExitCode::SUCCESS);

    // A piped process has no interactive terminal: open must report the terminal error,
    // exit 1, and still close the session and release the workspace lock.
    let (stdout, stderr, code) = run_binary(&["open", "docs/alpha.md"], cwd.path());
    assert_eq!(code, Some(1));
    assert!(stdout.is_empty());
    assert!(stderr.starts_with("error[internal]: "));
    assert!(stderr.contains("interactive terminal"));

    let (stdout, stderr, code) = run_binary(&["status", "--json"], cwd.path());
    assert_eq!(code, Some(0), "{stderr}");
    assert!(stderr.is_empty());
    assert_eq!(serde_json::from_str::<Value>(&stdout).unwrap()["ok"], true);

    let (_, stderr, code) = run_binary(&["open", "docs/alpha.md"], cwd.path());
    assert_eq!(code, Some(1));
    assert!(!stderr.contains("workspace.locked"));

    let missing = cwd.path().join("missing-workspace");
    let (stdout, stderr, code) = run_binary(
        &[
            "open",
            "docs/alpha.md",
            "--workspace",
            missing.to_str().unwrap(),
        ],
        cwd.path(),
    );
    assert_eq!(code, Some(3));
    assert!(stdout.is_empty());
    assert!(stderr.starts_with("error[workspace.not_found]: "));
}

#[test]
fn a_locked_workspace_rejects_search_and_open_with_exit_three() {
    let cwd = TempDir::new("locked");
    let (_, _, code) = run_entry(&["init", "--json"], cwd.path());
    assert_eq!(code, ExitCode::SUCCESS);
    let (handle, client) = start_embedded(ServerOptions {
        root_hint: Some(cwd.path().to_path_buf()),
        cwd: cwd.path().to_path_buf(),
        mode: StartupMode::Full,
    })
    .unwrap();

    let (stdout, stderr, code) = run_entry(&["search", "q", "--json"], cwd.path());
    assert_eq!(code, ExitCode::from(3));
    assert!(stderr.is_empty());
    let envelope: Value = serde_json::from_str(&stdout).unwrap();
    assert_eq!(envelope["ok"], false);
    assert_eq!(envelope["error"]["code"], "workspace.locked");

    let (stdout, stderr, code) = run_binary(&["open", "docs/a.md"], cwd.path());
    assert_eq!(code, Some(3));
    assert!(stdout.is_empty());
    assert!(stderr.starts_with("error[workspace.locked]: "));

    drop(client);
    handle.shutdown().unwrap();
    let (stdout, stderr, code) = run_entry(&["status", "--json"], cwd.path());
    assert_eq!(code, ExitCode::SUCCESS);
    assert!(stderr.is_empty());
    assert_eq!(serde_json::from_str::<Value>(&stdout).unwrap()["ok"], true);
}

#[test]
fn help_and_version_are_available_without_a_server() {
    let cwd = TempDir::new("help");
    for args in [&[][..], &["--help"][..], &["-h"][..]] {
        let (stdout, stderr, code) = run_entry(args, cwd.path());
        assert_eq!(code, ExitCode::SUCCESS, "{args:?}");
        assert!(stderr.is_empty(), "{args:?}");
        assert!(stdout.starts_with(&format!("mdctrl {}\n", env!("CARGO_PKG_VERSION"))));
        assert!(stdout.contains("target branch: mvp/1-reading-search"));
        assert!(stdout.contains("Commands:\n  init"));
        assert!(stdout.contains("  search"));
        assert!(stdout.contains("  status"));
    }
    for args in [&["--version"][..], &["-V"][..]] {
        let (stdout, stderr, code) = run_entry(args, cwd.path());
        assert_eq!(code, ExitCode::SUCCESS);
        assert_eq!(stdout, VERSION);
        assert!(stderr.is_empty());
    }
    let (stdout, stderr, code) = run_entry(&["search", "--help"], cwd.path());
    assert_eq!(code, ExitCode::SUCCESS);
    assert!(stderr.is_empty());
    assert!(stdout.contains("Usage: mdctrl search <query>"));
    assert!(stdout.contains("`--path docs/` matches only"));
    let (stdout, _, _) = run_entry(&["open", "--help"], cwd.path());
    assert!(stdout.contains("--pane <pane>      nav | document | context"));
    assert!(stdout.contains("--json is not allowed"));
}

#[test]
fn usage_errors_exit_two_and_never_write_a_json_envelope() {
    let cwd = TempDir::new("usage");
    for (args, needle) in [
        (&["--bogus"][..], "unknown option: --bogus"),
        (&["bogus"][..], "unknown command: bogus"),
        (&["--workspace"][..], "missing value for --workspace"),
        (&["search"][..], "missing <query>"),
        (&["open"][..], "missing <path> for open"),
        (&["search", "q", "--limit", "0"][..], "positive integer"),
        (
            &["open", "a.md", "--json"][..],
            "--json cannot be used with open",
        ),
        (&["--json", "--json-stream"][..], "--json and --json-stream"),
        (
            &["search", "q", "--json-stream"][..],
            "--json-stream is not supported",
        ),
        (&["open", "a.md", "--pane", "side"][..], "invalid --pane"),
        (&["init", "extra"][..], "unexpected argument"),
        (&["--json", "--bogus"][..], "unknown option: --bogus"),
    ] {
        let (stdout, stderr, code) = run_entry(args, cwd.path());
        assert_eq!(code, ExitCode::from(2), "{args:?}");
        assert!(stdout.is_empty(), "{args:?}: {stdout:?}");
        assert!(stderr.starts_with("error: "), "{args:?}: {stderr:?}");
        assert!(stderr.contains(needle), "{args:?}: {stderr:?}");
        assert!(stderr.contains("Run 'mdctrl --help' for usage."));
    }
}

#[test]
fn lexical_path_errors_use_exit_three_and_keep_json_envelopes() {
    let cwd = TempDir::new("path");
    let (stdout, stderr, code) = run_entry(&["open", "/abs.md"], cwd.path());
    assert_eq!(code, ExitCode::from(3));
    assert!(stdout.is_empty());
    assert!(stderr.contains("error[path.rejected]:"));

    for args in [
        &["search", "q", "--path", "../docs", "--json"][..],
        &["find", "p", "--path", "/docs", "--json"][..],
        &["search", "q", "--path", "docs//a", "--json"][..],
    ] {
        let (stdout, stderr, code) = run_entry(args, cwd.path());
        assert_eq!(code, ExitCode::from(3), "{args:?}");
        assert!(stderr.is_empty(), "{args:?}");
        assert_eq!(stdout.lines().count(), 1, "{args:?}");
        let envelope: Value = serde_json::from_str(&stdout).unwrap();
        assert_eq!(envelope["schema_version"], 1);
        assert_eq!(envelope["command"], args[0]);
        assert_eq!(envelope["ok"], false);
        assert!(envelope["data"].is_null());
        assert_eq!(envelope["error"]["code"], "path.rejected");
        assert_eq!(envelope["warnings"], serde_json::json!([]));
    }
}

#[test]
fn command_failures_write_one_envelope_in_json_mode_and_human_errors_otherwise() {
    let cwd = TempDir::new("failure");
    for args in [
        &["status", "--json"][..],
        &["search", "q", "--json", "--path", "./docs/"][..],
    ] {
        let (stdout, stderr, code) = run_entry(args, cwd.path());
        assert_eq!(code, ExitCode::from(3), "{args:?}");
        assert!(stderr.is_empty(), "{args:?}: {stderr:?}");
        assert_eq!(stdout.lines().count(), 1, "{args:?}");
        let envelope: Value = serde_json::from_str(&stdout).unwrap();
        assert_eq!(envelope["schema_version"], 1);
        assert_eq!(envelope["command"], args[0]);
        assert_eq!(envelope["ok"], false);
        assert!(envelope["data"].is_null());
        assert_eq!(envelope["error"]["code"], "workspace.not_found");
        assert!(
            envelope["error"]["message"]
                .as_str()
                .is_some_and(|m| !m.is_empty())
        );
        assert_eq!(envelope["warnings"], serde_json::json!([]));
    }

    let missing = cwd.path().join("missing-workspace");
    let missing = missing.to_str().unwrap();
    let (stdout, stderr, code) = run_entry(&["init", "--json", "--workspace", missing], cwd.path());
    assert_eq!(code, ExitCode::from(3));
    assert!(stderr.is_empty());
    assert_eq!(stdout.lines().count(), 1);
    let envelope: Value = serde_json::from_str(&stdout).unwrap();
    assert_eq!(envelope["command"], "init");
    assert_eq!(envelope["ok"], false);
    assert_eq!(envelope["error"]["code"], "workspace.not_found");
    assert_eq!(envelope["warnings"], serde_json::json!([]));

    for args in [&["status"][..], &["search", "q"][..]] {
        let (stdout, stderr, code) = run_entry(args, cwd.path());
        assert_eq!(code, ExitCode::from(3), "{args:?}");
        assert!(stdout.is_empty(), "{args:?}");
        assert!(
            stderr.starts_with("error[workspace.not_found]: "),
            "{args:?}: {stderr:?}"
        );
    }

    let (stdout, stderr, code) = run_entry(&["init", "--workspace", missing], cwd.path());
    assert_eq!(code, ExitCode::from(3));
    assert!(stdout.is_empty());
    assert!(stderr.starts_with("error[workspace.not_found]: "));

    let (stdout, stderr, code) = run_entry(&["search", "q", "--json", "--verbose"], cwd.path());
    assert_eq!(code, ExitCode::from(3));
    assert!(stderr.contains("verbose: search query_bytes=1 limit=20"));
    let envelope: Value = serde_json::from_str(&stdout).unwrap();
    assert_eq!(envelope["ok"], false);
    assert_eq!(envelope["error"]["code"], "workspace.not_found");
}

#[test]
fn init_creates_workspace_and_repeats_idempotently() {
    let cwd = TempDir::new("init");
    let (stdout, stderr, code) = run_entry(&["init", "--json"], cwd.path());
    assert_eq!(code, ExitCode::SUCCESS);
    assert!(stderr.is_empty());
    assert_eq!(stdout.lines().count(), 1);
    let first: Value = serde_json::from_str(&stdout).unwrap();
    assert_eq!(first["command"], "init");
    assert_eq!(first["ok"], true);
    assert_eq!(first["data"]["state"], "ready");
    assert_eq!(first["data"]["schema_version"], 1);
    let workspace_id = first["data"]["workspace_id"].as_str().unwrap();
    assert!(workspace_id.starts_with("ws-"));
    let created = first["data"]["created"].as_array().unwrap();
    let skipped = first["data"]["skipped"].as_array().unwrap();
    assert!(!created.is_empty());
    assert!(created.iter().any(|item| item == "meta_file"));
    assert!(skipped.iter().all(|item| !created.contains(item)));

    let (stdout, stderr, code) = run_entry(&["init", "--json"], cwd.path());
    assert_eq!(code, ExitCode::SUCCESS);
    assert!(stderr.is_empty());
    let second: Value = serde_json::from_str(&stdout).unwrap();
    assert_eq!(second["ok"], true);
    assert_eq!(second["data"]["workspace_id"], workspace_id);
    assert!(second["data"]["created"].as_array().unwrap().is_empty());
    let skipped = second["data"]["skipped"].as_array().unwrap();
    assert!(skipped.iter().any(|item| item == "meta_file"));
    assert_ne!(first["data"]["created"], second["data"]["created"]);

    let human = TempDir::new("init-human");
    let (stdout, stderr, code) = run_entry(&["init"], human.path());
    assert_eq!(code, ExitCode::SUCCESS);
    assert!(stderr.is_empty());
    assert!(stdout.starts_with("state: ready\n"));
    assert!(stdout.contains("workspace_id: ws-"));
}

#[test]
fn interruption_exits_130() {
    let cwd = TempDir::new("interrupt");
    let (stdout, stderr) = (Buffer::default(), Buffer::default());
    let mut io = cli_io(stdout.clone(), stderr.clone(), cwd.path());
    io.interrupt = Arc::new(AtomicBool::new(true));
    let code = run([OsString::from("status")], &mut io);
    assert_eq!(code, ExitCode::from(130));
    assert!(stdout.text().is_empty());
    assert!(stderr.text().contains("error[runtime.cancelled]:"));
}

#[test]
fn binary_and_entry_point_agree_on_representative_commands() {
    let cwd = TempDir::new("parity");
    // Initialize once so stateful commands compare the same workspace state.
    let (stdout, stderr, code) = run_entry(&["init", "--json"], cwd.path());
    assert_eq!(code, ExitCode::SUCCESS);
    assert!(stderr.is_empty());
    assert_eq!(serde_json::from_str::<Value>(&stdout).unwrap()["ok"], true);
    for args in [
        &["--help"][..],
        &["--version"][..],
        &["--bogus"][..],
        &["search", "--help"][..],
        &["open", "a.md", "--json"][..],
        &["init", "--json"][..],
        &["search", "q", "--path", "/docs", "--json"][..],
    ] {
        let (entry_out, entry_err, entry_code) = run_entry(args, cwd.path());
        let (binary_out, binary_err, binary_code) = run_binary(args, cwd.path());
        assert_eq!(binary_out, entry_out, "{args:?}");
        assert_eq!(binary_err, entry_err, "{args:?}");
        let entry_code = match entry_code {
            code if code == ExitCode::SUCCESS => Some(0),
            code if code == ExitCode::FAILURE => Some(1),
            code if code == ExitCode::from(2) => Some(2),
            code if code == ExitCode::from(3) => Some(3),
            _ => None,
        };
        assert_eq!(binary_code, entry_code, "{args:?}");
    }

    // `status` succeeds now; compare the stable fields and ignore timestamps and pid.
    let (entry_out, entry_err, entry_code) = run_entry(&["status", "--json"], cwd.path());
    let (binary_out, binary_err, binary_code) = run_binary(&["status", "--json"], cwd.path());
    assert_eq!(entry_code, ExitCode::SUCCESS);
    assert_eq!(binary_code, Some(0));
    assert!(entry_err.is_empty());
    assert!(binary_err.is_empty());
    let entry_status: Value = serde_json::from_str(&entry_out).unwrap();
    let binary_status: Value = serde_json::from_str(&binary_out).unwrap();
    assert_eq!(entry_status["ok"], true);
    assert_eq!(binary_status["ok"], true);
    assert_eq!(
        normalize_status(entry_status),
        normalize_status(binary_status)
    );
}

fn normalize_status(mut value: Value) -> Value {
    for pointer in [
        "/data/workspace/updated_at",
        "/data/workspace/scan_summary/updated_at",
        "/data/workspace/lock/pid",
        "/data/workspace/lock/started_at",
        "/data/index/updated_at",
        "/data/index/coverage/updated_at",
    ] {
        if let Some(slot) = value.pointer_mut(pointer) {
            *slot = Value::Null;
        }
    }
    value
}

#[test]
fn a_closed_pipe_is_not_a_failure_but_other_write_errors_are() {
    let cwd = TempDir::new("pipe");
    let version = || [OsString::from("--version")];
    let mut closed = cli_io(
        Failing(io::ErrorKind::BrokenPipe),
        Buffer::default(),
        cwd.path(),
    );
    assert_eq!(run(version(), &mut closed), ExitCode::SUCCESS);
    let mut full = cli_io(
        Failing(io::ErrorKind::StorageFull),
        Buffer::default(),
        cwd.path(),
    );
    assert_eq!(run(version(), &mut full), ExitCode::FAILURE);
}
