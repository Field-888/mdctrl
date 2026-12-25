//! The index with the real services and a real database.

use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use mdctrl_protocol::domain::index::{
    self as index_domain, IndexFailedEvent, IndexState, IndexStatus, IndexStatusPrimitive,
    IndexStatusRequest, IndexTaskKind, IndexUpdatedEvent,
};
use mdctrl_protocol::{CoverageReason, EventScope, codec};
use rusqlite::{Connection, ffi};

use super::session_tests::export_corpus;
use super::workspace_tests::{Fixture, Gate, init, value};
use crate::dispatch::{CancelToken, QueryContext};
use crate::index::IndexStep;
use crate::util::Clock;
use crate::util::testing::TempDir;
use crate::workspace::Host;
use crate::workspace::testing::{Access, HookedFs};

pub(super) const DATABASE: &str = ".mdctrl/cache/index.db";
const TEMPORARY: &str = ".mdctrl/cache/tmp";

pub(super) fn workspace(files: &[(&str, &str)]) -> TempDir {
    let directory = TempDir::new();
    init(&directory);
    for (name, text) in files {
        directory.write(name, text);
    }
    directory
}

/// Starts and waits for the first database.
pub(super) fn indexed(directory: TempDir) -> Fixture {
    let mut fixture = Fixture::start_indexed(directory, Host::default());
    assert_eq!(fixture.finish_index().topic, index_domain::topics::UPDATED);
    fixture.rest();
    fixture
}

pub(super) fn status(fixture: &mut Fixture) -> IndexStatus {
    let reply = fixture.ask::<IndexStatusPrimitive>(IndexStatusRequest {});
    value::<IndexStatusPrimitive>(&reply)
}

/// Same as [`status`], without handling anything meanwhile.
pub(super) fn shown(fixture: &Fixture) -> IndexStatus {
    fixture.index.as_ref().unwrap().status()
}

pub(super) fn query(fixture: &Fixture) -> QueryContext {
    let clock: Arc<dyn Clock> = Arc::<_>::clone(&fixture.clock) as Arc<dyn Clock>;
    QueryContext {
        deadline: clock.instant() + Duration::from_secs(30),
        clock,
        cancel: CancelToken::default(),
    }
}

/// Rows as the readers of the index see them, with their columns separated by spaces.
pub(super) fn rows(fixture: &Fixture, sql: &str) -> Result<Vec<String>, String> {
    let index = fixture.index.as_ref().unwrap();
    let read = index.read(&query(fixture), |snapshot| {
        Ok(table(&snapshot.transaction, sql))
    });
    read.map_err(|report| report.primary().code().to_string())
}

fn table(connection: &Connection, sql: &str) -> Vec<String> {
    let mut statement = connection.prepare(sql).unwrap();
    let count = statement.column_count();
    let rows = statement.query_map([], |row| {
        let values = (0..count).map(|index| {
            let value: rusqlite::types::Value = row.get(index)?;
            Ok(match value {
                rusqlite::types::Value::Null => "-".to_owned(),
                rusqlite::types::Value::Integer(value) => value.to_string(),
                rusqlite::types::Value::Text(value) => value,
                value => panic!("{value:?}"),
            })
        });
        Ok(values.collect::<rusqlite::Result<Vec<_>>>()?.join(" "))
    });
    rows.unwrap().map(Result::unwrap).collect()
}

fn unfinished(directory: &Path) -> Vec<String> {
    let entries = std::fs::read_dir(directory.join(TEMPORARY)).unwrap();
    let names = entries.map(|entry| entry.unwrap().file_name().into_string().unwrap());
    names.collect()
}

/// Host whose index runs `hook` before every step.
pub(super) fn hooked(
    hook: impl Fn(IndexStep) -> rusqlite::Result<()> + Send + Sync + 'static,
) -> Host {
    Host {
        index_hook: Arc::new(hook),
        ..Host::default()
    }
}

