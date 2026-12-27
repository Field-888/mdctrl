//! How the index follows the documents, with the real services and a real database.

use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use mdctrl_protocol::domain::common::HistoryState;
use mdctrl_protocol::domain::index::{
    IndexFailedEvent, IndexState, IndexTaskKind, IndexUpdatePrimitive, IndexUpdatedEvent, topics,
};
use mdctrl_protocol::domain::search::{SearchQueryPrimitive, SearchQueryRequest};
use mdctrl_protocol::{EventScope, PageRequest, Value, codec};
use rusqlite::{Connection, ffi};

use super::index_tests::{
    DATABASE, Fault, Pause, damage_positions, hooked, indexed, query, rows, shown, status,
    workspace,
};
use super::watch_tests::hold;
use super::workspace_tests::{Fixture, TestJob, path, result, run_until, value, wait_until};
use crate::dispatch::JobOutcome;
use crate::dispatch::testing::JobCall;
use crate::history::Step;
use crate::index::IndexStep;
use crate::index::testing::Rng;
use crate::util::testing::TempDir;
use crate::workspace::testing::{Access, HookedFs};
use crate::workspace::watch_testing::FakeWatcher;
use crate::workspace::{Host, Reconcile, WatchSignal};

const WINDOW: Duration = Duration::from_millis(250);

pub(super) fn search(fixture: &mut Fixture, text: &str) -> Vec<String> {
    let reply = fixture.ask::<SearchQueryPrimitive>(SearchQueryRequest {
        query: text.to_owned(),
        path: None,
        page: PageRequest {
            offset: 0,
            limit: 1000,
        },
    });
    let mut found: Vec<_> = value::<SearchQueryPrimitive>(&reply)
        .hits
        .iter()
        .map(|hit| hit.path.to_string())
        .collect();
    found.sort();
    found
}

pub(super) fn version(fixture: &Fixture) -> u64 {
    shown(fixture).index_version.0
}

/// Regions that are not indexed, with their reasons.
pub(super) fn regions(fixture: &Fixture) -> Vec<String> {
    let coverage = shown(fixture).coverage;
    assert_eq!(coverage.complete, coverage.failed_regions.is_empty());
    let regions = coverage.failed_regions.iter();
    regions
        .map(|region| format!("{} {:?}", region.path, region.reason))
        .collect()
}

/// Every table, without the numbers and times that depend on the way there.
pub(super) fn contents(fixture: &Fixture) -> Vec<String> {
    let queries = [
        "SELECT key, value FROM index_meta
         WHERE key NOT IN ('index_version', 'built_at', 'updated_at') ORDER BY key",
        "SELECT path, fingerprint, title, size, source, stale FROM documents ORDER BY path",
        "SELECT path, reason FROM coverage_gaps ORDER BY path",
        "SELECT f.path, f.title, f.headings, f.body, f.meta, f.path = d.path
         FROM fts AS f LEFT JOIN documents AS d ON d.doc_id = f.rowid ORDER BY f.path",
        "SELECT d.path, s.field, s.seq, s.text_start, s.text_end, s.src_start_line,
           s.src_start_col, s.src_end_line, s.src_end_col, s.linear
         FROM text_segments AS s JOIN documents AS d USING (doc_id) ORDER BY 1, 2, 3",
        "SELECT d.path, a.anchor, a.block_id, a.line
         FROM anchors AS a JOIN documents AS d USING (doc_id) ORDER BY 1, 2",
        "SELECT d.path, l.seq, l.kind, l.raw_target, l.target_path, l.target_anchor, l.anchor_ok,
           l.src_start_line, l.src_start_col, l.src_end_line, l.src_end_col
         FROM links AS l JOIN documents AS d ON d.doc_id = l.src_doc_id ORDER BY 1, 2",
        "PRAGMA quick_check",
    ];
    let tables = queries.into_iter().enumerate();
    tables
        .flat_map(|(number, sql)| {
            let rows = rows(fixture, sql).unwrap().into_iter();
            rows.map(move |row| format!("{number} {row}"))
        })
        .collect()
}

fn copy(from: &Path, to: &Path) {
    for entry in std::fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        let target = to.join(entry.file_name());
        if entry.file_name() == ".mdctrl" {
            continue;
        }
        if entry.file_type().unwrap().is_dir() {
            std::fs::create_dir_all(&target).unwrap();
            copy(&entry.path(), &target);
        } else {
            std::fs::copy(entry.path(), target).unwrap();
        }
    }
}

/// Contents of a new index of the same files.
pub(super) fn contents_of_new(fixture: &Fixture) -> Vec<String> {
    let directory = workspace(&[]);
    copy(fixture.directory.path(), directory.path());
    let fresh = indexed(directory);
    let found = contents(&fresh);
    fresh.stop();
    found
}

pub(super) fn hint(fixture: &mut Fixture, watcher: &FakeWatcher, name: &str) {
    watcher.send(WatchSignal::Changed(fixture.path(name)));
    run_until(fixture, "workspace.watch_hints");
}

/// I-03: the reference is an index that is built from the same files at once. Several workspaces
/// at the same time take 200 steps together.
#[test]
fn random_changes_lead_to_the_same_index_as_a_new_one() {
    std::thread::scope(|scope| {
        for seed in 0..4 {
            scope.spawn(move || follow_random_changes(seed, 50));
        }
    });
}

