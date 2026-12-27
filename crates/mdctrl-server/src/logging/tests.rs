//! A-14 without a server: what is written, what is removed, and what happens when nothing can be
//! written.

use std::collections::BTreeMap;
use std::fs;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::channel;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime};

use mdctrl_core::workspace::{LogFormat, LoggingConfig};
use mdctrl_protocol::{DocumentPath, JobId, PrimitiveId, RequestId, SessionId};
use serde_json::Value;

use super::layer::{Fields, Record};
use super::redact::{Cleaner, MAX_TEXT};
use super::writer::Limits;
use super::{Level, Log, LogEnd, LogHandle, LogPlace};
use crate::assembly::Threads;
use crate::dispatch::internal;
use crate::util::testing::TempDir;
use crate::util::{Clock, SystemClock};
use crate::workspace::Anchor;
use crate::workspace::testing::{Access, Fs, HookedFs, RealFs};

const LIMIT: Duration = Duration::from_secs(20);

fn workspace() -> TempDir {
    let directory = TempDir::new();
    fs::create_dir_all(directory.path().join(".mdctrl/logs")).unwrap();
    directory
}

fn config(level: &str, format: LogFormat) -> LoggingConfig {
    LoggingConfig {
        level: level.to_owned(),
        format,
    }
}

fn start(limits: Limits) -> LogHandle {
    Log::default().start_with(Arc::new(SystemClock), limits)
}

fn open(handle: &LogHandle, root: &Path, fs: Arc<dyn Fs>, config: &LoggingConfig) {
    let place = LogPlace {
        anchor: Anchor::without_lock(fs.as_ref(), root).unwrap(),
        fs,
        instance_id: "7-42".to_owned(),
    };
    handle.open(place, config);
}

fn started(root: &Path, limits: Limits, format: LogFormat) -> LogHandle {
    let handle = start(limits);
    open(&handle, root, Arc::new(RealFs), &config("info", format));
    handle
}

fn stop(handle: LogHandle) -> LogEnd {
    handle.stop(Instant::now() + LIMIT)
}

fn read(root: &Path, name: &str) -> String {
    fs::read_to_string(root.join(".mdctrl/logs").join(name)).unwrap()
}

fn json(root: &Path) -> Vec<Value> {
    let text = read(root, "server.jsonl");
    assert!(text.ends_with('\n'));
    let lines = text.lines();
    lines
        .map(|line| serde_json::from_str(line).unwrap())
        .collect()
}

fn names(root: &Path) -> Vec<String> {
    let entries = fs::read_dir(root.join(".mdctrl/logs")).unwrap();
    let mut names: Vec<_> = entries
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .collect();
    names.sort();
    names
}

fn wait_until(is_reached: impl Fn() -> bool) {
    let deadline = Instant::now() + LIMIT;
    while !is_reached() {
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(1));
    }
}

#[test]
fn records_before_the_lock_are_kept_up_to_a_limit() {
    let directory = workspace();
    let handle = start(Limits::default());
    handle.log().debug("not wanted");
    for number in 0..300 {
        handle.log().warn(&format!("early {number}"));
    }
    assert!(names(directory.path()).is_empty());
    let settings = config("info", LogFormat::Json);
    open(&handle, directory.path(), Arc::new(RealFs), &settings);
    handle.log().info("late");
    assert_eq!(stop(handle), LogEnd::Written);

    let lines = json(directory.path());
    let messages: Vec<_> = lines
        .iter()
        .map(|line| line["message"].as_str().unwrap())
        .filter(|message| *message != "logging.dropped")
        .collect();
    let mut expected: Vec<_> = (0..255).map(|number| format!("early {number}")).collect();
    expected.push("late".to_owned());
    assert_eq!(messages, expected);
    let gap = lines
        .iter()
        .find(|line| line["message"] == "logging.dropped");
    assert_eq!(gap.unwrap()["dropped"], 45);
    for line in &lines {
        assert_eq!(line["instance_id"], "7-42");
        assert!(line["timestamp"].as_str().unwrap().ends_with('Z'));
    }
    assert_eq!(lines[0]["level"], "warn");
    assert_eq!(lines[0]["target"], "mdctrl_server::logging::tests");
}