/// Makes one step of the index fail until it is repaired.
#[derive(Clone, Default)]
pub(super) struct Fault(Arc<Mutex<Option<(IndexStep, i32)>>>);

impl Fault {
    pub(super) fn at(step: IndexStep) -> Self {
        let fault = Self::default();
        fault.set(step, ffi::SQLITE_FULL);
        fault
    }

    pub(super) fn set(&self, step: IndexStep, code: i32) {
        *self.0.lock().unwrap() = Some((step, code));
    }

    pub(super) fn repair(&self) {
        *self.0.lock().unwrap() = None;
    }

    pub(super) fn host(&self) -> Host {
        let failing = Arc::clone(&self.0);
        hooked(move |step| match *failing.lock().unwrap() {
            Some((found, code)) if found == step => {
                Err(rusqlite::Error::SqliteFailure(ffi::Error::new(code), None))
            }
            _ => Ok(()),
        })
    }
}

/// Holds the index thread before one of its steps, and remembers all of them.
#[derive(Clone)]
pub(super) struct Pause {
    step: IndexStep,
    gate: Arc<Gate>,
    is_reached: Arc<AtomicBool>,
    steps: Arc<Mutex<Vec<IndexStep>>>,
}

impl Default for Pause {
    fn default() -> Self {
        Self::at(IndexStep::Write)
    }
}

impl Pause {
    pub(super) fn at(step: IndexStep) -> Self {
        Self {
            step,
            gate: Arc::default(),
            is_reached: Arc::default(),
            steps: Arc::default(),
        }
    }

    /// Host whose index waits at the step from the beginning.
    pub(super) fn host(&self) -> Host {
        self.hold();
        let pause = self.clone();
        hooked(move |step| {
            pause.steps.lock().unwrap().push(step);
            if step == pause.step {
                pause.is_reached.store(true, Ordering::SeqCst);
                pause.gate.pass();
            }
            Ok(())
        })
    }

    /// Starts and waits until the index is up to date. Only then the thread is held.
    pub(super) fn indexed(&self, directory: TempDir) -> Fixture {
        let host = self.host();
        self.release();
        let mut fixture = Fixture::start_indexed(directory, host);
        fixture.rest();
        fixture.events.take();
        self.steps.lock().unwrap().clear();
        self.hold();
        fixture
    }

    pub(super) fn hold(&self) {
        self.is_reached.store(false, Ordering::SeqCst);
        self.gate.set(Some("mdctrl-index"));
    }

    /// Handles messages until the thread waits.
    pub(super) fn wait(&self, fixture: &mut Fixture) {
        fixture.rest_until(|_| self.is_reached.load(Ordering::SeqCst));
    }

    pub(super) fn release(&self) {
        self.gate.set(None);
    }

    /// How often the index has come to a step since the last call.
    pub(super) fn count(&self, step: IndexStep) -> usize {
        let steps = std::mem::take(&mut *self.steps.lock().unwrap());
        steps.into_iter().filter(|found| *found == step).count()
    }
}