fn follow_random_changes(seed: usize, steps: usize) {
    const NAMES: [&str; 9] = [
        "a.md",
        "b.md",
        "c.md",
        "docs/a.md",
        "docs/b.md",
        "docs/c.md",
        "docs/深/a.md",
        "甲.md",
        "x.md",
    ];
    const FILES: [&str; 3] = ["p.png", "docs/p.png", "notes.txt"];
    let text = |random: &mut Rng| {
        let mut text = String::new();
        if random.below(3) == 0 {
            text += "---\nowner: 张三\n---\n";
        }
        for _ in 0..random.below(3) {
            text += &format!("# {}\n\n", ["甲", "乙", "甲 乙"][random.below(3)]);
        }
        for _ in 0..random.below(6) {
            let up = ["", "", "../", "docs/", "./"][random.below(5)];
            let name = ["a.md", "b.md", "c.md", "x.md", "p.png", "notes.txt", ""][random.below(7)];
            let anchor = ["", "", "#甲", "#乙", "#甲-1"][random.below(5)];
            text += &format!(
                "第 {} 段 [文]({up}{name}{anchor}) `x`\n\n",
                random.below(100)
            );
        }
        text
    };
    let mut random = Rng::default();
    for _ in 0..seed * 1000 {
        random.below(2);
    }
    let watcher = FakeWatcher::default();
    let directory = workspace(&[("a.md", "# 甲"), ("x.md", "[甲](a.md#甲)")]);
    let mut fixture = Fixture::start_followed(directory, Host::default(), watcher.host());
    fixture.rest();
    let mut versions = 0;
    for step in 0..steps {
        let mut changed = Vec::new();
        for _ in 0..=random.below(3) {
            let name = NAMES[random.below(NAMES.len())];
            let file = fixture.path(name);
            match random.below(5) {
                0 if file.exists() => std::fs::remove_file(&file).unwrap(),
                1 if file.exists() => {
                    let other = NAMES[random.below(NAMES.len())];
                    let target = fixture.path(other);
                    std::fs::create_dir_all(target.parent().unwrap()).unwrap();
                    std::fs::rename(&file, target).unwrap();
                    changed.push(other);
                }
                _ => drop(fixture.directory.write(name, text(&mut random))),
            }
            changed.push(name);
        }
        if random.below(3) == 0 {
            let name = FILES[random.below(FILES.len())];
            let file = fixture.path(name);
            if file.exists() {
                std::fs::remove_file(file).unwrap();
            } else {
                fixture.directory.write(name, "x");
            }
            changed.push(name);
        }
        if random.below(2) == 0 {
            for name in changed {
                hint(&mut fixture, &watcher, name);
            }
            fixture.clock.advance(WINDOW);
            fixture.settle();
        } else {
            fixture.reconcile();
        }
        fixture.rest();
        if step % 10 == 9 {
            // Everything was written already, except for files that no document refers to.
            assert_eq!(fixture.update(None).updated, 0, "seed {seed} step {step}");
            fixture.rest();
            assert_eq!(
                contents(&fixture),
                contents_of_new(&fixture),
                "seed {seed} step {step}"
            );
            assert!(version(&fixture) > versions);
            versions = version(&fixture);
        }
    }
    fixture.stop();
}

/// I-04: B is not written after C has arrived, neither when its texts are taken out nor when its
/// model is still missing.
#[test]
fn an_older_content_never_replaces_a_newer_one() {
    for is_waiting in [false, true] {
        let pause = Pause::at(IndexStep::Extract);
        let mut fixture = pause.indexed(workspace(&[("a.md", "甲"), ("b.md", "")]));
        fixture.directory.write("a.md", "乙");
        let mut held = Vec::new();
        if is_waiting {
            pause.release();
            fixture.reconcile();
            held = hold(&mut fixture, "workspace.request_model", 1);
        } else {
            fixture.reconcile();
            pause.wait(&mut fixture);
        }
        fixture.directory.write("a.md", "丙");
        fixture.reconcile();
        for message in held {
            fixture.handle(message);
        }
        pause.release();
        fixture.rest();
        // One version for the first index and one for the last content.
        assert_eq!(version(&fixture), 2, "{is_waiting}");
        let sql = "SELECT body FROM fts WHERE path = 'a.md'";
        assert_eq!(rows(&fixture, sql).unwrap(), ["丙"]);
        fixture.stop();
    }
}

/// I-05 with a failure that the test makes up. `failure_tests` has a real one.
#[test]
fn documents_without_a_history_are_indexed() {
    let directory = indexed(workspace(&[("a.md", "甲")])).stop();
    let host = Host {
        history_hook: Arc::new(|step| match step {
            Step::Commit => {
                let error = ffi::Error::new(ffi::SQLITE_FULL);
                Err(rusqlite::Error::SqliteFailure(error, None))
            }
            _ => Ok(()),
        }),
        ..Host::default()
    };
    let mut fixture = Fixture::start_indexed(directory, host);
    fixture.directory.write("a.md", "乙");
    fixture.reconcile();
    fixture.rest();
    let history = |fixture: &Fixture| {
        let state = fixture.state.borrow();
        state.document(&path("a.md")).unwrap().history
    };
    assert_eq!(history(&fixture), HistoryState::Lagged);
    assert_eq!(rows(&fixture, "SELECT body FROM fts").unwrap(), ["乙"]);
    assert_eq!(regions(&fixture), [""; 0]);
    fixture.stop();
}

/// I-07: a request during an automatic task is refused and nothing is lost.
#[test]
fn a_request_during_an_automatic_task_can_be_repeated() {
    let pause = Pause::default();
    let mut fixture = pause.indexed(workspace(&[("a.md", "甲"), ("b.md", "乙")]));
    fixture.directory.write("a.md", "丙");
    fixture.reconcile();
    pause.wait(&mut fixture);
    let running = shown(&fixture);
    let task = running.task.unwrap();
    assert_eq!(running.state, IndexState::Stale);
    assert_eq!(task.kind, IndexTaskKind::Updating);
    assert_eq!(task.progress.phase.as_deref(), Some("extracting"));
    assert_eq!((task.progress.done, task.progress.total), (0, Some(1)));

    // This one arrives during the task.
    fixture.directory.write("b.md", "丁");
    fixture.reconcile();
    let job = fixture.send_update(None);
    let reply = fixture.wait_for(&job.reply);
    let error = reply.error().unwrap();
    assert_eq!(error.code.as_ref(), "index.busy");
    assert!(error.retryable);
    let details = codec::encode_value(&(task.kind, &task.job_id)).unwrap();
    let Value::Array(expected) = details else {
        panic!("{details:?}");
    };
    let Some(Value::Object(found)) = &error.details else {
        panic!("{error:?}");
    };
    assert_eq!(
        [&found["kind"], &found["job_id"]],
        [&expected[0], &expected[1]]
    );
    assert_eq!(job.calls.take(), []);

    pause.release();
    fixture.rest();
    let again = fixture.update(None);
    assert_eq!((again.updated, again.skipped, again.errors), (0, 2, 0));
    assert_eq!(again.state, IndexState::Ready);
    let sql = "SELECT body FROM fts ORDER BY path";
    assert_eq!(rows(&fixture, sql).unwrap(), ["丙", "丁"]);
    assert_eq!(job.calls.take(), []);
    fixture.stop();
}

/// Documents that all have the same words.
pub(super) fn many(count: usize, text: &str) -> Vec<(String, String)> {
    (0..count)
        .map(|number| (format!("{number:03}.md"), format!("{text} {number}")))
        .collect()
}

pub(super) fn write_all(directory: &TempDir, documents: &[(String, String)]) {
    for (name, text) in documents {
        directory.write(name, text);
    }
}

fn count(fixture: &Fixture, condition: &str) -> usize {
    let sql = format!("SELECT count(*) FROM fts WHERE {condition}");
    rows(fixture, &sql).unwrap()[0].parse().unwrap()
}

