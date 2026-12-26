//! Real subprocess checks for SIGINT and SIGTERM handling.
//!
//! The probe runs in a child test process so installed signal handlers never
//! affect the test harness of the parent process.

#![cfg(unix)]

use std::io::{BufRead, BufReader, Write};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::Ordering;
use std::sync::mpsc::{self, Receiver};
use std::time::{Duration, Instant};

const PROBE_ENV: &str = "MDCTRL_SIGNAL_PROBE";
const READY: &str = "SIGNAL_PROBE_READY";
const FIRST: &str = "SIGNAL_PROBE_FIRST";

#[test]
#[ignore = "spawned by the parent signal tests"]
fn signal_probe_child() {
    let Ok(mode) = std::env::var(PROBE_ENV) else {
        return;
    };
    let flag = mdctrl_cli::install_signals().expect("install signal handlers");
    let mut out = std::io::stdout().lock();
    writeln!(out, "{READY}").expect("write ready marker");
    out.flush().expect("flush ready marker");

    let deadline = Instant::now() + Duration::from_secs(5);
    while !flag.load(Ordering::SeqCst) {
        if Instant::now() >= deadline {
            std::process::exit(91);
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    writeln!(out, "{FIRST}").expect("write first marker");
    out.flush().expect("flush first marker");

    if mode == "second" {
        loop {
            std::thread::sleep(Duration::from_secs(1));
        }
    }
}

fn spawn_probe(mode: &str) -> (Child, Receiver<String>) {
    let executable = std::env::current_exe().expect("current test executable");
    let mut child = Command::new(executable)
        .args(["--exact", "signal_probe_child", "--ignored", "--nocapture"])
        .env(PROBE_ENV, mode)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn signal probe");
    let stdout = child.stdout.take().expect("piped stdout");
    let (sender, receiver) = mpsc::channel();
    std::thread::spawn(move || {
        for line in BufReader::new(stdout).lines().map_while(Result::ok) {
            if sender.send(line).is_err() {
                break;
            }
        }
    });
    (child, receiver)
}

fn expect_line(receiver: &Receiver<String>, marker: &str) {
    loop {
        let line = receiver
            .recv_timeout(Duration::from_secs(5))
            .unwrap_or_else(|_| panic!("timed out waiting for {marker}"));
        if line.contains(marker) {
            return;
        }
    }
}

fn send_signal(child: &Child, signal: &str) {
    let status = Command::new("kill")
        .arg(format!("-{signal}"))
        .arg(child.id().to_string())
        .status()
        .expect("run kill");
    assert!(status.success(), "kill -{signal} failed");
}

fn first_signal_is_graceful(signal: &str) {
    let (mut child, receiver) = spawn_probe("first");
    expect_line(&receiver, READY);
    send_signal(&child, signal);
    expect_line(&receiver, FIRST);
    let status = child.wait().expect("wait for probe");
    assert!(
        status.success(),
        "first {signal} should exit cleanly: {status:?}"
    );
}

fn second_signal_exits_with_130(signal: &str) {
    let (mut child, receiver) = spawn_probe("second");
    expect_line(&receiver, READY);
    send_signal(&child, signal);
    expect_line(&receiver, FIRST);
    send_signal(&child, signal);
    let status = child.wait().expect("wait for probe");
    assert_eq!(status.code(), Some(130), "second {signal} should exit 130");
}

#[test]
fn first_sighup_sets_the_flag_and_exits_cleanly() {
    first_signal_is_graceful("HUP");
}

#[test]
fn second_sighup_exits_immediately_with_130() {
    second_signal_exits_with_130("HUP");
}

#[test]
fn first_sigint_sets_the_flag_and_exits_cleanly() {
    first_signal_is_graceful("INT");
}

#[test]
fn second_sigint_exits_immediately_with_130() {
    second_signal_exits_with_130("INT");
}

#[test]
fn first_sigterm_sets_the_flag_and_exits_cleanly() {
    first_signal_is_graceful("TERM");
}

#[test]
fn second_sigterm_exits_immediately_with_130() {
    second_signal_exits_with_130("TERM");
}