#[test]
fn a_workspace_without_an_index_gets_one() {
    let directory = workspace(&[
        ("b.md", "# 乙\n\n正文"),
        ("a.md", "---\nowner: 张三\n---\n甲"),
    ]);
    directory.write("empty.md", "");
    let pause = Pause::default();
    let mut fixture = Fixture::start_indexed(directory, pause.host());

    // Nobody ever sees a missing index without a task.
    let first = status(&mut fixture);
    assert_eq!(
        (first.state, first.index_version.0),
        (IndexState::Missing, 0)
    );
    assert!(!first.coverage.complete);
    let task = first.task.unwrap();
    assert_eq!(task.kind, IndexTaskKind::Building);
    assert_eq!(task.progress.phase.as_deref(), Some("scanning"));
    assert_eq!((task.progress.done, task.progress.total), (0, None));
    assert_eq!(rows(&fixture, "SELECT 1").unwrap_err(), "index.unavailable");

    pause.wait(&mut fixture);
    let running = status(&mut fixture);
    let progress = running.task.as_ref().unwrap();
    assert_eq!(progress.job_id, task.job_id);
    assert_eq!(progress.progress.phase.as_deref(), Some("extracting"));
    assert_eq!(progress.progress.total, Some(3));
    assert_eq!(running.state, IndexState::Missing);
    assert_eq!(rows(&fixture, "SELECT 1").unwrap_err(), "index.unavailable");

    pause.release();
    let event = fixture.finish_index();
    assert_eq!(event.topic, index_domain::topics::UPDATED);
    assert_eq!(event.scope, EventScope::Workspace);
    let event: IndexUpdatedEvent = codec::decode_value(&event.payload).unwrap();
    let ready = status(&mut fixture);
    assert_eq!((ready.state, ready.index_version.0), (IndexState::Ready, 1));
    assert_eq!((ready.documents, &ready.task), (3, &None));
    assert!(ready.coverage.complete && ready.last_error.is_none());
    assert_eq!(
        (event.state, event.index_version),
        (ready.state, ready.index_version)
    );
    assert_eq!(
        (event.coverage, event.updated_at),
        (ready.coverage, ready.updated_at)
    );

    let found = rows(
        &fixture,
        "SELECT path, title, stale, size FROM documents ORDER BY doc_id",
    );
    assert_eq!(
        found.unwrap(),
        ["a.md - 0 25", "b.md 乙 0 13", "empty.md - 0 0"]
    );
    let found = rows(
        &fixture,
        "SELECT path, title, body, meta FROM fts ORDER BY rowid",
    );
    assert_eq!(
        found.unwrap(),
        ["a.md  甲 张三", "b.md 乙 正文 ", "empty.md   "]
    );
    assert_eq!(unfinished(fixture.directory.path()), [""; 0]);

    let index = fixture.index.clone().unwrap();
    let paths = index.read(&query(&fixture), |snapshot| {
        assert_eq!((snapshot.version.0, snapshot.paths.version.0), (1, 1));
        let entries = snapshot.paths.entries.iter();
        let entries = entries.map(|entry| format!("{} {:?}", entry.path, entry.title));
        Ok(entries.collect::<Vec<_>>())
    });
    let expected = ["a.md None", "b.md Some(\"乙\")", "empty.md None"];
    assert_eq!(paths.unwrap(), expected);
    drop(index);
    let directory = fixture.stop();
    // The log was written back, so the file is complete without it.
    let database = directory.path().join(DATABASE);
    let connection = Connection::open(database);
    assert_eq!(
        table(&connection.unwrap(), "SELECT count(*) FROM documents"),
        ["3"]
    );
}

/// I-02: it can be searched before the scan, and follows what has changed since.
#[test]
fn an_existing_index_is_available_at_once() {
    let directory = indexed(workspace(&[("a.md", "甲")])).stop();
    directory.write("b.md", "乙");
    let mut fixture = Fixture::start_indexed(directory, Host::default());
    let found = status(&mut fixture);
    assert_eq!((found.state, found.index_version.0), (IndexState::Stale, 1));
    assert_eq!((found.documents, found.task), (1, None));
    assert!(found.coverage.complete);
    assert_eq!(
        rows(&fixture, "SELECT path FROM documents").unwrap(),
        ["a.md"]
    );
    fixture.rest();
    let found = status(&mut fixture);
    assert_eq!((found.index_version.0, found.documents), (2, 2));
    fixture.stop();
}

