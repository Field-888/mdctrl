//! Building the index again while it is in use, and the exchange of the files.

use std::io::ErrorKind;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::{Sender, channel};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use mdctrl_core::ErrorReport;
use mdctrl_protocol::domain::document::DocumentViewPrimitive;
use mdctrl_protocol::domain::index::{IndexState, IndexTaskKind, IndexUpdatedEvent, topics};
use mdctrl_protocol::domain::search::{SearchQueryPrimitive, SearchQueryRequest};
use mdctrl_protocol::{PageRequest, codec};
use rusqlite::ffi;

use super::index_tests::{
    DATABASE, Fault, Pause, TEMPORARY, hooked, indexed, query, rows, shown, unfinished, workspace,
};
use super::update_tests::{
    contents, contents_of_new, failure, hint, many, regions, search, stop_at, version, write_all,
};
use super::view_tests::{request, viewport};
use super::watch_tests::hold;
use super::workspace_tests::{Fixture, TestJob, run_until, value, wait_until};
use crate::dispatch::testing::JobCall;
use crate::dispatch::{JobOutcome, ServerError};
use crate::index::{IndexStep, SwitchWaits};
use crate::util::testing::TempDir;
use crate::workspace::Host;
use crate::workspace::testing::{Access, HookedFs};
use crate::workspace::watch_testing::FakeWatcher;

const RECORD: &str = ".mdctrl/cache/index.switch.json";
const TRIGRAM: &str = "[index]\ntokenizer = \"trigram\"\n";

fn tokenizer(fixture: &Fixture) -> String {
    let sql = "SELECT value FROM index_meta WHERE key = 'tokenizer'";
    rows(fixture, sql).unwrap().remove(0)
}

/// Changes the configuration and waits until the services know it.
fn configure(fixture: &mut Fixture, watcher: &FakeWatcher, text: &str) {
    fixture.directory.write("mdctrl.toml", text);
    hint(fixture, watcher, "mdctrl.toml");
    fixture.settle();
    run_until(fixture, "workspace.config_read");
    fixture.advance();
}

/// Nothing is left of the exchange. The server shows the new version a moment earlier.
fn is_clean(root: &Path) -> bool {
    unfinished(root).is_empty() && !root.join(RECORD).exists()
}

/// Versions with their states, as clients hear of them.
fn updates(fixture: &Fixture) -> Vec<(u64, IndexState)> {
    let events = fixture.events.take().into_iter();
    let events = events.filter(|event| event.topic == topics::UPDATED);
    events
        .map(|event| {
            let event: IndexUpdatedEvent = codec::decode_value(&event.payload).unwrap();
            (event.index_version.0, event.state)
        })
        .collect()
}

/// I-06.
#[test]
fn a_rebuild_replaces_the_index_in_use() {
    let pause = Pause::default();
    let mut fixture = pause.indexed(workspace(&[("a.md", "检索 [乙](b.md)"), ("b.md", "# 乙")]));
    let before = contents(&fixture);
    let job = fixture.begin_rebuild();
    pause.wait(&mut fixture);
    let running = shown(&fixture);
    let task = running.task.unwrap();
    assert_eq!(
        (task.kind, &task.job_id),
        (IndexTaskKind::Rebuilding, &job.job_id)
    );
    assert_eq!(task.progress.phase.as_deref(), Some("extracting"));
    assert_eq!((task.progress.done, task.progress.total), (0, Some(2)));
    assert_eq!(
        (running.state, running.index_version.0),
        (IndexState::Ready, 1)
    );
    assert_eq!(search(&mut fixture, "检索"), ["a.md"]);
    for job in [fixture.send_rebuild(), fixture.send_update(None)] {
        let reply = fixture.wait_for(&job.reply);
        let error = reply.error().unwrap();
        assert_eq!(error.code.as_ref(), "index.busy");
        let details = format!("{:?}", error.details);
        assert!(details.contains("rebuilding") && details.contains(task.job_id.as_ref()));
    }
    assert_eq!(updates(&fixture), []);

    pause.release();
    let (outcome, calls) = fixture.finish_job(&job);
    let done = TestJob::result(outcome);
    assert_eq!((done.updated, done.skipped, done.errors), (2, 0, 0));
    assert_eq!((done.state, done.index_version.0), (IndexState::Ready, 2));
    let phases = calls.iter().filter_map(|call| match call {
        JobCall::Progress(progress) => progress.message.clone(),
        _ => None,
    });
    let mut phases: Vec<_> = phases.collect();
    phases.dedup();
    assert_eq!(phases, ["extracting", "verifying", "switching"]);
    fixture.rest();
    assert_eq!(updates(&fixture), [(2, IndexState::Ready)]);
    assert_eq!(contents(&fixture), before);
    wait_until(|| is_clean(fixture.directory.path()));

    // The new one is updated like the one before.
    fixture.directory.write("b.md", "检索");
    fixture.reconcile();
    fixture.rest();
    assert_eq!(search(&mut fixture, "检索"), ["a.md", "b.md"]);
    fixture.stop();
}

/// The same request without an index builds the first one.
#[test]
fn a_rebuild_without_an_index_builds_one() {
    let fault = Fault::at(IndexStep::Create);
    let mut fixture = Fixture::start_indexed(workspace(&[("a.md", "甲")]), fault.host());
    failure(&mut fixture);
    fault.repair();
    let job = fixture.begin_rebuild();
    let done = TestJob::result(fixture.finish_job(&job).0);
    assert_eq!((done.updated, done.index_version.0), (1, 1));
    fixture.rest();
    wait_until(|| is_clean(fixture.directory.path()));
    fixture.stop();
}

