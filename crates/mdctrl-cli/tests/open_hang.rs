//! Real pseudo-terminal checks for `mdctrl open` signal handling and hangup.
//!
//! Linux-only FFI to the platform PTY API is kept in this test harness: the
//! boundary is limited to opening/granting a PTY, setting a window size, and
//! raising signals for a child `mdctrl open` process. Production code contains
//! no `unsafe`.

#![cfg(target_os = "linux")]

use std::ffi::{c_char, c_int, c_ulong, c_void};
use std::fs::File;
use std::io;
use std::os::fd::FromRawFd;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStderr, Command, ExitStatus, Stdio};
use std::time::{Duration, Instant};

use mdctrl_server::{ServerOptions, StartupMode, start_embedded};

const O_RDWR: c_int = 0o2;
const O_NOCTTY: c_int = 0o400;
const O_NONBLOCK: c_int = 0o4000;
const F_GETFL: c_int = 3;
const F_SETFL: c_int = 4;
const F_SETFD: c_int = 2;
const FD_CLOEXEC: c_int = 1;
const TIOCSCTTY: c_ulong = 0x540e;
const TIOCSWINSZ: c_ulong = 0x5414;
const ICANON: u32 = 0o2;
const ECHO: u32 = 0o10;
const SIGHUP: c_int = 1;
const SIGINT: c_int = 2;
const SIGTERM: c_int = 15;
const READY_TIMEOUT: Duration = Duration::from_secs(15);
const EXIT_TIMEOUT: Duration = Duration::from_secs(15);

#[repr(C, align(8))]
struct Termios([u8; 256]);

#[repr(C)]
struct WinSize {
    ws_row: u16,
    ws_col: u16,
    ws_xpixel: u16,
    ws_ypixel: u16,
}

unsafe extern "C" {
    fn posix_openpt(flags: c_int) -> c_int;
    fn grantpt(fd: c_int) -> c_int;
    fn unlockpt(fd: c_int) -> c_int;
    fn ptsname_r(fd: c_int, buf: *mut c_char, buflen: usize) -> c_int;
    fn open(pathname: *const c_char, flags: c_int, ...) -> c_int;
    fn close(fd: c_int) -> c_int;
    fn dup(fd: c_int) -> c_int;
    fn dup2(oldfd: c_int, newfd: c_int) -> c_int;
    fn fcntl(fd: c_int, cmd: c_int, ...) -> c_int;
    fn read(fd: c_int, buf: *mut c_void, count: usize) -> isize;
    fn write(fd: c_int, buf: *const c_void, count: usize) -> isize;
    fn setsid() -> c_int;
    fn ioctl(fd: c_int, request: c_ulong, ...) -> c_int;
    fn tcgetattr(fd: c_int, termios_p: *mut Termios) -> c_int;
    fn kill(pid: c_int, sig: c_int) -> c_int;
}

struct Pty {
    master: c_int,
    slave: c_int,
}

impl Pty {
    fn open() -> Self {
        // SAFETY: the FFI calls below only construct a PTY and return owned
        // file descriptors; every returned descriptor is checked before use.
        let master = unsafe { posix_openpt(O_RDWR | O_NOCTTY) };
        assert!(
            master >= 0,
            "posix_openpt failed: {}",
            io::Error::last_os_error()
        );
        // SAFETY: `master` is a fresh owned PTY descriptor.
        assert_eq!(
            unsafe { fcntl(master, F_SETFD, FD_CLOEXEC) },
            0,
            "FD_CLOEXEC failed"
        );
        assert_eq!(unsafe { grantpt(master) }, 0, "grantpt failed");
        assert_eq!(unsafe { unlockpt(master) }, 0, "unlockpt failed");
        let mut name = [0 as c_char; 256];
        let rc = unsafe { ptsname_r(master, name.as_mut_ptr(), name.len()) };
        assert_eq!(rc, 0, "ptsname_r failed");
        let path = unsafe { std::ffi::CStr::from_ptr(name.as_ptr()) };
        let slave = unsafe { open(path.as_ptr(), O_RDWR | O_NOCTTY) };
        assert!(
            slave >= 0,
            "opening PTY slave failed: {}",
            io::Error::last_os_error()
        );
        // SAFETY: `slave` is a fresh owned PTY descriptor.
        assert_eq!(
            unsafe { fcntl(slave, F_SETFD, FD_CLOEXEC) },
            0,
            "FD_CLOEXEC failed"
        );
        let size = WinSize {
            ws_row: 30,
            ws_col: 100,
            ws_xpixel: 0,
            ws_ypixel: 0,
        };
        // SAFETY: `slave` is a valid PTY descriptor and `size` outlives the call.
        let rc = unsafe { ioctl(slave, TIOCSWINSZ, &size) };
        assert_eq!(rc, 0, "setting PTY window size failed");
        // Keep the master non-blocking so the test can drain output while
        // waiting for the child to enter raw mode or exit.
        let flags = unsafe { fcntl(master, F_GETFL) };
        assert!(flags >= 0, "fcntl(F_GETFL) failed");
        assert!(unsafe { fcntl(master, F_SETFL, flags | O_NONBLOCK) } >= 0);
        Self { master, slave }
    }