/// The index is a cache, so a file that cannot be used is replaced.
#[test]
fn an_index_that_cannot_be_used_is_built_again() {
    let change = |sql: &'static str| {
        move |path: &Path| Connection::open(path).unwrap().execute_batch(sql).unwrap()
    };
    type Damage = Box<dyn Fn(&Path)>;
    let damages: [(&str, Damage); 10] = [
        (
            "text",
            Box::new(|path| std::fs::write(path, "damaged").unwrap()),
        ),
        ("empty", Box::new(|path| std::fs::write(path, "").unwrap())),
        (
            "half",
            Box::new(|path| {
                let bytes = std::fs::read(path).unwrap();
                std::fs::write(path, &bytes[..bytes.len() / 2]).unwrap();
            }),
        ),
        ("version", Box::new(change("PRAGMA user_version = 2"))),
        ("table", Box::new(change("DROP TABLE coverage_gaps"))),
        (
            "column",
            Box::new(change("ALTER TABLE documents DROP COLUMN source")),
        ),
        (
            "weights",
            Box::new(change("DELETE FROM index_meta WHERE key = 'weights'")),
        ),
        (
            "number",
            Box::new(change(
                "UPDATE index_meta SET value = '0' WHERE key = 'index_version'",
            )),
        ),
        (
            "directory",
            Box::new(|path| std::fs::remove_dir_all(path.parent().unwrap()).unwrap()),
        ),
        (
            "foreign log",
            Box::new(|path| {
                std::fs::remove_file(path).unwrap();
                std::fs::write(path.with_extension("db-wal"), "damaged").unwrap();
            }),
        ),
    ];
    let mut directory = indexed(workspace(&[("a.md", "# 甲")])).stop();
    for (name, damage) in damages {
        damage(&directory.path().join(DATABASE));
        let mut fixture = Fixture::start_indexed(directory, Host::default());
        let first = status(&mut fixture);
        assert_eq!(first.state, IndexState::Missing, "{name}");
        assert_eq!(first.task.unwrap().kind, IndexTaskKind::Building);
        // Reading does not depend on the index.
        assert_eq!(fixture.outline("a.md").unwrap().nodes.len(), 1);
        assert_eq!(fixture.finish_index().topic, index_domain::topics::UPDATED);
        let found = status(&mut fixture);
        assert_eq!((found.state, found.index_version.0), (IndexState::Ready, 1));
        assert_eq!(
            rows(&fixture, "SELECT path FROM documents").unwrap(),
            ["a.md"]
        );
        directory = fixture.stop();
    }
}

#[test]
fn a_build_that_fails_is_repeated_with_growing_pauses() {
    let steps = [
        IndexStep::Create,
        IndexStep::Write,
        IndexStep::Verify,
        IndexStep::Install,
        IndexStep::Installed,
    ];
    for step in steps {
        let fault = Fault::at(step);
        let directory = workspace(&[("a.md", "# 甲")]);
        let mut fixture = Fixture::start_indexed(directory, fault.host());
        let mut jobs = Vec::new();
        for minutes in [1, 5, 15, 15] {
            let event = fixture.finish_index();
            assert_eq!(event.topic, index_domain::topics::FAILED, "{step:?}");
            let event: IndexFailedEvent = codec::decode_value(&event.payload).unwrap();
            jobs.push(event.job_id.unwrap());
            let found = status(&mut fixture);
            assert_eq!((found.state, found.index_version.0), (IndexState::Error, 0));
            assert_eq!(found.task, None);
            assert_eq!(found.last_error, Some(event.error));
            let code = found.last_error.unwrap().code;
            assert_eq!(code.as_ref(), "index.failed");
            assert_eq!(rows(&fixture, "SELECT 1").unwrap_err(), "index.unavailable");
            assert_eq!(unfinished(fixture.directory.path()), [""; 0], "{step:?}");
            assert_eq!(fixture.outline("a.md").unwrap().nodes.len(), 1);

            fixture.clock.advance(Duration::from_secs(minutes * 60 - 1));
            fixture.advance();
            assert_eq!(status(&mut fixture).task, None);
            if minutes == 15 && jobs.len() == 4 {
                fault.repair();
            }
            fixture.clock.advance(Duration::from_secs(1));
            fixture.advance();
            assert_eq!(shown(&fixture).state, IndexState::Error);
        }
        assert_eq!(fixture.finish_index().topic, index_domain::topics::UPDATED);
        fixture.rest();
        let found = status(&mut fixture);
        assert_eq!((found.state, found.last_error), (IndexState::Ready, None));
        jobs.dedup();
        assert_eq!(jobs.len(), 4);
        fixture.stop();
    }
}