/// I-08.
#[test]
fn a_rebuild_can_be_cancelled_until_the_exchange_begins() {
    // Without a step, the models never arrive.
    for step in [
        Some(IndexStep::Write),
        Some(IndexStep::Verify),
        Some(IndexStep::Switch),
        None,
    ] {
        let pause = Pause::at(step.unwrap_or(IndexStep::Write));
        let mut fixture = pause.indexed(workspace(&[("a.md", "甲"), ("b.md", "乙")]));
        let before = contents(&fixture);
        let mut held = Vec::new();
        let job;
        if step.is_some() {
            job = fixture.begin_rebuild();
            pause.wait(&mut fixture);
        } else {
            job = fixture.send_rebuild();
            held = hold(&mut fixture, "workspace.request_model", 2);
        }
        job.cancel.cancel();
        pause.release();
        assert_eq!(fixture.finish_job(&job).0, JobOutcome::Cancelled);
        drop(held);
        fixture.rest();
        assert_eq!(version(&fixture), 1, "{step:?}");
        assert_eq!(shown(&fixture).last_error, None);
        assert_eq!(updates(&fixture), []);
        assert_eq!(contents(&fixture), before);
        wait_until(|| is_clean(fixture.directory.path()));
        fixture.stop();
    }

    // After that, it comes to its end.
    let pause = Pause::at(IndexStep::Install);
    let mut fixture = pause.indexed(workspace(&[("a.md", "甲")]));
    let job = fixture.begin_rebuild();
    pause.wait(&mut fixture);
    job.cancel.cancel();
    pause.release();
    let done = TestJob::result(fixture.finish_job(&job).0);
    assert_eq!(done.index_version.0, 2);
    fixture.stop();
}

/// Makes a change of a file fail, counted from the moment when the exchange begins.
#[derive(Clone, Default)]
struct Broken {
    is_armed: Arc<AtomicBool>,
    /// Number of changes since then.
    changes: Arc<AtomicUsize>,
    failing: Arc<AtomicUsize>,
    /// Everything after it fails as well.
    is_lasting: Arc<AtomicBool>,
}

impl Broken {
    fn host(&self) -> Host {
        let (switch, broken) = (self.clone(), self.clone());
        Host {
            index_hook: Arc::new(move |step| {
                let is_lasting = switch.is_lasting.load(Ordering::SeqCst);
                let is_broken = is_lasting && switch.changes.load(Ordering::SeqCst) > 0;
                // The next build finds the files as broken as they were.
                if step == IndexStep::Switch && !is_broken {
                    switch.changes.store(0, Ordering::SeqCst);
                    switch.is_armed.store(true, Ordering::SeqCst);
                }
                Ok(())
            }),
            fs: HookedFs::shared(move |access, path| {
                let is_index = path.iter().any(|name| name == "cache");
                if access == Access::Change && is_index && broken.is_armed.load(Ordering::SeqCst) {
                    let number = broken.changes.fetch_add(1, Ordering::SeqCst) + 1;
                    let failing = broken.failing.load(Ordering::SeqCst);
                    let is_lasting = broken.is_lasting.load(Ordering::SeqCst);
                    if number == failing || (is_lasting && number > failing) {
                        return Err(ErrorKind::StorageFull.into());
                    }
                }
                Ok(())
            }),
            ..Host::default()
        }
    }
}

/// I-09: whatever goes wrong, the one before stays in use.
#[test]
fn a_rebuild_that_fails_keeps_the_index_in_use() {
    let check = |fixture: &mut Fixture, repair: &dyn Fn(), what: &str| {
        let before = contents(fixture);
        let job = fixture.begin_rebuild();
        let outcome = fixture.finish_job(&job).0;
        assert!(matches!(outcome, JobOutcome::Failed(_)), "{what}");
        assert_eq!(failure(fixture).job_id, Some(job.job_id), "{what}");
        let found = shown(fixture);
        assert_eq!(
            (found.state, found.index_version.0),
            (IndexState::Ready, 1),
            "{what}"
        );
        assert!(found.task.is_none() && found.last_error.is_some());
        assert_eq!(contents(fixture), before, "{what}");
        wait_until(|| is_clean(fixture.directory.path()));
        // Nobody asks for it again on their own.
        fixture.clock.advance(Duration::from_secs(20 * 60));
        fixture.settle();
        fixture.rest();
        assert_eq!(version(fixture), 1, "{what}");
        // It still follows the documents.
        repair();
        fixture.directory.write("b.md", "乙");
        fixture.reconcile();
        fixture.rest();
        assert_eq!(version(fixture), 2, "{what}");
    };
    for step in [
        IndexStep::Create,
        IndexStep::Write,
        IndexStep::Verify,
        IndexStep::Switch,
        IndexStep::Install,
        // Stands for a new database that cannot be opened.
        IndexStep::Installed,
    ] {
        let fault = Fault::default();
        let mut fixture = Fixture::start_indexed(workspace(&[("a.md", "甲")]), fault.host());
        fixture.finish_index();
        fixture.rest();
        fixture.events.take();
        fault.set(step, ffi::SQLITE_FULL);
        check(&mut fixture, &|| fault.repair(), &format!("{step:?}"));
        let job = fixture.begin_rebuild();
        let done = TestJob::result(fixture.finish_job(&job).0);
        assert_eq!(done.index_version.0, 3);
        fixture.stop();
    }
    // The record, both new names, and the end of the record.
    for failing in 1..=4 {
        let broken = Broken::default();
        let directory = indexed(workspace(&[("a.md", "甲")])).stop();
        let mut fixture = Fixture::start_indexed(directory, broken.host());
        fixture.finish_index();
        fixture.rest();
        fixture.events.take();
        broken.failing.store(failing, Ordering::SeqCst);
        let repair = || broken.failing.store(0, Ordering::SeqCst);
        check(&mut fixture, &repair, &format!("change {failing}"));
        fixture.stop();
    }
}