/// The process that does not get the lock writes nothing, not even a file.
#[test]
fn a_log_that_is_never_opened_leaves_nothing() {
    let directory = workspace();
    let handle = start(Limits::default());
    let log = handle.log().clone();
    log.error("refused");
    drop(handle);
    log.error("too late");
    let handle = start(Limits::default());
    handle.log().error("refused");
    assert_eq!(stop(handle), LogEnd::Written);
    assert!(names(directory.path()).is_empty());
}

#[test]
fn a_full_queue_is_mentioned_once() {
    let directory = workspace();
    let (release, gate) = channel::<()>();
    let (gate, is_writing) = (Mutex::new(Some(gate)), Arc::new(AtomicBool::new(false)));
    let writes = Arc::clone(&is_writing);
    let fs = HookedFs::shared(move |access, _| {
        if access == Access::Append
            && let Some(gate) = gate.lock().unwrap().take()
        {
            writes.store(true, Ordering::SeqCst);
            let _ = gate.recv_timeout(LIMIT);
        }
        Ok(())
    });
    let handle = start(Limits {
        queued: 4,
        ..Limits::default()
    });
    open(
        &handle,
        directory.path(),
        fs,
        &config("info", LogFormat::Json),
    );
    handle.log().info("first");
    wait_until(|| is_writing.load(Ordering::SeqCst));
    let began = Instant::now();
    for number in 0..10 {
        handle.log().info(&format!("next {number}"));
    }
    // Nobody waits for the disk.
    assert!(began.elapsed() < Duration::from_secs(5));
    release.send(()).unwrap();
    assert_eq!(stop(handle), LogEnd::Written);
    let lines = json(directory.path());
    let messages: Vec<_> = lines
        .iter()
        .map(|line| line["message"].as_str().unwrap())
        .collect();
    let expected = [
        "first",
        "next 0",
        "next 1",
        "next 2",
        "next 3",
        "logging.dropped",
    ];
    assert_eq!(messages, expected);
    assert_eq!(lines[5]["dropped"], 6);
}

/// Fails every write to the log while the flag is set.
fn full_disk(is_full: &Arc<AtomicBool>) -> Arc<dyn Fs> {
    let is_full = Arc::clone(is_full);
    HookedFs::shared(move |access, _| {
        if access == Access::Append && is_full.load(Ordering::SeqCst) {
            return Err(std::io::ErrorKind::StorageFull.into());
        }
        Ok(())
    })
}

#[test]
fn a_full_disk_is_tried_again() {
    for recovers in [true, false] {
        let directory = workspace();
        let is_full = Arc::new(AtomicBool::new(true));
        let handle = start(Limits {
            retry: Duration::from_millis(50),
            ..Limits::default()
        });
        let settings = config("info", LogFormat::Json);
        open(&handle, directory.path(), full_disk(&is_full), &settings);
        for _ in 0..3 {
            handle.log().info("lost");
        }
        std::thread::sleep(Duration::from_millis(80));
        if !recovers {
            assert_eq!(stop(handle), LogEnd::Failed);
            assert_eq!(read(directory.path(), "server.jsonl"), "");
            continue;
        }
        is_full.store(false, Ordering::SeqCst);
        // Without anything new to write.
        wait_until(|| !read(directory.path(), "server.jsonl").is_empty());
        handle.log().info("back");
        assert_eq!(stop(handle), LogEnd::Written);
        let lines = json(directory.path());
        assert_eq!(lines[0]["message"], "logging.dropped");
        assert_eq!(lines[0]["dropped"], 3);
        assert_eq!(lines.last().unwrap()["message"], "back");
    }
}