/// I-08 for updates: between two texts, between two batches and while a model is missing. What is
/// committed stays, and the rest is not forgotten.
#[test]
fn a_job_can_be_cancelled_at_every_safe_point() {
    // Without a step, the models never arrive.
    for step in [Some(IndexStep::Extract), Some(IndexStep::Committed), None] {
        let directory = workspace(&[]);
        write_all(&directory, &many(100, "从前"));
        let directory = indexed(directory).stop();
        write_all(&directory, &many(100, "现在"));
        let pause = Pause::at(step.unwrap_or(IndexStep::Extract));
        let mut fixture = Fixture::start_indexed(directory, pause.host());
        // It waits for the first scan, so no task of the server comes first.
        let job = fixture.begin_update(None);
        let task = shown(&fixture).task.unwrap();
        assert_eq!(
            (task.kind, &task.job_id),
            (IndexTaskKind::Updating, &job.job_id)
        );
        assert_eq!(task.progress.phase.as_deref(), Some("scanning"));
        let mut held = Vec::new();
        if step.is_some() {
            pause.wait(&mut fixture);
        } else {
            held = hold(&mut fixture, "workspace.request_model", 8);
        }
        job.cancel.cancel();
        pause.release();
        // Nobody has to tell the thread.
        let (outcome, calls) = fixture.finish_job(&job);
        assert_eq!(outcome, JobOutcome::Cancelled);
        assert_eq!(calls.first(), Some(&JobCall::Running));
        let is_progress = |call: &JobCall| matches!(call, JobCall::Progress(_));
        assert!(calls[1..].iter().all(is_progress));
        let expected = if step == Some(IndexStep::Committed) {
            64
        } else {
            0
        };
        assert_eq!(count(&fixture, "body LIKE '现在%'"), expected, "{step:?}");
        drop(held);
        fixture.rest();
        assert_eq!(count(&fixture, "body LIKE '现在%'"), 100);
        assert_eq!(job.calls.take(), []);
        fixture.stop();
    }
}

/// The thread finds the task while it looks for changes, and there are none.
#[test]
fn a_job_starts_when_it_arrives_during_other_work() {
    let pause = Pause::at(IndexStep::Follow);
    let mut fixture = pause.indexed(workspace(&[("a.md", "甲")]));
    fixture.reconcile();
    pause.wait(&mut fixture);
    let job = fixture.begin_update(None);
    pause.release();
    let result = TestJob::result(fixture.finish_job(&job).0);
    assert_eq!((result.updated, result.skipped), (0, 1));
    fixture.stop();
}

/// A job that waits for the first scan ends when nobody wants it any more.
#[test]
fn a_job_that_waits_for_the_documents_can_be_cancelled() {
    let directory = indexed(workspace(&[("a.md", "甲")])).stop();
    let mut fixture = Fixture::start_indexed(directory, Host::default());
    let job = fixture.begin_update(None);
    job.cancel.cancel();
    // Handles nothing, so the scan does not end meanwhile.
    wait_until(|| shown(&fixture).task.is_none());
    fixture.rest();
    assert_eq!(job.calls.take(), [JobCall::Finish(JobOutcome::Cancelled)]);
    fixture.stop();
}

/// I-14: what was indexed can still be found.
#[test]
fn a_document_that_cannot_be_read_keeps_its_texts() {
    let is_locked = Arc::new(AtomicBool::new(false));
    let shared = Arc::clone(&is_locked);
    let pause = Pause::default();
    let host = Host {
        fs: HookedFs::shared(move |access, path| {
            let is_locked = shared.load(Ordering::SeqCst);
            if access == Access::Open && path.ends_with("a.md") && is_locked {
                return Err(std::io::ErrorKind::PermissionDenied.into());
            }
            Ok(())
        }),
        ..pause.host()
    };
    pause.release();
    let files = [("a.md", "检索"), ("b.md", "检索 [甲](a.md)")];
    let mut fixture = Fixture::start_indexed(workspace(&files), host);
    fixture.rest();
    let before = contents(&fixture);
    let set = |is_now: bool| is_locked.store(is_now, Ordering::SeqCst);

    set(true);
    // Another time of the same content makes the server read it.
    fixture.directory.write("a.md", "检索");
    fixture.reconcile();
    fixture.rest();
    assert_eq!(search(&mut fixture, "检索"), ["a.md", "b.md"]);
    assert_eq!(regions(&fixture), ["a.md PermissionDenied"]);
    let stale = "SELECT path FROM documents WHERE stale = 1";
    assert_eq!(rows(&fixture, stale).unwrap(), ["a.md"]);
    // Nothing is left to do, although something is missing.
    let missing = fixture.update(None);
    assert_eq!(
        (missing.updated, missing.skipped, missing.errors),
        (0, 1, 1)
    );
    assert_eq!(missing.state, IndexState::Ready);
    let known = version(&fixture);
    fixture.reconcile();
    fixture.update(None);
    assert_eq!(version(&fixture), known);

    // Only the marks change, so nothing is taken out again.
    pause.count(IndexStep::Extract);
    set(false);
    fixture.clock.advance(Duration::from_secs(60));
    fixture.directory.write("a.md", "检索");
    fixture.reconcile();
    fixture.rest();
    assert_eq!(pause.count(IndexStep::Extract), 0);
    assert_eq!(regions(&fixture), [""; 0]);
    assert_eq!(contents(&fixture), before);
    fixture.stop();
}

/// The same for all documents of a directory that cannot be listed.
#[test]
fn documents_of_a_directory_that_cannot_be_listed_stay() {
    let is_locked = Arc::new(AtomicBool::new(false));
    let shared = Arc::clone(&is_locked);
    let host = Host {
        fs: HookedFs::shared(move |_, path| {
            let is_inside = path.iter().any(|name| name == "内部");
            if is_inside && shared.load(Ordering::SeqCst) {
                return Err(std::io::ErrorKind::PermissionDenied.into());
            }
            Ok(())
        }),
        ..Host::default()
    };
    let directory = workspace(&[("a.md", "[图](内部/p.png)"), ("内部/b.md", "检索")]);
    directory.write("内部/p.png", "p");
    directory.write("内部-旧/c.md", "检索");
    let mut fixture = Fixture::start_indexed(directory, host);
    fixture.rest();
    let before = contents(&fixture);
    is_locked.store(true, Ordering::SeqCst);
    for _ in 0..2 {
        // The second round is another start, which knows the documents only from the index.
        fixture.reconcile();
        fixture.update(None);
        fixture.rest();
        assert_eq!(search(&mut fixture, "检索"), ["内部-旧/c.md", "内部/b.md"]);
        assert!(!shown(&fixture).coverage.complete);
        let kinds = rows(&fixture, "SELECT kind FROM links").unwrap();
        assert_eq!(kinds, ["Unresolved"]);
        let known = version(&fixture);
        fixture.reconcile();
        fixture.update(None);
        assert_eq!(version(&fixture), known);
    }
    is_locked.store(false, Ordering::SeqCst);
    fixture.reconcile();
    fixture.clock.advance(Duration::from_secs(60));
    fixture.reconcile();
    fixture.update(None);
    fixture.rest();
    // The link to the file is a link to a resource again.
    assert_eq!(contents(&fixture), before);
    fixture.stop();
}