/// Overwrites the page with the positions of the texts. Nothing reads it when the index is opened.
pub(super) fn damage_positions(path: &Path) {
    let sql = "SELECT rootpage FROM sqlite_schema WHERE name = 'text_segments'";
    let connection = Connection::open(path).unwrap();
    let page: usize = connection
        .query_row(sql, [], |row| row.get::<_, u32>(0))
        .unwrap() as usize;
    let size: usize = connection
        .query_row("PRAGMA page_size", [], |row| row.get::<_, u32>(0))
        .unwrap() as usize;
    connection.close().unwrap();
    let mut bytes = std::fs::read(path).unwrap();
    bytes[(page - 1) * size..page * size].fill(0xff);
    std::fs::write(path, bytes).unwrap();
}

/// The start does not wait until the whole file was read.
#[test]
fn hidden_damage_is_found_after_the_start() {
    let directory = indexed(workspace(&[("a.md", "甲")])).stop();
    damage_positions(&directory.path().join(DATABASE));
    let gate = Arc::new(Gate::default());
    gate.set(Some("mdctrl-index"));
    let shared = Arc::clone(&gate);
    let host = hooked(move |step| {
        if step == IndexStep::Examine {
            shared.pass();
        }
        Ok(())
    });
    let mut fixture = Fixture::start_indexed(directory, host);
    fixture.settle();
    let found = status(&mut fixture);
    assert_eq!((found.state, found.index_version.0), (IndexState::Stale, 1));
    assert_eq!(
        rows(&fixture, "SELECT path FROM documents").unwrap(),
        ["a.md"]
    );
    gate.set(None);
    assert_eq!(fixture.finish_index().topic, index_domain::topics::UPDATED);
    let found = status(&mut fixture);
    // No version is used twice.
    assert_eq!((found.state, found.index_version.0), (IndexState::Ready, 2));
    assert_eq!(rows(&fixture, "PRAGMA quick_check").unwrap(), ["ok"]);
    // An intact index stays.
    let mut fixture = Fixture::start_indexed(fixture.stop(), Host::default());
    fixture.rest();
    let found = status(&mut fixture);
    assert_eq!((found.state, found.index_version.0), (IndexState::Ready, 2));
    fixture.stop();
}

#[test]
fn a_thread_that_panics_leaves_no_index() {
    let directory = indexed(workspace(&[("a.md", "甲")])).stop();
    let host = hooked(|step| {
        assert!(step != IndexStep::Examine, "a test panics");
        Ok(())
    });
    let mut fixture = Fixture::start_indexed(directory, host);
    assert_eq!(fixture.finish_index().topic, index_domain::topics::FAILED);
    let found = status(&mut fixture);
    assert_eq!((found.state, found.task), (IndexState::Error, None));
    assert!(found.last_error.is_some());
    assert_eq!(rows(&fixture, "SELECT 1").unwrap_err(), "index.unavailable");
    fixture.stop();
}

/// An index that cannot be opened now may be a good one, but nobody can tell.
#[test]
fn an_index_that_cannot_be_opened_does_not_stop_the_server() {
    let directory = indexed(workspace(&[("a.md", "甲")])).stop();
    let fault = Fault::at(IndexStep::Open);
    let mut fixture = Fixture::start_indexed(directory, fault.host());
    assert_eq!(status(&mut fixture).state, IndexState::Missing);
    assert_eq!(fixture.finish_index().topic, index_domain::topics::UPDATED);
}