#[test]
fn a_missing_directory_is_no_failure() {
    let directory = workspace();
    let logs = directory.path().join(".mdctrl/logs");
    fs::remove_dir(&logs).unwrap();
    let handle = started(directory.path(), Limits::default(), LogFormat::Text);
    handle.log().error("nowhere");
    assert_eq!(stop(handle), LogEnd::Written);
    assert!(!logs.exists());
}

#[test]
fn files_are_rotated_by_size() {
    let directory = workspace();
    let limits = Limits {
        file_bytes: 1000,
        ..Limits::default()
    };
    directory.write(".mdctrl/logs/other.log", "kept");
    let handle = started(directory.path(), limits, LogFormat::Text);
    for number in 0..200 {
        handle.log().info(&format!("number {number:03}"));
    }
    // Larger than a whole file.
    handle.log().info(&"x".repeat(3000));
    assert_eq!(stop(handle), LogEnd::Written);
    let files = [
        "server.log.5",
        "server.log.4",
        "server.log.3",
        "server.log.2",
        "server.log.1",
        "server.log",
    ];
    let mut found: Vec<_> = files.iter().map(ToString::to_string).collect();
    found.push("other.log".to_owned());
    found.sort();
    assert_eq!(names(directory.path()), found);
    let texts = files.map(|name| read(directory.path(), name));
    for text in &texts[..5] {
        assert!(text.len() <= 1000 && text.ends_with('\n'));
    }
    assert_eq!(texts[5].lines().count(), 1);
    // Nothing is missing between the oldest and the newest line that are left.
    let all = texts[..5].concat();
    let numbers: Vec<usize> = all
        .lines()
        .map(|line| {
            let (_, rest) = line.split_once("number ").unwrap();
            rest[..3].parse().unwrap()
        })
        .collect();
    let first = numbers[0];
    assert!(first > 0);
    assert_eq!(numbers, (first..200).collect::<Vec<_>>());
}

#[test]
fn old_files_and_leftovers_are_removed_at_the_start() {
    let directory = workspace();
    let day = Duration::from_secs(24 * 60 * 60);
    let cases = [
        ("server.log", 40, true),
        ("server.log.1", 29, true),
        ("server.log.5", 31, false),
        ("server.jsonl.2", 31, false),
        ("server.log.6", 0, false),
        ("server.log.01", 0, false),
        ("server.txt", 0, false),
        ("server", 40, true),
        ("other.log.1", 40, true),
    ];
    for (name, age, _) in cases {
        let path = directory.write(&format!(".mdctrl/logs/{name}"), "old\n");
        let file = fs::File::options().write(true).open(path).unwrap();
        file.set_modified(SystemTime::now() - day * age).unwrap();
    }
    fs::create_dir(directory.path().join(".mdctrl/logs/server.dir")).unwrap();
    let handle = started(directory.path(), Limits::default(), LogFormat::Text);
    assert_eq!(stop(handle), LogEnd::Written);
    let mut expected: Vec<_> = cases
        .iter()
        .filter(|(_, _, stays)| *stays)
        .map(|(name, _, _)| (*name).to_owned())
        .collect();
    expected.push("server.dir".to_owned());
    expected.sort();
    assert_eq!(names(directory.path()), expected);
}

#[test]
fn settings_change_while_the_server_runs() {
    let directory = workspace();
    let handle = started(directory.path(), Limits::default(), LogFormat::Text);
    let log = handle.log().clone();
    log.debug("hidden");
    log.reload(&config("DEBUG", LogFormat::Text));
    log.debug("shown");
    log.reload(&config("error", LogFormat::Json));
    log.warn("hidden");
    log.error("in json");
    log.reload(&config("loud", LogFormat::Json));
    log.debug("hidden");
    log.info("in json");
    assert_eq!(stop(handle), LogEnd::Written);
    let text = read(directory.path(), "server.log");
    assert_eq!(text.lines().count(), 1);
    assert!(text.contains(" DEBUG mdctrl_server::logging::tests: shown instance_id=7-42\n"));
    let lines = json(directory.path());
    let messages: Vec<_> = lines
        .iter()
        .map(|line| line["message"].as_str().unwrap())
        .collect();
    let unknown = "logging.level has an unknown value, `info` is used";
    assert_eq!(messages, ["in json", unknown, "in json"]);
}