/// I-15.
#[test]
fn documents_leave_the_index_when_they_are_deleted_or_excluded() {
    for is_deleted in [true, false] {
        let files = [
            ("a.md", "检索 [乙](b.md) [节](b.md#节)"),
            ("b.md", "# 节\n\n检索 [甲](a.md)"),
        ];
        let mut fixture = indexed(workspace(&files));
        if is_deleted {
            std::fs::remove_file(fixture.path("b.md")).unwrap();
            fixture.reconcile();
        } else {
            let exclude = "[workspace]\nexclude = [\"b.md\"]\n";
            fixture.directory.write("mdctrl.toml", exclude);
            fixture.reconcile();
            fixture.clock.advance(WINDOW);
            fixture.settle();
        }
        fixture.rest_until(|fixture| shown(fixture).documents == 1);
        fixture.rest();
        assert_eq!(search(&mut fixture, "检索"), ["a.md"]);
        assert_eq!(regions(&fixture), [""; 0]);
        assert_eq!(
            contents(&fixture),
            contents_of_new(&fixture),
            "{is_deleted}"
        );
        // It can come back.
        if is_deleted {
            fixture.directory.write("b.md", files[1].1);
            fixture.reconcile();
            fixture.rest();
            assert_eq!(search(&mut fixture, "检索"), ["a.md", "b.md"]);
        }
        fixture.stop();
    }
}

/// I-16: other weights need no other texts.
#[test]
fn weights_apply_at_once() {
    let watcher = FakeWatcher::default();
    let pause = Pause::default();
    let host = pause.host();
    pause.release();
    let directory = workspace(&[("a.md", "# 检索\n\n别的"), ("b.md", "# 别的\n\n检索")]);
    let mut fixture = Fixture::start_followed(directory, host, watcher.host());
    fixture.rest();
    fixture.events.take();
    pause.count(IndexStep::Extract);
    let documents = "SELECT doc_id, path, fingerprint, indexed_at FROM documents";
    let before = rows(&fixture, documents).unwrap();
    let first = |fixture: &mut Fixture| {
        let index = fixture.index.clone().unwrap();
        let found = index.read(&query(fixture), |snapshot| {
            Ok((snapshot.version.0, snapshot.weights.clone()))
        });
        found.unwrap()
    };
    let (_, old) = first(&mut fixture);
    let weights = "[index.weights]\ntitle = 0.5\nbody = 9.0\npath = 1.0\n";
    fixture.directory.write("mdctrl.toml", weights);
    hint(&mut fixture, &watcher, "mdctrl.toml");
    fixture.rest_until(|fixture| version(fixture) == 2);
    let (_, new) = first(&mut fixture);
    assert_ne!(old, new);
    assert_eq!((new.title, new.body), (0.5, 9.0));
    let found = shown(&fixture);
    assert_eq!((found.state, found.task), (IndexState::Ready, None));
    assert_eq!(pause.count(IndexStep::Extract), 0);
    assert_eq!(rows(&fixture, documents).unwrap(), before);
    let events = fixture.events.take().into_iter();
    let updates = events.filter(|event| event.topic == topics::UPDATED);
    assert_eq!(updates.count(), 1);

    // The next start compares them as well.
    let directory = fixture.stop();
    let mut fixture = Fixture::start_indexed(directory, Host::default());
    fixture.rest();
    assert_eq!(version(&fixture), 2);
    let directory = fixture.stop();
    directory.write("mdctrl.toml", "");
    let mut fixture = Fixture::start_indexed(directory, Host::default());
    fixture.rest();
    assert_eq!(version(&fixture), 3);
    assert_eq!(first(&mut fixture).1, old);
    fixture.stop();
}

/// Stops while the thread waits at a step.
pub(super) fn stop_at(pause: &Pause, fixture: Fixture) -> TempDir {
    let opener = pause.clone();
    let release = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(50));
        opener.release();
    });
    let directory = fixture.stop();
    release.join().unwrap();
    directory
}

/// I-25, the first part: every run keeps what it has committed.
#[test]
fn short_runs_catch_up_step_by_step() {
    const COUNT: usize = 500;
    let directory = workspace(&[]);
    write_all(&directory, &many(COUNT, "从前"));
    let mut directory = indexed(directory).stop();
    write_all(&directory, &many(COUNT, "现在"));
    let mut left = COUNT;
    let mut runs = 0;
    while left > 0 {
        // Held after the commit, so that there is exactly one.
        let pause = Pause::at(IndexStep::Committed);
        let mut fixture = Fixture::start_indexed(directory, pause.host());
        assert_eq!(count(&fixture, "body LIKE '现在%'"), COUNT - left);
        assert_eq!(shown(&fixture).state, IndexState::Stale);
        pause.wait(&mut fixture);
        let task = shown(&fixture).task.unwrap();
        assert_eq!(task.progress.total, Some(left as u64));
        assert_eq!(pause.count(IndexStep::Extract), left.min(64));
        directory = stop_at(&pause, fixture);
        left = left.saturating_sub(64);
        runs += 1;
    }
    assert_eq!(runs, 8);
    let pause = Pause::default();
    let host = pause.host();
    pause.release();
    let mut fixture = Fixture::start_indexed(directory, host);
    fixture.rest();
    assert_eq!(pause.count(IndexStep::Extract), 0);
    assert_eq!(count(&fixture, "body LIKE '现在%'"), COUNT);
    assert_eq!(version(&fixture), 9);
    fixture.stop();
}