/// When not even the way back works, another index is built, or the next start finds the old one.
#[test]
fn an_exchange_that_cannot_be_undone_loses_nothing() {
    for is_repaired in [true, false] {
        let broken = Broken::default();
        let directory = indexed(workspace(&[("a.md", "甲")])).stop();
        let mut fixture = Fixture::start_indexed(directory, broken.host());
        fixture.finish_index();
        fixture.rest();
        fixture.events.take();
        // The old one has got its other name, and the new one does not get the final one.
        broken.failing.store(3, Ordering::SeqCst);
        broken.is_lasting.store(true, Ordering::SeqCst);
        let job = fixture.begin_rebuild();
        assert!(matches!(fixture.finish_job(&job).0, JobOutcome::Failed(_)));
        // The status tells the end of the next build earlier than the event. Only with the event, the
        // time of the one after it is set.
        assert_ne!(failure(&mut fixture).job_id, Some(job.job_id));
        let found = shown(&fixture);
        assert_eq!((found.state, found.task), (IndexState::Error, None));
        assert_eq!(rows(&fixture, "SELECT 1").unwrap_err(), "index.unavailable");
        if is_repaired {
            broken.is_lasting.store(false, Ordering::SeqCst);
            broken.failing.store(0, Ordering::SeqCst);
            fixture.clock.advance(Duration::from_secs(60));
            fixture.advance();
        } else {
            fixture = Fixture::start_indexed(fixture.stop(), Host::default());
            assert_eq!(version(&fixture), 1);
        }
        fixture.rest();
        assert_eq!(version(&fixture), if is_repaired { 2 } else { 1 });
        assert_eq!(rows(&fixture, "SELECT body FROM fts").unwrap(), ["甲"]);
        wait_until(|| is_clean(fixture.directory.path()));
        fixture.stop();
    }
}

/// What cannot be removed at the end is removed later, and the new one counts.
#[test]
fn files_that_stay_after_an_exchange_do_no_harm() {
    for failing in [5, 6] {
        let broken = Broken::default();
        let directory = indexed(workspace(&[("a.md", "甲")])).stop();
        let mut fixture = Fixture::start_indexed(directory, broken.host());
        fixture.rest();
        broken.failing.store(failing, Ordering::SeqCst);
        let job = fixture.begin_rebuild();
        let done = TestJob::result(fixture.finish_job(&job).0);
        assert_eq!(done.index_version.0, 2);
        fixture.rest();
        assert!(!is_clean(fixture.directory.path()), "{failing}");
        let mut fixture = Fixture::start_indexed(fixture.stop(), Host::default());
        assert_eq!(version(&fixture), 2);
        assert!(is_clean(fixture.directory.path()));
        fixture.rest();
        assert_eq!(version(&fixture), 2);
        fixture.stop();
    }
}

/// The record can say that it is done although writing it has failed.
#[test]
fn an_exchange_that_is_recorded_counts() {
    let directory = indexed(workspace(&[("a.md", "甲")])).stop();
    let host = Host {
        fs: HookedFs::shared(|access, path| {
            if access == Access::Change && path.ends_with("index.switch.json") && path.exists() {
                let text = std::fs::read_to_string(path)?;
                if text.contains("prepared") {
                    std::fs::write(path, text.replace("prepared", "completed"))?;
                    return Err(ErrorKind::Other.into());
                }
            }
            Ok(())
        }),
        ..Host::default()
    };
    let mut fixture = Fixture::start_indexed(directory, host);
    fixture.rest();
    let job = fixture.begin_rebuild();
    let done = TestJob::result(fixture.finish_job(&job).0);
    assert_eq!((done.index_version.0, version(&fixture)), (2, 2));
    wait_until(|| is_clean(fixture.directory.path()));
    fixture.stop();
}

fn copy_cache(from: &Path, to: &Path) {
    let cache = Path::new(".mdctrl/cache");
    std::fs::create_dir_all(to.join(cache).join("tmp")).unwrap();
    for part in [cache.to_path_buf(), cache.join("tmp")] {
        for entry in std::fs::read_dir(from.join(&part)).unwrap() {
            let entry = entry.unwrap();
            if entry.file_type().unwrap().is_file() {
                std::fs::copy(entry.path(), to.join(&part).join(entry.file_name())).unwrap();
            }
        }
    }
}

/// I-10: the files as they are before and after every change that an exchange makes. Each of them
/// is what a process that ends there leaves behind.
#[test]
fn an_exchange_can_be_interrupted_everywhere() {
    for has_index in [true, false] {
        let directory = workspace(&[("a.md", "甲 [乙](b.md)"), ("b.md", "乙")]);
        let directory = if has_index {
            indexed(directory).stop()
        } else {
            directory
        };
        let root = directory.path().to_path_buf();
        let copies: Arc<Mutex<Vec<TempDir>>> = Arc::default();
        let is_armed = Arc::new(AtomicBool::new(false));
        let keep = {
            let (copies, is_armed) = (Arc::clone(&copies), Arc::clone(&is_armed));
            move || {
                if is_armed.load(Ordering::SeqCst) {
                    let copy = workspace(&[("a.md", "甲 [乙](b.md)"), ("b.md", "乙")]);
                    copy_cache(&root, copy.path());
                    copies.lock().unwrap().push(copy);
                }
            }
        };
        let (on_change, on_step, armed) = (keep.clone(), keep.clone(), Arc::clone(&is_armed));
        let host = Host {
            index_hook: Arc::new(move |step| {
                if step == IndexStep::Switch {
                    armed.store(true, Ordering::SeqCst);
                }
                // While the new one is open, its log belongs to it.
                on_step();
                Ok(())
            }),
            fs: HookedFs::shared(move |access, path| {
                if access == Access::Change && path.iter().any(|name| name == "cache") {
                    on_change();
                }
                Ok(())
            }),
            ..Host::default()
        };
        let mut fixture = Fixture::start_indexed(directory, host);
        fixture.rest();
        if has_index {
            let job = fixture.begin_rebuild();
            TestJob::result(fixture.finish_job(&job).0);
        }
        // The job ends before the files of the old one are removed.
        wait_until(|| is_clean(fixture.directory.path()));
        keep();
        is_armed.store(false, Ordering::SeqCst);
        let expected = contents(&fixture);
        let last = version(&fixture);
        fixture.stop();

        let copies = std::mem::take(&mut *copies.lock().unwrap());
        assert!(copies.len() > 8, "{}", copies.len());
        let mut versions = Vec::new();
        let count = copies.len();
        for copy in copies {
            // An inspection sees the same one.
            let seen = Fixture::start(copy);
            let inspected = {
                let mut seen = seen;
                let status = super::index_tests::status(&mut seen);
                (status.index_version.0, seen.stop())
            };
            let mut fixture = Fixture::start_indexed(inspected.1, Host::default());
            let found = version(&fixture);
            assert_eq!(found, inspected.0);
            versions.push(found);
            assert!(is_clean(fixture.directory.path()));
            fixture.rest();
            // A complete one is used as it is.
            assert_eq!(version(&fixture), found.max(1));
            assert_eq!(contents(&fixture), expected);
            fixture.stop();
        }
        // The old one counts until the new one does.
        assert!(versions.is_sorted(), "{versions:?}");
        assert_eq!((versions[0], versions[count - 1]), (last - 1, last));
    }
}