    fn termios(&self) -> Termios {
        let mut termios = Termios([0; 256]);
        // SAFETY: `termios` is a valid writable buffer large enough for Linux
        // `struct termios`, and `slave` is an open PTY descriptor.
        let rc = unsafe { tcgetattr(self.slave, &mut termios) };
        assert_eq!(rc, 0, "tcgetattr failed: {}", io::Error::last_os_error());
        termios
    }

    fn close_slave(&mut self) {
        if self.slave >= 0 {
            // SAFETY: the descriptor is owned by this `Pty` and closed once.
            unsafe { close(self.slave) };
            self.slave = -1;
        }
    }

    fn close_master(&mut self) {
        if self.master >= 0 {
            // SAFETY: the descriptor is owned by this `Pty` and closed once.
            unsafe { close(self.master) };
            self.master = -1;
        }
    }
}

impl Drop for Pty {
    fn drop(&mut self) {
        self.close_slave();
        self.close_master();
    }
}

struct OpenProcess {
    child: Child,
    stderr: Option<ChildStderr>,
    pty: Pty,
    output: Vec<u8>,
}

impl OpenProcess {
    fn spawn(workspace: &Path) -> Self {
        let pty = Pty::open();
        let stdio = || {
            // SAFETY: `dup` creates a new descriptor owned by the returned
            // `File`; the child receives it through `Stdio`.
            let fd = unsafe { dup(pty.slave) };
            assert!(fd >= 0, "dup PTY slave failed");
            // SAFETY: `fd` is freshly duplicated and has no other owner.
            unsafe { File::from_raw_fd(fd) }
        };
        let stdin = stdio();
        let stdout = stdio();
        let mut command = Command::new(env!("CARGO_BIN_EXE_mdctrl"));
        command
            .args(["open", "docs/alpha.md"])
            .current_dir(workspace)
            .env("TERM", "xterm-256color")
            .env_remove("NO_COLOR")
            .env_remove("COLORTERM")
            .env_remove("COLORFGBG")
            .stdin(Stdio::from(stdin))
            .stdout(Stdio::from(stdout))
            .stderr(Stdio::piped());
        let controlling = pty.slave;
        // SAFETY: the closure runs in the forked child before `exec` and only
        // invokes async-signal-safe libc calls to make the PTY its controlling
        // terminal. `controlling` is the inherited slave descriptor and is
        // closed on exec by its close-on-exec flag. No memory, locks, or Rust
        // allocation is shared with the parent after fork.
        unsafe {
            command.pre_exec(move || {
                if setsid() < 0 {
                    return Err(io::Error::last_os_error());
                }
                if dup2(controlling, 0) < 0 {
                    return Err(io::Error::last_os_error());
                }
                if ioctl(0, TIOCSCTTY, 0) < 0 {
                    return Err(io::Error::last_os_error());
                }
                Ok(())
            });
        }
        let mut child = command.spawn().expect("spawn mdctrl open");
        let stderr = child.stderr.take();
        Self {
            child,
            stderr,
            pty,
            output: Vec::new(),
        }
    }

    fn drain(&mut self) {
        if self.pty.master < 0 {
            return;
        }
        let mut buffer = [0u8; 4096];
        loop {
            // SAFETY: `buffer` is valid for writes and `master` is open.
            let count = unsafe {
                read(
                    self.pty.master,
                    buffer.as_mut_ptr().cast::<c_void>(),
                    buffer.len(),
                )
            };
            if count <= 0 {
                break;
            }
            let count = count as usize;
            if self.output.len() < 64 * 1024 {
                let remaining = (64 * 1024 - self.output.len()).min(count);
                self.output.extend_from_slice(&buffer[..remaining]);
            }
        }
    }