/// I-25, the second part: a run that commits nothing changes nothing.
#[test]
fn a_run_without_a_commit_leaves_the_index_as_it_was() {
    let directory = indexed(workspace(&[("a.md", "从前")])).stop();
    directory.write("a.md", "现在");
    // The scan has not ended.
    let fixture = Fixture::start_indexed(directory, Host::default());
    assert_eq!(count(&fixture, "body = '从前'"), 1);
    let directory = fixture.stop();
    // The transaction has not ended.
    let pause = Pause::at(IndexStep::Commit);
    let mut fixture = Fixture::start_indexed(directory, pause.host());
    pause.wait(&mut fixture);
    assert_eq!(count(&fixture, "body = '从前'"), 1);
    // The server is lost at this moment, because a hook that fails rolls back like a crash.
    let directory = fixture.directory.path().to_path_buf();
    let copied = workspace(&[]);
    std::fs::create_dir_all(copied.path().join(".mdctrl/cache")).unwrap();
    for name in ["index.db", "index.db-wal"] {
        let from = directory.join(".mdctrl/cache").join(name);
        if from.exists() {
            std::fs::copy(from, copied.path().join(".mdctrl/cache").join(name)).unwrap();
        }
    }
    copied.write("a.md", "现在");
    stop_at(&pause, fixture);
    let mut fixture = Fixture::start_indexed(copied, Host::default());
    assert_eq!(
        (version(&fixture), count(&fixture, "body = '从前'")),
        (1, 1)
    );
    assert_eq!(rows(&fixture, "PRAGMA quick_check").unwrap(), ["ok"]);
    fixture.rest();
    assert_eq!(
        (version(&fixture), count(&fixture, "body = '现在'")),
        (2, 1)
    );
    fixture.stop();
}

/// I-28, and an index of older rules gets the links and anchors that they did not find.
#[test]
fn an_index_of_older_rules_catches_up_in_several_runs() {
    const COUNT: usize = 100;
    let documents: Vec<_> = (0..COUNT)
        .map(|number| {
            let next = (number + 1) % COUNT;
            let text = format!("# 节\n\n检索 [后]({next:03}.md#节) [图](p.png)");
            (format!("{number:03}.md"), text)
        })
        .collect();
    let directory = workspace(&[]);
    directory.write("p.png", "p");
    write_all(&directory, &documents);
    let fixture = indexed(directory);
    let expected = contents(&fixture);
    let directory = fixture.stop();
    let connection = Connection::open(directory.path().join(DATABASE)).unwrap();
    // The older rules have found neither anchors nor links.
    connection
        .execute_batch(
            "UPDATE index_meta SET value = 'extract=1' WHERE key = 'extract_key';
             DELETE FROM anchors; DELETE FROM links;",
        )
        .unwrap();
    drop(connection);

    let pause = Pause::at(IndexStep::Committed);
    let mut fixture = Fixture::start_indexed(directory, pause.host());
    let voided = "SELECT count(*) FROM documents WHERE fingerprint IS NULL AND stale = 1";
    assert_eq!(rows(&fixture, voided).unwrap(), ["100"]);
    let sql = "SELECT value = 'extract=1' FROM index_meta WHERE key = 'extract_key'";
    assert_eq!(rows(&fixture, sql).unwrap(), ["0"]);
    // The old texts can be found.
    assert_eq!(search(&mut fixture, "检索").len(), COUNT);
    pause.wait(&mut fixture);
    let directory = stop_at(&pause, fixture);

    let pause = Pause::default();
    let host = pause.host();
    pause.release();
    let mut fixture = Fixture::start_indexed(directory, host);
    assert_eq!(rows(&fixture, voided).unwrap(), ["36"]);
    assert_eq!(search(&mut fixture, "检索").len(), COUNT);
    fixture.rest();
    assert_eq!(pause.count(IndexStep::Extract), 36);
    assert_eq!(contents(&fixture), expected);
    let backlinks = "SELECT count(DISTINCT target_path) FROM links
                     WHERE kind = 'Document' AND anchor_ok = 1";
    assert_eq!(rows(&fixture, backlinks).unwrap(), ["100"]);
    fixture.stop();
}

/// I-29: nobody sees `Ready` together with another version.
#[test]
fn a_ready_state_belongs_to_its_version() {
    for step in [
        IndexStep::Commit,
        IndexStep::Committed,
        IndexStep::Published,
    ] {
        let pause = Pause::at(step);
        let mut fixture = pause.indexed(workspace(&[("a.md", "甲")]));
        fixture.directory.write("a.md", "乙");
        fixture.reconcile();
        pause.wait(&mut fixture);
        let index = fixture.index.clone().unwrap();
        // Reads like a search does, and then asks for the state.
        let look = |fixture: &Fixture| {
            let found = index.try_read(&query(fixture), |snapshot| {
                assert_eq!(snapshot.version, snapshot.paths.version);
                Ok(snapshot.version.0)
            });
            let status = index.status();
            (
                found.map(Result::unwrap),
                status.state,
                status.index_version.0,
            )
        };
        let found = match step {
            IndexStep::Commit => Some(1),
            // The new version is there, but its paths are not.
            IndexStep::Committed => None,
            _ => Some(2),
        };
        assert_eq!(look(&fixture), (found, IndexState::Stale, 1), "{step:?}");
        let reader = {
            let (index, context) = (index.clone(), query(&fixture));
            std::thread::spawn(move || {
                let read = index.read(&context, |snapshot| Ok(snapshot.version.0));
                (read.unwrap(), index.status())
            })
        };
        std::thread::sleep(Duration::from_millis(20));
        pause.release();
        let (version, status) = reader.join().unwrap();
        assert!(status.state != IndexState::Ready || version <= status.index_version.0);
        fixture.rest();
        assert_eq!(look(&fixture), (Some(2), IndexState::Ready, 2));
        drop(index);
        fixture.stop();
    }
}

/// Without shared memory, a commit needs the file for itself, however many searches there are.
#[test]
fn commits_and_searches_take_turns() {
    let mut fixture = Fixture::start_exclusive(workspace(&[("a.md", "0")]), Host::default());
    fixture.rest();
    fixture.events.take();
    let is_done = AtomicBool::new(false);
    let (index, mut context) = (fixture.index.clone().unwrap(), query(&fixture));
    // The clock of the test makes large steps.
    context.deadline += Duration::from_secs(3600);
    std::thread::scope(|scope| {
        for _ in 0..3 {
            scope.spawn(|| {
                let mut last = 0;
                while !is_done.load(Ordering::SeqCst) {
                    let read = index.read(&context, |snapshot| {
                        std::thread::sleep(Duration::from_millis(2));
                        assert_eq!(snapshot.version, snapshot.paths.version);
                        Ok(snapshot.version.0)
                    });
                    let version = read.unwrap();
                    assert!(version >= last);
                    last = version;
                }
            });
        }
        for number in 1..=10 {
            fixture.directory.write("a.md", format!("{number}"));
            fixture.reconcile();
            fixture.rest();
        }
        is_done.store(true, Ordering::SeqCst);
    });
    assert_eq!(version(&fixture), 11);
    let failed = |topic| topic == topics::FAILED;
    assert!(
        !fixture
            .events
            .take()
            .into_iter()
            .any(|event| failed(event.topic))
    );
    drop(index);
    fixture.stop();
}

