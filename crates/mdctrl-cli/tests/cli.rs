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
        assert_eq!(code, ExitCode::FAILURE, "{args:?}");
        assert!(stderr.is_empty(), "{args:?}: {stderr:?}");
        assert_eq!(stdout.lines().count(), 1, "{args:?}");
        let envelope: Value = serde_json::from_str(&stdout).unwrap();
        assert_eq!(envelope["schema_version"], 1);
        assert_eq!(envelope["command"], args[0]);
        assert_eq!(envelope["ok"], false);
        assert!(envelope["data"].is_null());
        assert_eq!(envelope["error"]["code"], "internal");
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
        assert_eq!(code, ExitCode::FAILURE, "{args:?}");
        assert!(stdout.is_empty(), "{args:?}");
        assert!(
            stderr.starts_with("error[internal]: "),
            "{args:?}: {stderr:?}"
        );
    }

    let (stdout, stderr, code) = run_entry(&["init", "--workspace", missing], cwd.path());
    assert_eq!(code, ExitCode::from(3));
    assert!(stdout.is_empty());
    assert!(stderr.starts_with("error[workspace.not_found]: "));

    let (stdout, stderr, code) = run_entry(&["search", "q", "--json", "--verbose"], cwd.path());
    assert_eq!(code, ExitCode::FAILURE);
    assert!(stderr.contains("verbose: search query_bytes=1 limit=20"));
    assert!(serde_json::from_str::<Value>(&stdout).is_ok());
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
        &["status", "--json"][..],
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