/// Without a complete list, an empty index would claim that there are no documents.
#[test]
fn a_failed_scan_is_repeated_before_the_index_is_built() {
    let is_broken = Arc::new(Mutex::new(true));
    let directory = workspace(&[("a.md", "甲")]);
    let shared = Arc::clone(&is_broken);
    let root = directory.path().to_path_buf();
    let host = Host {
        fs: HookedFs::shared(move |_, path| {
            let is_scan = std::thread::current()
                .name()
                .is_some_and(|name| name.starts_with("mdctrl-scan"));
            if is_scan && path == root && *shared.lock().unwrap() {
                panic!("the scan of the test panics");
            }
            Ok(())
        }),
        ..Host::default()
    };
    let mut fixture = Fixture::start_indexed(directory, host);
    assert_eq!(fixture.finish_index().topic, index_domain::topics::FAILED);
    let found = status(&mut fixture);
    assert_eq!((found.state, found.task), (IndexState::Error, None));
    *is_broken.lock().unwrap() = false;
    fixture.clock.advance(Duration::from_secs(60));
    fixture.advance();
    assert_eq!(fixture.finish_index().topic, index_domain::topics::UPDATED);
    assert_eq!(status(&mut fixture).documents, 1);
}

/// They can still be found by their paths.
#[test]
fn documents_without_a_content_are_listed_as_gaps() {
    let deep = format!("{}甲", "> ".repeat(129));
    let directory = workspace(&[("a.md", "甲"), ("deep.md", &deep)]);
    directory.write("bad.md", [0xff]);
    let locked = directory.write("locked.md", "乙");
    let host = Host {
        fs: HookedFs::shared(move |access, path| {
            if access == Access::Open && path == locked {
                return Err(std::io::ErrorKind::PermissionDenied.into());
            }
            Ok(())
        }),
        ..Host::default()
    };
    let mut fixture = Fixture::start_indexed(directory, host);
    fixture.finish_index();
    let found = status(&mut fixture);
    // Nothing is left to do, so the index is up to date in spite of its gaps.
    assert_eq!((found.state, found.documents), (IndexState::Ready, 4));
    assert!(!found.coverage.complete);
    let regions = found.coverage.failed_regions.iter();
    let regions: Vec<_> = regions
        .map(|region| (region.path.as_str(), region.reason))
        .collect();
    let expected = [
        ("bad.md", CoverageReason::ReadFailed),
        ("deep.md", CoverageReason::ReadFailed),
        ("locked.md", CoverageReason::PermissionDenied),
    ];
    assert_eq!(regions, expected);
    let sql = "SELECT path, fingerprint IS NULL, stale FROM documents ORDER BY path";
    let expected = ["a.md 0 0", "bad.md 1 1", "deep.md 1 1", "locked.md 1 1"];
    assert_eq!(rows(&fixture, sql).unwrap(), expected);

    // The gaps are known before anything is scanned again.
    let mut fixture = Fixture::start_indexed(fixture.stop(), Host::default());
    let again = status(&mut fixture).coverage;
    assert_eq!(again.failed_regions, found.coverage.failed_regions);
    assert!(!again.complete);
}