/// A large batch locks the file long before its end, so the readers wait outside.
#[test]
fn nobody_reads_during_a_transaction_without_shared_memory() {
    for is_exclusive in [false, true] {
        let pause = Pause::at(IndexStep::Commit);
        let directory = indexed(workspace(&[("a.md", "甲")])).stop();
        directory.write("a.md", "乙");
        let mut fixture = if is_exclusive {
            Fixture::start_exclusive(directory, pause.host())
        } else {
            Fixture::start_indexed(directory, pause.host())
        };
        pause.wait(&mut fixture);
        let index = fixture.index.clone().unwrap();
        let read = index.try_read(&query(&fixture), |snapshot| Ok(snapshot.version.0));
        let expected = (!is_exclusive).then_some(1);
        assert_eq!(read.map(Result::unwrap), expected);
        pause.release();
        fixture.rest();
        assert_eq!(version(&fixture), 2);
        drop(index);
        fixture.stop();
    }
}

/// The documents may have changed while no server was running, even if nothing tells so yet.
#[test]
fn an_index_is_not_ready_before_the_first_scan() {
    let directory = indexed(workspace(&[("a.md", "甲")])).stop();
    let mut fixture = Fixture::start_indexed(directory, Host::default());
    for _ in 0..10 {
        // The thread has nothing to do meanwhile.
        std::thread::sleep(Duration::from_millis(10));
        assert_eq!(shown(&fixture).state, IndexState::Stale);
    }
    fixture.rest();
    assert_eq!(shown(&fixture).state, IndexState::Ready);
    assert_eq!(version(&fixture), 1);
    fixture.stop();
}

/// The thread has not heard of the second change when it commits the first one.
#[test]
fn a_change_during_a_commit_keeps_the_index_out_of_date() {
    let pause = Pause::at(IndexStep::Commit);
    let mut fixture = pause.indexed(workspace(&[("a.md", "甲"), ("b.md", "甲")]));
    fixture.events.take();
    fixture.directory.write("a.md", "乙");
    fixture.reconcile();
    pause.wait(&mut fixture);
    fixture.directory.write("b.md", "乙");
    fixture.reconcile();
    pause.release();
    fixture.rest();
    let events = fixture.events.take().into_iter();
    let updates = events.filter(|event| event.topic == topics::UPDATED);
    let found: Vec<_> = updates
        .map(|event| {
            let event: IndexUpdatedEvent = codec::decode_value(&event.payload).unwrap();
            (event.index_version.0, event.state)
        })
        .collect();
    assert_eq!(found, [(2, IndexState::Stale), (3, IndexState::Ready)]);
    fixture.stop();
}

/// Changes that follow each other become one version, and those that never rest are written too.
#[test]
fn changes_are_merged_for_a_moment() {
    let watcher = FakeWatcher::default();
    let directory = workspace(&[("a.md", "0")]);
    let mut fixture = Fixture::start_followed(directory, Host::default(), watcher.host());
    fixture.rest();
    for number in 1..=12 {
        let name = format!("{number}.md");
        fixture.directory.write(&name, "");
        hint(&mut fixture, &watcher, &name);
        for _ in 0..15 {
            fixture.clock.advance(Duration::from_millis(10));
            fixture.drain();
        }
    }
    fixture.rest();
    // One document every 150 ms makes 1.8 s.
    let versions = version(&fixture) - 1;
    assert!((2..=4).contains(&versions), "{versions}");
    fixture.stop();
}

/// Links to files that are no documents follow the hints of the watcher.
#[test]
fn links_follow_files_that_come_and_go() {
    let watcher = FakeWatcher::default();
    let text = "[图](img/p.png) [文](notes.txt) [外](https://example.org)";
    let directory = workspace(&[("a.md", text)]);
    let mut fixture = Fixture::start_followed(directory, Host::default(), watcher.host());
    fixture.rest();
    let kinds = |fixture: &Fixture| rows(fixture, "SELECT kind FROM links ORDER BY seq").unwrap();
    assert_eq!(kinds(&fixture), ["Unresolved", "Unresolved", "External"]);
    fixture.directory.write("notes.txt", "n");
    hint(&mut fixture, &watcher, "notes.txt");
    let scans = fixture.state.borrow().last_scan_id();
    fixture.rest_until(|fixture| kinds(fixture)[1] == "Resource");
    assert_eq!(fixture.state.borrow().last_scan_id(), scans);
    assert_eq!(kinds(&fixture), ["Unresolved", "Resource", "External"]);
    fixture.rest();
    let known = version(&fixture);
    // Another content of the same file, and a file that nobody refers to.
    fixture.directory.write("notes.txt", "m");
    fixture.directory.write("other.txt", "o");
    for name in ["notes.txt", "other.txt"] {
        hint(&mut fixture, &watcher, name);
    }
    fixture.clock.advance(WINDOW);
    fixture.settle();
    fixture.update(Some(&["a.md"]));
    assert_eq!(version(&fixture), known);

    fixture.directory.write("img/p.png", "p");
    hint(&mut fixture, &watcher, "img/p.png");
    fixture.rest_until(|fixture| kinds(fixture)[0] == "Resource");
    // Only the directory is reported.
    std::fs::remove_dir_all(fixture.path("img")).unwrap();
    hint(&mut fixture, &watcher, "img");
    fixture.rest_until(|fixture| kinds(fixture)[0] == "Unresolved");
    fixture.rest();
    // Without a server nobody notices.
    let directory = fixture.stop();
    std::fs::remove_file(directory.path().join("notes.txt")).unwrap();
    let mut fixture = Fixture::start_indexed(directory, Host::default());
    assert_eq!(kinds(&fixture), ["Unresolved", "Resource", "External"]);
    fixture.rest_until(|fixture| kinds(fixture)[1] == "Unresolved");
    fixture.stop();
}

/// A scan that ends while a batch is prepared is followed completely.
#[test]
fn a_scan_during_a_batch_counts_for_files_as_well() {
    let pause = Pause::at(IndexStep::Extract);
    let directory = workspace(&[("a.md", "[图](p.png)"), ("b.md", "")]);
    directory.write("p.png", "p");
    let mut fixture = pause.indexed(directory);
    fixture.directory.write("b.md", "乙");
    fixture.reconcile();
    pause.wait(&mut fixture);
    std::fs::remove_file(fixture.path("p.png")).unwrap();
    fixture.reconcile();
    pause.release();
    let kinds = "SELECT kind FROM links";
    fixture.rest_until(|fixture| rows(fixture, kinds).unwrap() == ["Unresolved"]);
    fixture.stop();
}

