//! Helpers shared by the unit tests.

use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};

/// Empty directory below the system temporary directory, removed on drop.
///
/// The path is canonical, so it can be compared with resolved paths.
pub(crate) struct TempDir(PathBuf);

impl TempDir {
    pub fn new() -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let number = NEXT.fetch_add(1, Ordering::Relaxed);
        let name = format!("mdctrl-unit-{}-{number}", std::process::id());
        let path = std::env::temp_dir().join(name);
        fs::create_dir(&path).unwrap();
        Self(path.canonicalize().unwrap())
    }

    pub fn path(&self) -> &Path {
        &self.0
    }

    /// Writes a file and creates its parent directories.
    pub fn write(&self, name: &str, bytes: impl AsRef<[u8]>) -> PathBuf {
        let path = self.0.join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, bytes).unwrap();
        path
    }

    /// Sorted names of the direct children.
    pub fn names(&self) -> Vec<String> {
        let mut names: Vec<_> = fs::read_dir(&self.0)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort();
        names
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

const CHILD_ROOT: &str = "MDCTRL_TEST_ROOT";
const CHILD_ACTION: &str = "MDCTRL_TEST_ACTION";

/// Second process that runs one test of this binary. Killed on drop.
///
/// The test calls [`child_task`] and does nothing in a normal run.
pub(crate) struct TestChild {
    pub process: Child,
    input: ChildStdin,
    output: BufReader<ChildStdout>,
}

impl TestChild {
    pub fn spawn(test: &str, root: &Path, action: &str) -> Self {
        let mut process = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", test, "--nocapture"])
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

    pub fn send(&mut self, line: &str) {
        writeln!(self.input, "{line}").unwrap();
    }

    /// Waits for a line that the process printed after `RESULT `.
    pub fn result(&mut self) -> String {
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

/// Workspace and action that [`TestChild::spawn`] passed to this process.
pub(crate) fn child_task() -> Option<(PathBuf, String)> {
    let root = std::env::var_os(CHILD_ROOT)?;
    Some((PathBuf::from(root), std::env::var(CHILD_ACTION).ok()?))
}