/// The build does not wait for a document that changes meanwhile. The next batch has it.
#[test]
fn a_document_that_changes_during_the_build_follows() {
    let pause = Pause::default();
    let names: Vec<_> = (0..12).map(|number| format!("{number:02}.md")).collect();
    let files: Vec<_> = names.iter().map(|name| (name.as_str(), "甲")).collect();
    let mut texts = files.clone();
    texts[11].1 = "乙";
    let mut fixture = Fixture::start_indexed(workspace(&texts), pause.host());
    pause.wait(&mut fixture);
    // Requested only after the first documents are written.
    fixture.directory.write("11.md", "丙");
    fixture.state.borrow().models().clear();
    pause.release();
    fixture.finish_index();
    let found = status(&mut fixture);
    assert_eq!((found.state, found.documents), (IndexState::Stale, 12));
    assert!(found.coverage.complete);
    assert_eq!(found.index_version.0, 1);
    let sql = "SELECT path FROM documents WHERE stale = 1";
    assert_eq!(rows(&fixture, sql).unwrap(), ["11.md"]);
    fixture.rest();
    assert_eq!(status(&mut fixture).index_version.0, 2);
    assert_eq!(rows(&fixture, sql).unwrap(), [""; 0]);
    let sql = "SELECT body FROM fts WHERE path = '11.md'";
    assert_eq!(rows(&fixture, sql).unwrap(), ["丙"]);
    fixture.stop();
}

/// The models of a large workspace do not stay in memory until they are indexed.
#[test]
fn models_that_are_gone_are_loaded_again() {
    let pause = Pause::default();
    let names: Vec<_> = (0..200).map(|number| format!("{number:03}.md")).collect();
    let texts: Vec<_> = names.iter().map(|name| format!("# {name}")).collect();
    let files = names
        .iter()
        .zip(&texts)
        .map(|(name, text)| (name.as_str(), text.as_str()));
    let files: Vec<_> = files.collect();
    let mut fixture = Fixture::start_indexed(workspace(&files), pause.host());
    pause.wait(&mut fixture);
    fixture.state.borrow().models().clear();
    pause.release();
    fixture.finish_index();
    assert_eq!(status(&mut fixture).state, IndexState::Ready);
    let sql = "SELECT count(*) FROM documents WHERE title = path AND stale = 0";
    assert_eq!(rows(&fixture, sql).unwrap(), ["200"]);
}

/// The old texts can be searched until they are replaced.
#[test]
fn other_rules_make_every_document_out_of_date() {
    let directory = indexed(workspace(&[("a.md", "甲")])).stop();
    let database = directory.path().join(DATABASE);
    let connection = Connection::open(&database).unwrap();
    let sql = "UPDATE index_meta SET value = 'old' WHERE key = 'extract_key'";
    connection.execute(sql, []).unwrap();
    drop(connection);
    let mut directory = directory;
    // The second start finds the new key and keeps the marks.
    for _ in 0..2 {
        let fixture = Fixture::start_indexed(directory, Host::default());
        let sql = "SELECT path, fingerprint, stale FROM documents";
        assert_eq!(rows(&fixture, sql).unwrap(), ["a.md - 1"]);
        let sql = "SELECT value = 'old' FROM index_meta WHERE key = 'extract_key'";
        assert_eq!(rows(&fixture, sql).unwrap(), ["0"]);
        directory = fixture.stop();
    }
}

#[test]
fn unfinished_files_are_removed_unless_an_exchange_is_recorded() {
    let directory = indexed(workspace(&[("a.md", "甲")])).stop();
    let own = ["index-1.db", "index-1.db-journal", "index-22.db-wal"];
    let other = [
        "index-.db",
        "index-1.db.txt",
        "index-backup-3.db",
        "note.md",
    ];
    for name in own.iter().chain(&other) {
        directory.write(&format!("{TEMPORARY}/{name}"), "");
    }
    let record = directory.write(".mdctrl/cache/index.switch.json", "{}");
    let fixture = Fixture::start_indexed(directory, Host::default());
    let directory = fixture.stop();
    assert_eq!(unfinished(directory.path()).len(), own.len() + other.len());
    std::fs::remove_file(record).unwrap();
    let directory = Fixture::start_indexed(directory, Host::default()).stop();
    let mut left = unfinished(directory.path());
    left.sort();
    assert_eq!(left, other);
}