/// Hints and scans that a failure has interrupted are not forgotten.
#[test]
fn a_failure_does_not_lose_the_files_to_look_at() {
    for is_hinted in [true, false] {
        let watcher = FakeWatcher::default();
        let is_broken = Arc::new(AtomicBool::new(false));
        let shared = Arc::clone(&is_broken);
        let directory = workspace(&[("a.md", "[图](p.png)")]);
        directory.write("p.png", "p");
        let host = hooked(move |step| {
            if step == IndexStep::Links && shared.load(Ordering::SeqCst) {
                let error = ffi::Error::new(ffi::SQLITE_IOERR);
                return Err(rusqlite::Error::SqliteFailure(error, None));
            }
            Ok(())
        });
        let mut fixture = Fixture::start_followed(directory, host, watcher.host());
        fixture.rest();
        fixture.events.take();
        is_broken.store(true, Ordering::SeqCst);
        std::fs::remove_file(fixture.path("p.png")).unwrap();
        if is_hinted {
            hint(&mut fixture, &watcher, "p.png");
            fixture.clock.advance(WINDOW);
            fixture.settle();
        } else {
            fixture.reconcile();
        }
        failure(&mut fixture);
        is_broken.store(false, Ordering::SeqCst);
        let kinds = "SELECT kind FROM links";
        fixture.rest_until(|fixture| rows(fixture, kinds).unwrap() == ["Unresolved"]);
        fixture.stop();
    }
}

pub(super) fn failure(fixture: &mut Fixture) -> IndexFailedEvent {
    let event = fixture.finish_index();
    assert_eq!(event.topic, topics::FAILED);
    codec::decode_value(&event.payload).unwrap()
}

/// What can be read stays, and the pauses grow until something succeeds.
#[test]
fn a_failed_update_is_repeated() {
    let directory = indexed(workspace(&[("a.md", "甲")])).stop();
    let fault = Fault::default();
    let mut fixture = Fixture::start_indexed(directory, fault.host());
    fixture.rest();
    fixture.events.take();
    fault.set(IndexStep::Commit, ffi::SQLITE_FULL);
    fixture.directory.write("a.md", "乙");
    fixture.reconcile();
    for seconds in [1, 5, 30, 30] {
        let event = failure(&mut fixture);
        assert!(event.job_id.is_some());
        let found = status(&mut fixture);
        assert_eq!((found.state, found.index_version.0), (IndexState::Stale, 1));
        assert_eq!((found.task, found.last_error), (None, Some(event.error)));
        assert_eq!(rows(&fixture, "SELECT body FROM fts").unwrap(), ["甲"]);
        // Another change does not shorten the pause.
        fixture.directory.write("b.md", format!("{seconds}"));
        fixture
            .clock
            .advance(Duration::from_millis(seconds * 1000 - 600));
        fixture.links.follow_ups.push(Reconcile);
        fixture.settle();
        fixture.clock.advance(WINDOW);
        fixture.advance();
        std::thread::sleep(Duration::from_millis(20));
        assert_eq!(shown(&fixture).task, None);
        fixture.clock.advance(WINDOW);
        fixture.advance();
    }
    failure(&mut fixture);
    // A client does not have to wait, and learns the reason.
    let job = fixture.begin_update(None);
    let (outcome, _) = fixture.finish_job(&job);
    let JobOutcome::Failed(error) = outcome else {
        panic!("{outcome:?}");
    };
    assert_eq!(error.code.as_ref(), "index.failed");
    assert_eq!(failure(&mut fixture).job_id, Some(job.job_id));
    fault.repair();
    let done = fixture.update(None);
    assert_eq!((done.state, done.updated), (IndexState::Ready, 2));
    assert_eq!(status(&mut fixture).last_error, None);
    fixture.stop();
}

/// Damage that shows up while the index is used leads to another database.
#[test]
fn a_database_that_breaks_during_an_update_is_replaced() {
    let fault = Fault::default();
    let directory = indexed(workspace(&[("a.md", "甲")])).stop();
    let mut fixture = Fixture::start_indexed(directory, fault.host());
    fixture.rest();
    fault.set(IndexStep::Commit, ffi::SQLITE_CORRUPT);
    fixture.directory.write("a.md", "乙");
    fixture.reconcile();
    fixture.rest_until(|fixture| shown(fixture).state != IndexState::Ready);
    fixture.rest();
    let found = status(&mut fixture);
    assert_eq!((found.index_version.0, found.last_error), (2, None));
    assert_eq!(rows(&fixture, "SELECT body FROM fts").unwrap(), ["乙"]);
    fixture.stop();
}

/// A job tells what became of the documents that it is about.
#[test]
fn a_job_reports_its_documents() {
    let deep = format!("{}甲", "> ".repeat(129));
    let files = [
        ("a.md", "甲"),
        ("b.md", "乙"),
        ("gone.md", "丙"),
        ("deep.md", &deep),
    ];
    let pause = Pause::default();
    let mut fixture = pause.indexed(workspace(&files));
    pause.release();
    let all = fixture.update(None);
    assert_eq!((all.updated, all.skipped, all.errors), (0, 3, 1));
    assert_eq!((all.state, all.index_version.0), (IndexState::Ready, 1));
    assert!(!all.coverage.complete);
    let some = fixture.update(Some(&["a.md", "new.md", "deep.md"]));
    assert_eq!((some.updated, some.skipped, some.errors), (0, 1, 2));
    let none = fixture.update(Some(&[]));
    assert_eq!((none.updated, none.skipped, none.errors), (0, 0, 0));

    // Everything has changed, and the job is about a part of it.
    fixture.clock.advance(Duration::from_secs(10));
    std::fs::remove_file(fixture.path("gone.md")).unwrap();
    for name in ["a.md", "b.md", "new.md"] {
        fixture.directory.write(name, "变了");
    }
    fixture.links.follow_ups.push(Reconcile);
    fixture.drain();
    let job = fixture.send_update(Some(&["a.md", "gone.md", "new.md"]));
    let reply = fixture.wait_for(&job.reply);
    if result::<IndexUpdatePrimitive>(&reply).is_ok() {
        let (outcome, calls) = fixture.finish_job(&job);
        let some = TestJob::result(outcome);
        assert_eq!((some.updated, some.skipped, some.errors), (2, 0, 0));
        assert_eq!(calls[0], JobCall::Running);
        let progress: Vec<_> = calls[1..]
            .iter()
            .map(|call| match call {
                JobCall::Progress(progress) => progress.clone(),
                other => panic!("{other:?}"),
            })
            .collect();
        assert!(progress.is_sorted_by_key(|progress| progress.done));
        let last = progress.last().unwrap();
        assert_eq!((last.done, last.total), (3, Some(3)));
        assert_eq!(last.message.as_deref(), Some("extracting"));
    }
    // The other one follows without a request.
    fixture.rest();
    let bodies = rows(&fixture, "SELECT path, body FROM fts ORDER BY path").unwrap();
    assert_eq!(
        bodies,
        ["a.md 变了", "b.md 变了", "deep.md ", "new.md 变了"]
    );
    fixture.stop();
}