#[test]
fn records_name_what_they_belong_to() {
    let directory = workspace();
    let handle = started(directory.path(), Limits::default(), LogFormat::Json);
    let request = handle.log().for_request(
        &SessionId::new("s-1").unwrap(),
        &RequestId::new("r-1").unwrap(),
        &PrimitiveId::new("document.view").unwrap(),
    );
    let path = DocumentPath::new("docs/中文 a.md").unwrap();
    request
        .for_path(&path)
        .failed("the query", &internal("disk /srv/a is gone"));
    let job = handle.log().for_job(&JobId::new("j-1").unwrap());
    job.info_after("built", Duration::from_millis(12));
    handle.log().info("alone");
    assert_eq!(stop(handle), LogEnd::Written);
    let lines = json(directory.path());
    let fields = |line: &Value| -> BTreeMap<String, Value> {
        let common = ["timestamp", "level", "target", "instance_id"];
        let mut fields: BTreeMap<_, _> = serde_json::from_value(line.clone()).unwrap();
        fields.retain(|name: &String, _| !common.contains(&name.as_str()));
        fields
    };
    let expected = |entries: &[(&str, Value)]| {
        let entries = entries.iter().cloned();
        entries
            .map(|(name, value)| (name.to_owned(), value))
            .collect::<BTreeMap<_, _>>()
    };
    let message = "the query failed: internal: internal error: disk <outside-workspace> is gone";
    assert_eq!(
        fields(&lines[0]),
        expected(&[
            ("message", message.into()),
            ("code", "internal".into()),
            ("session_id", "s-1".into()),
            ("request_id", "r-1".into()),
            ("primitive", "document.view".into()),
            ("path", "docs/中文 a.md".into()),
        ])
    );
    assert_eq!(
        fields(&lines[1]),
        expected(&[
            ("message", "built".into()),
            ("job_id", "j-1".into()),
            ("duration_ms", 12.into()),
        ])
    );
    assert_eq!(fields(&lines[2]), expected(&[("message", "alone".into())]));
}

/// Every text of a record goes through the same rules, whatever put it there.
#[test]
fn every_field_is_cleaned() {
    let secret = format!("ghp_{}", "a1b2c3d4e5f6");
    let text = format!(
        "a\nb /home/user/ws/docs/a.md /srv/private/b {secret} password=hunter2 \
         name@example.org \u{1b}[31m{}",
        "x".repeat(2 * MAX_TEXT)
    );
    let cleaner = Cleaner::new(Path::new("/home/user/ws"));
    for format in [LogFormat::Json, LogFormat::Text] {
        for field in 0..7 {
            let value = |number| (field == number).then(|| text.clone());
            let record = Record {
                at: SystemClock.now(),
                level: Level::Error,
                target: "mdctrl_server".to_owned(),
                message: value(0).unwrap_or_default(),
                fields: Fields {
                    session_id: value(1),
                    request_id: value(2),
                    primitive: value(3),
                    job_id: value(4),
                    code: value(5),
                    path: value(6),
                    duration_ms: None,
                    dropped: None,
                },
            };
            let line = record.into_line(&cleaner, "7-42", format);
            assert!(line.len() < MAX_TEXT + 500, "{format:?} {field}");
            assert_eq!(line.find('\n'), Some(line.len() - 1));
            assert!(!line.contains('\u{1b}'));
            // A document path is no free text. It comes from a type that allows only names inside
            // of the workspace, and hiding a part of it would name another document.
            if field < 6 {
                for hidden in [
                    "/home", "user", "/srv", "private", &secret, "hunter2", "example",
                ] {
                    assert!(!line.contains(hidden), "{format:?} {field} {hidden}");
                }
                assert!(line.contains("docs/a.md"));
            }
        }
    }
}