/// The rows of the table that need files which nobody else leaves behind.
#[test]
fn a_damaged_record_leads_to_an_index_that_can_be_read() {
    let build = || indexed(workspace(&[("a.md", "甲")])).stop();
    let backup = |number: u64| format!("{TEMPORARY}/index-backup-{number}.db");
    let start = |directory: TempDir, expected: u64| {
        let mut fixture = Fixture::start_indexed(directory, Host::default());
        assert_eq!(version(&fixture), expected);
        fixture.rest();
        assert_eq!(rows(&fixture, "SELECT body FROM fts").unwrap(), ["甲"]);
        wait_until(|| is_clean(fixture.directory.path()));
        fixture.stop();
    };
    // The index is fine.
    let directory = build();
    directory.write(RECORD, "{");
    directory.write(&backup(1), "damaged");
    start(directory, 1);
    // Only a backup is, and not the newest.
    let directory = build();
    let database = directory.path().join(DATABASE);
    std::fs::copy(&database, directory.path().join(backup(3))).unwrap();
    std::fs::write(&database, "damaged").unwrap();
    directory.write(&backup(12), "damaged");
    directory.write(RECORD, "{}");
    start(directory, 1);
    // None is.
    let directory = build();
    std::fs::write(directory.path().join(DATABASE), "damaged").unwrap();
    directory.write(&backup(3), "damaged");
    directory.write(RECORD, "");
    start(directory, 0);
    // A record that names a file of the user.
    let directory = build();
    let note = directory.write("note.txt", "note");
    let record = r#"{"phase": "prepared", "active_version": 1, "candidate": "../../note.txt",
        "candidate_version": 2, "backup": "../../note.txt",
        "updated_at": "2026-12-20T08:00:00.000Z"}"#;
    directory.write(RECORD, record);
    let fixture = Fixture::start_indexed(directory, Host::default());
    assert_eq!(version(&fixture), 1);
    let _directory = fixture.stop();
    assert_eq!(std::fs::read_to_string(note).unwrap(), "note");
}

/// I-11.
#[test]
fn weights_of_a_running_rebuild_apply_at_once_and_stay() {
    for step in [None, Some(IndexStep::Install)] {
        let watcher = FakeWatcher::default();
        let (pause, fault) = (Pause::default(), Fault::default());
        let (failing, pausing) = (fault.host().index_hook, pause.host().index_hook);
        pause.release();
        let host = hooked(move |step| failing(step).and_then(|()| pausing(step)));
        let directory = workspace(&[("a.md", "甲"), ("b.md", "乙")]);
        let mut fixture = Fixture::start_followed(directory, host, watcher.host());
        fixture.finish_index();
        fixture.rest();
        fixture.events.take();
        pause.hold();
        let job = fixture.begin_rebuild();
        pause.wait(&mut fixture);
        if let Some(step) = step {
            fault.set(step, ffi::SQLITE_FULL);
        }
        configure(&mut fixture, &watcher, "[index.weights]\ntitle = 0.5\n");
        pause.release();
        let (outcome, _) = fixture.finish_job(&job);
        let expected = if step.is_none() {
            assert_eq!(TestJob::result(outcome).index_version.0, 3);
            3
        } else {
            assert!(matches!(outcome, JobOutcome::Failed(_)));
            2
        };
        fixture.rest();
        assert_eq!(version(&fixture), expected);
        let versions: Vec<_> = updates(&fixture).into_iter().map(|found| found.0).collect();
        assert!(versions.contains(&2), "{versions:?}");
        assert_eq!(versions.last(), Some(&expected));
        let index = fixture.index.clone().unwrap();
        let title = index.read(&query(&fixture), |snapshot| Ok(snapshot.weights.title));
        assert_eq!(title.unwrap(), 0.5);
        drop(index);
        fixture.stop();
    }
}

fn impatient(host: Host, readers: u64, pause: u64) -> Host {
    Host {
        index_waits: SwitchWaits {
            readers: Duration::from_millis(readers),
            pause: Duration::from_millis(pause),
        },
        ..host
    }
}

/// Query that ends when this is dropped.
struct Reading {
    release: Option<Sender<()>>,
    thread: Option<JoinHandle<u64>>,
    version: u64,
}