/// The end of the server does not wait for the end of the build.
#[test]
fn a_build_in_progress_ends_with_the_server() {
    let pause = Pause::default();
    let mut fixture = Fixture::start_indexed(workspace(&[("a.md", "甲")]), pause.host());
    pause.wait(&mut fixture);
    let opener = pause.clone();
    let release = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(100));
        opener.release();
    });
    let directory = fixture.stop();
    release.join().unwrap();
    assert_eq!(unfinished(directory.path()), [""; 0]);
    assert!(!directory.path().join(DATABASE).exists());
}

/// Everything that is listed can be found, and nothing else.
#[test]
fn the_index_follows_the_rules_of_the_list() {
    for (config, expected) in [
        ("", vec!["a.md", "docs/keep.md"]),
        (
            "[index]\ninclude_ignored = true\n",
            vec!["a.md", "docs/hidden.md", "docs/keep.md"],
        ),
    ] {
        let directory = workspace(&[
            ("a.md", ""),
            ("docs/.gitignore", "*.md\n!keep.md\n"),
            ("docs/hidden.md", ""),
            ("docs/keep.md", ""),
        ]);
        let shared = std::fs::read_to_string(directory.path().join("mdctrl.toml")).unwrap();
        directory.write("mdctrl.toml", format!("{shared}\n{config}"));
        let mut fixture = indexed(directory);
        let found = rows(&fixture, "SELECT path FROM documents ORDER BY path").unwrap();
        assert_eq!(found, expected);
        assert_eq!(fixture.names(), expected);
    }
}

/// Every exact segment of the real documents repeats their files.
#[test]
#[ignore = "needs a clone that has the commit ef59ab8"]
fn the_fixed_corpus_is_indexed_with_exact_positions() {
    let directory = workspace(&[("a.md", ""), ("b.md", "")]);
    export_corpus(directory.path());
    let began = std::time::Instant::now();
    let mut fixture = indexed(directory);
    println!("indexed after {:?}", began.elapsed());
    let found = status(&mut fixture);
    assert_eq!((found.state, found.documents), (IndexState::Ready, 69));
    assert!(found.coverage.complete);
    let index = fixture.index.clone().unwrap();
    let mut exact = 0;
    index
        .read(&query(&fixture), |snapshot| {
            let mut texts = snapshot
                .transaction
                .prepare(
                    "SELECT d.path, s.field, s.text_start, s.text_end, s.src_start_line,
                       s.src_start_col, s.src_end_line, s.src_end_col, s.linear,
                       CASE s.field WHEN 'title' THEN f.title WHEN 'headings' THEN f.headings
                         WHEN 'body' THEN f.body ELSE f.meta END
                     FROM documents AS d JOIN fts AS f ON f.rowid = d.doc_id
                     JOIN text_segments AS s ON s.doc_id = d.doc_id ORDER BY d.path",
                )
                .unwrap();
            let mut rows = texts.query([]).unwrap();
            let mut last: Option<(String, Vec<Vec<char>>)> = None;
            while let Some(row) = rows.next().unwrap() {
                let path: String = row.get(0).unwrap();
                let number = |index: usize| row.get::<_, u32>(index).unwrap() as usize;
                if last.as_ref().is_none_or(|(found, _)| *found != path) {
                    let source = std::fs::read_to_string(fixture.path(&path)).unwrap();
                    let lines = source.lines().map(|line| line.chars().collect());
                    last = Some((path.clone(), lines.collect()));
                }
                let (_, lines) = last.as_ref().unwrap();
                if number(8) == 1 {
                    assert_eq!(number(4), number(6));
                    let line = &lines[number(4) - 1][number(5) - 1..number(7) - 1];
                    let text = &row.get_ref(9).unwrap().as_str().unwrap()[number(2)..number(3)];
                    assert_eq!(line.iter().collect::<String>(), text, "{path}");
                    exact += 1;
                }
            }
            Ok(())
        })
        .unwrap();
    println!("{exact} exact segments");
    assert!(exact > 10_000);
}