/// Without a database, a client can start the build that is due later.
#[test]
fn a_job_builds_a_missing_index() {
    let fault = Fault::at(IndexStep::Create);
    let mut fixture = Fixture::start_indexed(workspace(&[("a.md", "甲")]), fault.host());
    failure(&mut fixture);
    let job = fixture.begin_update(None);
    let task = shown(&fixture).task;
    if let Some(task) = task {
        assert_eq!(
            (task.kind, task.job_id),
            (IndexTaskKind::Building, job.job_id.clone())
        );
    }
    let (outcome, _) = fixture.finish_job(&job);
    assert!(matches!(outcome, JobOutcome::Failed(_)));
    assert_eq!(failure(&mut fixture).job_id, Some(job.job_id));
    // Cancelled before anything is known: the build of the server still follows.
    let job = fixture.begin_update(None);
    job.cancel.cancel();
    let (outcome, _) = fixture.finish_job(&job);
    assert!(matches!(
        outcome,
        JobOutcome::Cancelled | JobOutcome::Failed(_)
    ));
    fault.repair();
    let done = fixture.update(None);
    assert_eq!((done.updated, done.skipped, done.errors), (1, 0, 0));
    assert_eq!((done.state, done.index_version.0), (IndexState::Ready, 1));
    // The build that was planned after the failures does nothing any more.
    fixture.clock.advance(Duration::from_secs(20 * 60));
    fixture.settle();
    fixture.rest();
    assert_eq!(version(&fixture), 1);
    fixture.stop();
}

/// The candidate disappears, and the server builds the index later.
#[test]
fn a_cancelled_build_leaves_nothing_behind() {
    let fault = Fault::at(IndexStep::Create);
    let pause = Pause::default();
    let (failing, pausing) = (fault.host().index_hook, pause.host().index_hook);
    let host = hooked(move |step| failing(step).and_then(|()| pausing(step)));
    let mut fixture = Fixture::start_indexed(workspace(&[("a.md", "甲")]), host);
    failure(&mut fixture);
    fault.repair();
    let job = fixture.begin_update(None);
    pause.wait(&mut fixture);
    let task = shown(&fixture).task.unwrap();
    assert_eq!(
        (task.kind, &task.job_id),
        (IndexTaskKind::Building, &job.job_id)
    );
    // The time of the planned build comes while the client still builds.
    fixture.clock.advance(Duration::from_secs(60));
    fixture.settle();
    job.cancel.cancel();
    pause.release();
    assert_eq!(fixture.finish_job(&job).0, JobOutcome::Cancelled);
    let found = shown(&fixture);
    assert_eq!((found.state, found.task), (IndexState::Error, None));
    let cache = fixture.path(".mdctrl/cache");
    assert!(!cache.join("index.db").exists());
    assert_eq!(std::fs::read_dir(cache.join("tmp")).unwrap().count(), 0);
    fixture.clock.advance(Duration::from_secs(60));
    fixture.advance();
    fixture.rest();
    assert_eq!(version(&fixture), 1);
    fixture.stop();
}

#[test]
fn a_client_learns_that_the_thread_has_ended() {
    let directory = indexed(workspace(&[("a.md", "甲")])).stop();
    let host = hooked(|step| {
        assert!(step != IndexStep::Examine, "a test panics");
        Ok(())
    });
    let mut fixture = Fixture::start_indexed(directory, host);
    failure(&mut fixture);
    let job = fixture.send_update(None);
    let reply = fixture.wait_for(&job.reply);
    let code = result::<IndexUpdatePrimitive>(&reply).unwrap_err();
    assert_eq!(code, "index.failed the index thread has ended");
    // The job was never accepted, so it does not end either.
    assert_eq!(job.calls.take(), []);
    let found = status(&mut fixture);
    assert_eq!((found.state, found.task), (IndexState::Error, None));
    fixture.stop();
}

/// The part of E-02 about the index.
#[test]
fn events_tell_every_version_and_failure() {
    let fault = Fault::default();
    let mut fixture = Fixture::start_indexed(workspace(&[("a.md", "甲")]), fault.host());
    let root = fixture.directory.path().to_string_lossy().into_owned();
    let mut versions = Vec::new();
    for text in ["", "乙", "丙"] {
        if !text.is_empty() {
            fixture.directory.write("a.md", text);
            fixture.reconcile();
        }
        fixture.rest();
        for event in fixture.events.take() {
            if event.topic == topics::UPDATED {
                assert_eq!(event.scope, EventScope::Workspace);
                let update: IndexUpdatedEvent = codec::decode_value(&event.payload).unwrap();
                assert_eq!(update.state, IndexState::Ready);
                assert!(update.coverage.complete);
                versions.push(update.index_version.0);
            }
        }
    }
    versions.dedup();
    assert_eq!(versions, [1, 2, 3]);
    fault.set(IndexStep::Commit, ffi::SQLITE_FULL);
    fixture.directory.write("a.md", "丁");
    fixture.reconcile();
    let event = fixture.finish_index();
    assert_eq!(event.topic, topics::FAILED);
    assert_eq!(event.scope, EventScope::Workspace);
    assert!(!format!("{event:?}").contains(&root));
    fixture.stop();
}

/// A run after damage that nobody has noticed yet does not mix the two databases.
#[test]
fn hidden_damage_does_not_stop_the_changes() {
    let directory = indexed(workspace(&[("a.md", "甲"), ("b.md", "乙")])).stop();
    damage_positions(&directory.path().join(DATABASE));
    directory.write("a.md", "丙");
    let mut fixture = Fixture::start_indexed(directory, Host::default());
    fixture.rest();
    assert_eq!(contents(&fixture), contents_of_new(&fixture));
    fixture.stop();
}