    fn wait_until_raw(&mut self) -> Termios {
        let baseline = self.pty.termios();
        assert!(
            local_flags(&baseline) & (ICANON | ECHO) != 0,
            "PTY must start in canonical echo mode"
        );
        let deadline = Instant::now() + READY_TIMEOUT;
        loop {
            self.drain();
            if let Some(status) = self.child.try_wait().expect("poll open child") {
                panic!(
                    "mdctrl open exited before entering raw mode: {status:?}; output={}",
                    String::from_utf8_lossy(&self.output)
                );
            }
            let current = self.pty.termios();
            if local_flags(&current) & (ICANON | ECHO) == 0 {
                return baseline;
            }
            if Instant::now() >= deadline {
                self.force_kill();
                panic!(
                    "timed out waiting for mdctrl open raw mode; output={}",
                    String::from_utf8_lossy(&self.output)
                );
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    fn send_key(&self, bytes: &[u8]) {
        // SAFETY: `bytes` is valid for reads and `master` is open.
        let written = unsafe {
            write(
                self.pty.master,
                bytes.as_ptr().cast::<c_void>(),
                bytes.len(),
            )
        };
        assert_eq!(
            written,
            isize::try_from(bytes.len()).expect("key length fits isize"),
            "writing a key to the PTY failed: {}",
            io::Error::last_os_error()
        );
    }

    fn send_signal(&self, signal: c_int) {
        let pid = c_int::try_from(self.child.id()).expect("child pid fits c_int");
        // SAFETY: `pid` is the live child process owned by this test.
        let rc = unsafe { kill(pid, signal) };
        assert_eq!(
            rc,
            0,
            "kill({signal}) failed: {}",
            io::Error::last_os_error()
        );
    }

    fn wait_for_exit(&mut self) -> ExitStatus {
        let deadline = Instant::now() + EXIT_TIMEOUT;
        loop {
            self.drain();
            if let Some(status) = self.child.try_wait().expect("poll open child") {
                return status;
            }
            if Instant::now() >= deadline {
                self.force_kill();
                panic!(
                    "timed out waiting for mdctrl open to exit; output={}",
                    String::from_utf8_lossy(&self.output)
                );
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    fn stderr_text(&mut self) -> String {
        let Some(mut stderr) = self.stderr.take() else {
            return String::new();
        };
        let mut text = String::new();
        let _ = std::io::Read::read_to_string(&mut stderr, &mut text);
        text
    }

    fn force_kill(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl Drop for OpenProcess {
    fn drop(&mut self) {
        if self.child.try_wait().ok().flatten().is_none() {
            self.force_kill();
        }
    }
}

fn local_flags(termios: &Termios) -> u32 {
    u32::from_ne_bytes(termios.0[12..16].try_into().expect("c_lflag bytes"))
}

struct TempDir(PathBuf);

impl TempDir {
    fn new(label: &str) -> Self {
        let path =
            std::env::temp_dir().join(format!("mdctrl-open-hang-{label}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&path);
        std::fs::create_dir_all(path.join("docs")).unwrap();
        std::fs::write(
            path.join("docs/alpha.md"),
            "# Alpha\n\nBody text for terminal checks.\n",
        )
        .unwrap();
        let init = Command::new(env!("CARGO_BIN_EXE_mdctrl"))
            .args(["init", "--json"])
            .current_dir(&path)
            .output()
            .expect("run mdctrl init");
        assert!(
            init.status.success(),
            "init failed: {}",
            String::from_utf8_lossy(&init.stderr)
        );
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

fn assert_workspace_unlocked(workspace: &Path) {
    let options = ServerOptions {
        root_hint: Some(workspace.to_path_buf()),
        cwd: workspace.to_path_buf(),
        mode: StartupMode::Full,
    };
    let (handle, client) = start_embedded(options).expect("workspace lock was not released");
    drop(client);
    handle.shutdown().expect("shutdown reopened workspace");
}

fn signal_exits_cleanly(signal: c_int, label: &str) {
    let workspace = TempDir::new(label);
    let mut process = OpenProcess::spawn(workspace.path());
    let baseline = process.wait_until_raw();
    process.send_signal(signal);
    let status = process.wait_for_exit();
    let stderr = process.stderr_text();
    assert_eq!(
        status.code(),
        Some(130),
        "signal {signal} should map to exit 130, got {status:?}; stderr={stderr}; output={}",
        String::from_utf8_lossy(&process.output)
    );
    let restored = process.pty.termios();
    assert_eq!(
        restored.0, baseline.0,
        "terminal attributes were not restored after signal {signal}"
    );
    assert_workspace_unlocked(workspace.path());
}

#[test]
fn open_reads_keyboard_input_and_exits_cleanly() {
    let workspace = TempDir::new("quit-key");
    let mut process = OpenProcess::spawn(workspace.path());
    let baseline = process.wait_until_raw();
    process.send_key(b"q");
    let status = process.wait_for_exit();
    let stderr = process.stderr_text();
    assert_eq!(
        status.code(),
        Some(0),
        "q should exit cleanly, got {status:?}; stderr={stderr}"
    );
    assert_eq!(process.pty.termios().0, baseline.0);
    assert_workspace_unlocked(workspace.path());
}

#[test]
fn open_restores_terminal_and_lock_after_sigint() {
    signal_exits_cleanly(SIGINT, "sigint");
}

#[test]
fn open_restores_terminal_and_lock_after_sigterm() {
    signal_exits_cleanly(SIGTERM, "sigterm");
}

#[test]
fn open_restores_terminal_and_lock_after_sighup() {
    signal_exits_cleanly(SIGHUP, "sighup");
}

#[test]
fn closing_pty_master_exits_open_and_releases_lock() {
    let workspace = TempDir::new("master-close");
    let mut process = OpenProcess::spawn(workspace.path());
    process.wait_until_raw();
    process.pty.close_slave();
    process.pty.close_master();
    let status = process.wait_for_exit();
    let stderr = process.stderr_text();
    assert_eq!(
        status.code(),
        Some(130),
        "PTY hangup should exit through external interrupt cleanup, got {status:?}; stderr={stderr}; output={}",
        String::from_utf8_lossy(&process.output)
    );
    assert_workspace_unlocked(workspace.path());
}