impl Reading {
    fn start(fixture: &Fixture) -> Self {
        let (index, context) = (fixture.index.clone().unwrap(), query(fixture));
        let (release, gate) = channel::<()>();
        let (started, has_started) = channel();
        let thread = std::thread::spawn(move || {
            let read = index.read(&context, |snapshot| {
                started.send(()).unwrap();
                let _ = gate.recv_timeout(Duration::from_secs(20));
                let sql = "SELECT value FROM index_meta WHERE key = 'index_version'";
                let version = snapshot
                    .transaction
                    .query_row(sql, [], |row| row.get::<_, String>(0));
                Ok(version.unwrap().parse().unwrap())
            });
            read.unwrap()
        });
        has_started.recv().unwrap();
        Self {
            release: Some(release),
            thread: Some(thread),
            version: version(fixture),
        }
    }
}

impl Drop for Reading {
    fn drop(&mut self) {
        self.release = None;
        // It keeps what it has begun with.
        assert_eq!(self.thread.take().unwrap().join().unwrap(), self.version);
    }
}

/// I-13: the connections that nobody uses are never in the way, as every other test shows.
#[test]
fn a_long_query_delays_the_exchange() {
    let pause = Pause::at(IndexStep::Switch);
    let host = impatient(pause.host(), 20, 40);
    pause.release();
    let mut fixture = Fixture::start_indexed(workspace(&[("a.md", "甲")]), host);
    fixture.finish_index();
    fixture.rest();
    fixture.events.take();
    pause.count(IndexStep::Switch);

    let reading = Reading::start(&fixture);
    let job = fixture.begin_rebuild();
    let attempts = AtomicUsize::new(0);
    fixture.rest_until(|_| {
        attempts.fetch_add(pause.count(IndexStep::Switch), Ordering::SeqCst);
        attempts.load(Ordering::SeqCst) == 2
    });
    // Everybody else can read between the attempts.
    assert_eq!(rows(&fixture, "SELECT path FROM fts").unwrap(), ["a.md"]);
    drop(reading);
    let done = TestJob::result(fixture.finish_job(&job).0);
    assert_eq!(done.index_version.0, 2);
    fixture.finish_index();
    fixture.rest();
    fixture.events.take();

    let reading = Reading::start(&fixture);
    pause.count(IndexStep::Switch);
    let job = fixture.begin_rebuild();
    assert!(matches!(fixture.finish_job(&job).0, JobOutcome::Failed(_)));
    assert_eq!(pause.count(IndexStep::Switch), 3);
    assert_eq!(failure(&mut fixture).job_id, Some(job.job_id));
    assert_eq!(rows(&fixture, "SELECT path FROM fts").unwrap(), ["a.md"]);
    drop(reading);
    fixture.rest();
    assert_eq!(version(&fixture), 2);
    wait_until(|| is_clean(fixture.directory.path()));

    // The pause ends for somebody who does not want it any more.
    let reading = Reading::start(&fixture);
    let job = fixture.begin_rebuild();
    fixture.rest_until(|_| pause.count(IndexStep::Switch) > 0);
    job.cancel.cancel();
    assert_eq!(fixture.finish_job(&job).0, JobOutcome::Cancelled);
    drop(reading);
    fixture.stop();
}

/// V-12.
#[test]
fn a_document_can_be_read_while_queries_wait() {
    let pause = Pause::at(IndexStep::Install);
    let mut fixture = pause.indexed(workspace(&[("a.md", "甲")]));
    let job = fixture.begin_rebuild();
    pause.wait(&mut fixture);
    let started = Instant::now();
    let reply = fixture.ask::<DocumentViewPrimitive>(request("a.md", viewport(0, 5, 80)));
    assert!(reply.is_ok(), "{:?}", reply.error());
    assert!(started.elapsed() < Duration::from_secs(2));
    // A query that needs the index is not refused.
    let waiting = fixture.send::<SearchQueryPrimitive>(
        SearchQueryRequest {
            query: "甲".to_owned(),
            path: None,
            page: PageRequest {
                offset: 0,
                limit: 10,
            },
        },
        Duration::from_secs(30),
    );
    std::thread::sleep(Duration::from_millis(50));
    assert!(waiting.take().is_empty());
    pause.release();
    let found = value::<SearchQueryPrimitive>(&fixture.wait_for(&waiting));
    assert_eq!((found.hits.len(), found.index_version.0), (1, 2));
    TestJob::result(fixture.finish_job(&job).0);
    fixture.stop();
}

/// I-16 for the tokenizer, and the start with another one.
#[test]
fn another_tokenizer_leads_to_a_rebuild() {
    let watcher = FakeWatcher::default();
    let fault = Fault::default();
    let directory = workspace(&[("a.md", "中文检索 [乙](b.md)"), ("b.md", "乙")]);
    let mut fixture = Fixture::start_followed(directory, fault.host(), watcher.host());
    fixture.finish_index();
    fixture.rest();
    fixture.events.take();
    fault.set(IndexStep::Verify, ffi::SQLITE_FULL);
    configure(&mut fixture, &watcher, TRIGRAM);
    // The old one stays in use, and the server tries again after a pause.
    failure(&mut fixture);
    let found = shown(&fixture);
    assert_eq!(
        (found.state, found.index_version.0, &found.task),
        (IndexState::Stale, 1, &None)
    );
    assert_eq!(search(&mut fixture, "检索"), ["a.md"]);
    // Changes are followed meanwhile, but that is not enough.
    fixture.directory.write("b.md", "检索");
    fixture.reconcile();
    fixture.rest_until(|fixture| version(fixture) == 2 && shown(fixture).task.is_none());
    assert_eq!(shown(&fixture).state, IndexState::Stale);
    fault.repair();
    fixture.clock.advance(Duration::from_secs(60));
    fixture.advance();
    fixture.rest();
    assert_eq!(
        (version(&fixture), tokenizer(&fixture).as_str()),
        (3, "trigram")
    );
    assert_eq!(search(&mut fixture, "文检索"), ["a.md"]);
    assert_eq!(contents(&fixture), contents_of_new(&fixture));

    let directory = fixture.stop();
    directory.write("mdctrl.toml", "");
    let pause = Pause::default();
    let mut fixture = Fixture::start_indexed(directory, pause.host());
    assert_eq!(shown(&fixture).state, IndexState::Stale);
    assert_eq!(search(&mut fixture, "文检索"), ["a.md"]);
    pause.wait(&mut fixture);
    let task = shown(&fixture).task.unwrap();
    assert_eq!(task.kind, IndexTaskKind::Rebuilding);
    pause.release();
    fixture.rest();
    assert_eq!(
        (version(&fixture), tokenizer(&fixture).as_str()),
        (4, "simple 0")
    );
    assert_eq!(search(&mut fixture, "检索"), ["a.md", "b.md"]);
    fixture.stop();
}