#[test]
fn an_incomplete_last_line_does_not_damage_the_next_one() {
    let directory = workspace();
    directory.write(".mdctrl/logs/server.log", "whole\nhal");
    let handle = started(directory.path(), Limits::default(), LogFormat::Text);
    handle.log().info("next");
    assert_eq!(stop(handle), LogEnd::Written);
    let text = read(directory.path(), "server.log");
    let lines: Vec<_> = text.lines().collect();
    assert_eq!((lines.len(), &lines[..2]), (3, &["whole", "hal"][..]));
    assert!(lines[2].contains("next"));
}

/// Nothing outside the directory changes, whatever the names inside lead to.
#[cfg(unix)]
#[test]
fn files_of_others_are_not_written() {
    use std::os::unix::fs::symlink;

    for is_hard in [true, false] {
        let (directory, other) = (workspace(), TempDir::new());
        let foreign = other.write("foreign", "text");
        let name = directory.path().join(".mdctrl/logs/server.log");
        if is_hard {
            fs::hard_link(&foreign, &name).unwrap();
        } else {
            symlink(&foreign, &name).unwrap();
        }
        let handle = started(directory.path(), Limits::default(), LogFormat::Text);
        handle.log().info("refused");
        assert_eq!(stop(handle), LogEnd::Failed);
        assert_eq!(fs::read_to_string(&foreign).unwrap(), "text");
    }

    let (directory, other) = (workspace(), TempDir::new());
    let old = other.write("server.log.9", "text");
    let logs = directory.path().join(".mdctrl/logs");
    fs::remove_dir(&logs).unwrap();
    symlink(other.path(), &logs).unwrap();
    let handle = started(directory.path(), Limits::default(), LogFormat::Text);
    handle.log().info("refused");
    assert_eq!(stop(handle), LogEnd::Failed);
    assert!(old.exists());
    assert_eq!(other.names(), ["server.log.9"]);
}

/// Somebody deletes the file while the server runs.
#[cfg(unix)]
#[test]
fn a_deleted_file_is_created_again() {
    let directory = workspace();
    let handle = started(directory.path(), Limits::default(), LogFormat::Text);
    handle.log().info("first");
    let path = directory.path().join(".mdctrl/logs/server.log");
    wait_until(|| fs::read_to_string(&path).is_ok_and(|text| !text.is_empty()));
    fs::remove_file(&path).unwrap();
    handle.log().info("second");
    assert_eq!(stop(handle), LogEnd::Written);
    assert!(read(directory.path(), "server.log").contains("second"));
}

#[test]
fn a_panic_is_noted_without_its_message() {
    let directory = workspace();
    let handle = started(directory.path(), Limits::default(), LogFormat::Json);
    let threads = Threads::new(handle.log().clone());
    threads
        .spawn("test-panic", || panic!("text of a document"))
        .unwrap();
    threads.wait(Instant::now() + LIMIT);
    assert_eq!(stop(handle), LogEnd::Written);
    let lines = json(directory.path());
    let message = lines[0]["message"].as_str().unwrap();
    assert!(message.starts_with("thread test-panic panicked in line "));
    assert_eq!(lines[0]["target"], "mdctrl_server::logging::tests");
    assert!(!read(directory.path(), "server.jsonl").contains("document"));
}

/// Two servers in one process, as in the tests of this crate.
#[test]
fn logs_of_one_process_are_apart() {
    let directories = [workspace(), workspace()];
    let handles = directories
        .each_ref()
        .map(|directory| started(directory.path(), Limits::default(), LogFormat::Text));
    handles[0].log().info("one");
    handles[1].log().info("two");
    for handle in handles {
        assert_eq!(stop(handle), LogEnd::Written);
    }
    let [one, two] = directories
        .each_ref()
        .map(|it| read(it.path(), "server.log"));
    assert!(one.contains("one") && !one.contains("two"));
    assert!(two.contains("two") && !two.contains("one"));
}