/// The rebuild of the server waits for the task of a client.
#[test]
fn a_tokenizer_that_changes_during_a_job_is_not_forgotten() {
    let watcher = FakeWatcher::default();
    let pause = Pause::at(IndexStep::Commit);
    let host = pause.host();
    pause.release();
    let directory = workspace(&[("a.md", "甲")]);
    let mut fixture = Fixture::start_followed(directory, host, watcher.host());
    fixture.rest();
    pause.hold();
    fixture.directory.write("a.md", "中文检索");
    fixture.reconcile();
    pause.wait(&mut fixture);
    configure(&mut fixture, &watcher, TRIGRAM);
    pause.release();
    fixture.rest();
    assert_eq!(tokenizer(&fixture), "trigram");
    assert_eq!(search(&mut fixture, "文检索"), ["a.md"]);
    // It has changed back before the rebuild begins.
    pause.hold();
    fixture.directory.write("a.md", "别的内容");
    fixture.reconcile();
    pause.wait(&mut fixture);
    for config in ["", TRIGRAM] {
        configure(&mut fixture, &watcher, config);
    }
    pause.count(IndexStep::Create);
    pause.release();
    fixture.rest();
    assert_eq!(pause.count(IndexStep::Create), 0);
    assert_eq!(tokenizer(&fixture), "trigram");
    fixture.stop();
}

/// I-27.
#[test]
fn a_rebuild_starts_again_for_another_tokenizer() {
    for is_back in [false, true] {
        let watcher = FakeWatcher::default();
        let pause = Pause::default();
        let host = pause.host();
        pause.release();
        let directory = workspace(&[("a.md", "中文检索 [图](p.png) [旧](q.png)"), ("b.md", "乙")]);
        directory.write("q.png", "q");
        let mut fixture = Fixture::start_followed(directory, host, watcher.host());
        fixture.finish_index();
        fixture.rest();
        fixture.events.take();
        pause.count(IndexStep::Create);
        pause.hold();
        let job = fixture.begin_rebuild();
        pause.wait(&mut fixture);
        let configs: &[&str] = if is_back { &[TRIGRAM, ""] } else { &[TRIGRAM] };
        for config in configs {
            configure(&mut fixture, &watcher, config);
        }
        fixture.directory.write("p.png", "p");
        std::fs::remove_file(fixture.path("q.png")).unwrap();
        for name in ["p.png", "q.png"] {
            hint(&mut fixture, &watcher, name);
        }
        fixture.settle();
        assert_eq!(shown(&fixture).task.unwrap().job_id, job.job_id);
        pause.release();
        let done = TestJob::result(fixture.finish_job(&job).0);
        assert_eq!((done.updated, done.index_version.0), (2, 2));
        let expected = if is_back { 1 } else { 2 };
        assert_eq!(pause.count(IndexStep::Create), expected);
        fixture.rest();
        let expected = if is_back { "simple 0" } else { "trigram" };
        assert_eq!(tokenizer(&fixture), expected);
        let links = "SELECT raw_target, kind FROM links ORDER BY seq";
        assert_eq!(
            rows(&fixture, links).unwrap(),
            ["p.png Resource", "q.png Unresolved"]
        );
        assert_eq!(contents(&fixture), contents_of_new(&fixture));
        wait_until(|| is_clean(fixture.directory.path()));
        fixture.stop();
    }
}

/// I-18.
#[test]
fn a_shutdown_ends_a_rebuild_at_a_safe_point() {
    for step in [IndexStep::Write, IndexStep::Verify, IndexStep::Switch] {
        let pause = Pause::at(step);
        let directory = workspace(&[]);
        write_all(&directory, &many(40, "检索"));
        let mut fixture = pause.indexed(directory);
        let before = contents(&fixture);
        let job = fixture.begin_rebuild();
        pause.wait(&mut fixture);
        let directory = stop_at(&pause, fixture);
        assert_eq!(
            job.calls.take().pop(),
            Some(JobCall::Finish(JobOutcome::Cancelled))
        );
        wait_until(|| is_clean(directory.path()));
        let mut fixture = Fixture::start_indexed(directory, Host::default());
        assert_eq!(version(&fixture), 1);
        assert_eq!(contents(&fixture), before);
        fixture.rest();
        assert_eq!(version(&fixture), 1);
        fixture.stop();
    }
}

/// Workspace in which one directory can be locked.
fn lockable(name: &'static str, host: Host) -> (Host, Arc<AtomicBool>) {
    let is_locked = Arc::new(AtomicBool::new(false));
    let shared = Arc::clone(&is_locked);
    let host = Host {
        fs: HookedFs::shared(move |_, path| {
            let is_inside = path.iter().any(|found| found == name);
            if is_inside && shared.load(Ordering::SeqCst) {
                return Err(ErrorKind::PermissionDenied.into());
            }
            Ok(())
        }),
        ..host
    };
    (host, is_locked)
}

/// I-19, also with another tokenizer, which cuts the old texts into words again.
#[cfg(unix)]
#[test]
fn a_rebuild_keeps_what_cannot_be_read_now() {
    use std::fs::Permissions;
    use std::os::unix::fs::PermissionsExt;

    for config in ["", TRIGRAM] {
        let directory = workspace(&[
            ("a.md", "# 甲\n\n正文"),
            (
                "private/b.md",
                "# 乙\n\n中文检索 [甲](../a.md#甲) [图](../p.png)",
            ),
            ("private/c.md", "中文检索 [乙](b.md#乙)"),
            ("private-old/d.md", "中文检索"),
        ]);
        directory.write("p.png", "p");
        let directory = indexed(directory).stop();
        directory.write("mdctrl.toml", config);
        let private = directory.path().join("private");
        std::fs::set_permissions(&private, Permissions::from_mode(0o000)).unwrap();
        let mut fixture = Fixture::start_indexed(directory, Host::default());
        fixture.rest();
        let old = |fixture: &Fixture| {
            let found = contents(fixture).into_iter();
            let found = found.filter(|row| row.contains("private/"));
            found.collect::<Vec<_>>()
        };
        let before = (old(&fixture), regions(&fixture));
        assert!(before.1.contains(&"private PermissionDenied".to_owned()));
        let known = version(&fixture);
        let job = fixture.begin_rebuild();
        let done = TestJob::result(fixture.finish_job(&job).0);
        assert_eq!((done.updated, done.errors), (2, 2));
        fixture.rest();
        assert_eq!(version(&fixture), known + 1);
        assert_eq!((old(&fixture), regions(&fixture)), before);
        assert_eq!(
            search(&mut fixture, "中文检索"),
            ["private-old/d.md", "private/b.md", "private/c.md"]
        );
        let stale = "SELECT path, stale FROM documents ORDER BY path";
        assert_eq!(
            rows(&fixture, stale).unwrap(),
            [
                "a.md 0",
                "private-old/d.md 0",
                "private/b.md 1",
                "private/c.md 1"
            ]
        );
        let backlinks = "SELECT d.path, l.target_path, l.kind, l.anchor_ok
                         FROM links AS l JOIN documents AS d ON d.doc_id = l.src_doc_id
                         WHERE l.kind = 'Document' ORDER BY 1";
        assert_eq!(
            rows(&fixture, backlinks).unwrap(),
            [
                "private/b.md a.md Document 1",
                "private/c.md private/b.md Document 1"
            ]
        );
        assert!(!shown(&fixture).coverage.complete);
        std::fs::set_permissions(&private, Permissions::from_mode(0o700)).unwrap();
        fixture.reconcile();
        fixture.rest();
        assert_eq!(regions(&fixture), [""; 0]);
        assert_eq!(contents(&fixture), contents_of_new(&fixture));
        fixture.stop();
    }
}

/// I-23.
#[test]
fn changes_during_a_rebuild_are_not_lost() {
    for step in [
        IndexStep::Write,
        IndexStep::Verify,
        IndexStep::Install,
        IndexStep::Installed,
    ] {
        for is_failing in [false, true] {
            let watcher = FakeWatcher::default();
            let (pause, fault) = (Pause::at(step), Fault::default());
            let (failing, pausing) = (fault.host().index_hook, pause.host().index_hook);
            pause.release();
            let host = hooked(move |step| pausing(step).and_then(|()| failing(step)));
            let directory = workspace(&[
                ("back.md", "原来"),
                ("change.md", "旧 [删](delete.md)"),
                ("delete.md", "删除"),
                ("other.md", "[加](add.md) [改](change.md) [图](p.png)"),
            ]);
            let mut fixture = Fixture::start_followed(directory, host, watcher.host());
            fixture.finish_index();
            fixture.rest();
            fixture.events.take();
            pause.hold();
            let job = fixture.begin_rebuild();
            pause.wait(&mut fixture);
            fixture.directory.write("change.md", "新 [加](add.md)");
            // Nobody but the list tells about this one.
            fixture.directory.write("p.png", "p");
            fixture.directory.write("back.md", "别的");
            fixture.reconcile();
            fixture.directory.write("add.md", "增加");
            std::fs::remove_file(fixture.path("delete.md")).unwrap();
            fixture.directory.write("back.md", "原来");
            fixture.clock.advance(Duration::from_secs(10));
            for name in ["add.md", "delete.md", "back.md"] {
                hint(&mut fixture, &watcher, name);
            }
            fixture.settle();
            if is_failing {
                fault.set(IndexStep::Installed, ffi::SQLITE_FULL);
            }
            pause.release();
            let outcome = fixture.finish_job(&job).0;
            assert_eq!(matches!(outcome, JobOutcome::Failed(_)), is_failing);
            fault.repair();
            if !is_failing {
                // Nobody takes the new one for up to date before it is.
                assert_eq!(updates(&fixture).first(), Some(&(2, IndexState::Stale)));
            }
            fixture.rest();
            let what = format!("{step:?} {is_failing}");
            assert_eq!(contents(&fixture), contents_of_new(&fixture), "{what}");
            assert_eq!(search(&mut fixture, "增加"), ["add.md"], "{what}");
            wait_until(|| is_clean(fixture.directory.path()));
            assert_eq!(updates(&fixture).last().unwrap().1, IndexState::Ready);
            fixture.stop();
        }
    }
}

/// The list that arrives after the request says that a document is there again. The index in use has
/// it anyway, but the next one must have it as well.
#[test]
fn a_list_that_arrives_before_the_rebuild_begins_counts_for_it() {
    let pause = Pause::at(IndexStep::Follow);
    let mut fixture = pause.indexed(workspace(&[("a.md", "甲"), ("b.md", "乙")]));
    std::fs::remove_file(fixture.path("b.md")).unwrap();
    fixture.reconcile();
    pause.wait(&mut fixture);
    let job = fixture.begin_rebuild();
    fixture.directory.write("b.md", "乙");
    fixture.reconcile();
    pause.release();
    TestJob::result(fixture.finish_job(&job).0);
    fixture.rest();
    assert_eq!(search(&mut fixture, "乙"), ["b.md"]);
    assert_eq!(contents(&fixture), contents_of_new(&fixture));
    fixture.stop();
}

/// I-26 and I-30 in the order in which the workspace reports them. Marks need no model.
#[test]
fn documents_that_come_and_go_during_a_rebuild_get_their_marks() {
    #[derive(Clone, Copy, Debug, PartialEq)]
    enum End {
        Success,
        Failure,
        Cancel,
    }
    for end in [End::Success, End::Failure, End::Cancel] {
        let (pause, fault) = (Pause::default(), Fault::default());
        let (failing, pausing) = (fault.host().index_hook, pause.host().index_hook);
        pause.release();
        let host = hooked(move |step| failing(step).and_then(|()| pausing(step)));
        let (host, is_locked) = lockable("locked", host);
        let is_other_locked = Arc::new(AtomicBool::new(true));
        let shared = Arc::clone(&is_other_locked);
        let fs = Arc::clone(&host.fs);
        let host = Host {
            fs: HookedFs::shared(move |access, path| {
                if access == Access::Open
                    && path.ends_with("opened.md")
                    && shared.load(Ordering::SeqCst)
                {
                    return Err(ErrorKind::PermissionDenied.into());
                }
                // Asks the other hook.
                fs.metadata(path, false).map(drop).or_else(|error| {
                    if error.kind() == ErrorKind::PermissionDenied {
                        Err(error)
                    } else {
                        Ok(())
                    }
                })
            }),
            ..host
        };
        let directory = workspace(&[
            ("again.md", "重来"),
            ("excluded/e.md", "排除"),
            ("keep.md", "[甲](locked/a.md) [排](excluded/e.md)"),
            ("locked/a.md", "甲"),
            ("opened.md", "打开"),
        ]);
        let mut fixture = Fixture::start_indexed(directory, host);
        fixture.rest();
        assert_eq!(regions(&fixture), ["opened.md PermissionDenied"]);
        pause.hold();
        let job = fixture.begin_rebuild();
        pause.wait(&mut fixture);
        // Each of them reaches the thread as a list or a change of its own.
        std::fs::remove_file(fixture.path("again.md")).unwrap();
        is_locked.store(true, Ordering::SeqCst);
        fixture.reconcile();
        fixture.directory.write("again.md", "重来");
        is_locked.store(false, Ordering::SeqCst);
        is_other_locked.store(false, Ordering::SeqCst);
        fixture.reconcile();
        fixture
            .directory
            .write("mdctrl.toml", "[workspace]\nexclude = [\"excluded/**\"]\n");
        fixture.reconcile();
        match end {
            End::Success => {}
            End::Failure => fault.set(IndexStep::Install, ffi::SQLITE_FULL),
            End::Cancel => job.cancel.cancel(),
        }
        pause.count(IndexStep::Extract);
        pause.release();
        let outcome = fixture.finish_job(&job).0;
        assert_eq!(
            matches!(outcome, JobOutcome::Succeeded(_)),
            end == End::Success
        );
        fixture.rest();
        fault.repair();
        // Only the text of the one that could never be read was missing.
        assert_eq!(pause.count(IndexStep::Extract), 1, "{end:?}");
        assert_eq!(regions(&fixture), [""; 0]);
        let stale = "SELECT path, stale FROM documents ORDER BY path";
        assert_eq!(
            rows(&fixture, stale).unwrap(),
            ["again.md 0", "keep.md 0", "locked/a.md 0", "opened.md 0"]
        );
        assert_eq!(contents(&fixture), contents_of_new(&fixture), "{end:?}");

        // The other way round: what the list of the rebuild could read cannot be read any more.
        pause.hold();
        let job = fixture.begin_rebuild();
        pause.wait(&mut fixture);
        is_locked.store(true, Ordering::SeqCst);
        is_other_locked.store(true, Ordering::SeqCst);
        fixture.directory.write("opened.md", "别的");
        fixture.reconcile();
        pause.release();
        TestJob::result(fixture.finish_job(&job).0);
        fixture.rest();
        assert_eq!(pause.count(IndexStep::Extract), 0);
        assert_eq!(
            rows(&fixture, stale).unwrap(),
            ["again.md 0", "keep.md 0", "locked/a.md 1", "opened.md 1"]
        );
        assert_eq!(search(&mut fixture, "打开"), ["opened.md"]);
        fixture.stop();
    }
}

/// A query finds damage while a rebuild is running. The next one replaces it.
#[test]
fn damage_during_a_rebuild_leads_to_another_index() {
    let pause = Pause::default();
    let mut fixture = pause.indexed(workspace(&[("a.md", "甲"), ("b.md", "乙")]));
    let job = fixture.begin_rebuild();
    pause.wait(&mut fixture);
    let index = fixture.index.clone().unwrap();
    let found = index.read(&query(&fixture), |_| {
        let state = IndexState::Missing;
        Err::<(), _>(ErrorReport::new(ServerError::IndexUnavailable { state }))
    });
    assert!(found.is_err());
    drop(index);
    fixture.rest_until(|fixture| shown(fixture).state == IndexState::Missing);
    pause.release();
    assert!(matches!(fixture.finish_job(&job).0, JobOutcome::Failed(_)));
    fixture.rest();
    let found = shown(&fixture);
    assert_eq!((found.state, found.documents), (IndexState::Ready, 2));
    assert!(found.index_version.0 >= 2);
    assert_eq!(rows(&fixture, "PRAGMA quick_check").unwrap(), ["ok"]);
    wait_until(|| is_clean(fixture.directory.path()));
    fixture.stop();
}
