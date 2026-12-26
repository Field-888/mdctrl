//! The files and the readers of the index, without the services.

use std::fs;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Barrier};
use std::time::{Duration, Instant};

use mdctrl_core::ErrorReport;
use mdctrl_protocol::domain::index::IndexState;
use mdctrl_protocol::{DocumentPath, IndexVersion};
use rusqlite::Connection;

use super::gate::{Gate, failed};
use super::open::{IndexAccess, IndexPlace, OpenedIndex};
use super::rows;
use super::schema::{meta, write_meta};
use super::testing::{Database, context, long};
use super::{IndexSnapshot, PathTable};
use crate::assembly::QUERY_THREADS;
use crate::dispatch::QueryContext;
use crate::util::{Clock, SystemClock};

fn code(report: &ErrorReport) -> String {
    report.primary().code().to_string()
}

fn count(snapshot: &IndexSnapshot<'_>) -> Result<i64, ErrorReport> {
    let sql = "SELECT count(*) FROM documents";
    let count = snapshot.transaction.query_row(sql, [], |row| row.get(0));
    count.map_err(failed)
}

/// Adds an empty document with the next version, without telling the readers.
fn commit(writer: &mut Connection, name: &str, version: u64) -> Arc<PathTable> {
    let transaction = writer.transaction().unwrap();
    let path = DocumentPath::new(name).unwrap();
    rows::insert_document(&transaction, &path, None, 0).unwrap();
    write_meta(&transaction, meta::INDEX_VERSION, &version.to_string()).unwrap();
    transaction.commit().unwrap();
    Arc::new(rows::path_table(writer, IndexVersion(version)).unwrap())
}

fn opened(database: &Database) -> (Arc<Gate>, Connection) {
    let OpenedIndex {
        writer,
        readers,
        paths,
        ..
    } = database.open().unwrap();
    let gate = Arc::new(Gate::new(|| {}));
    gate.open(readers, paths);
    (gate, writer)
}

/// A request sees one version from its first to its last statement.
#[test]
fn a_reader_keeps_its_version_while_another_one_is_published() {
    let database = Database::new(&["a.md"]);
    let (gate, mut writer) = opened(&database);
    let result = gate.read(&long(), |snapshot| {
        assert_eq!(count(snapshot)?, 1);
        let paths = commit(&mut writer, "b.md", 2);
        gate.publish(paths);
        assert_eq!(count(snapshot)?, 1);
        let entries = snapshot.paths.entries.len();
        Ok((snapshot.version, snapshot.paths.version, entries))
    });
    let old = (IndexVersion(1), IndexVersion(1), 1);
    assert_eq!(result.unwrap(), Some(old));
    let result = gate.read(&long(), |snapshot| {
        Ok((snapshot.version, snapshot.paths.version, count(snapshot)?))
    });
    assert_eq!(result.unwrap(), Some((IndexVersion(2), IndexVersion(2), 2)));
}

/// Between a commit and its publication nobody gets the rows of one version with the paths of the
/// other.
#[test]
fn a_reader_waits_until_paths_and_rows_have_the_same_version() {
    let database = Database::new(&["a.md"]);
    let (gate, mut writer) = opened(&database);
    let paths = commit(&mut writer, "b.md", 2);
    let limit = Duration::from_millis(60);
    let late = gate.read(&context(limit), |_| Ok(()));
    assert_eq!(code(&late.unwrap_err()), "runtime.timeout");

    let reader = {
        let gate = Arc::clone(&gate);
        std::thread::spawn(move || gate.read(&long(), |snapshot| Ok(snapshot.version)))
    };
    std::thread::sleep(Duration::from_millis(30));
    gate.publish(paths);
    let version = reader.join().unwrap().unwrap();
    assert_eq!(version, Some(IndexVersion(2)));
}

/// I-20.
#[test]
fn a_reader_that_must_not_wait_gives_up() {
    let database = Database::new(&["a.md"]);
    let (gate, mut writer) = opened(&database);
    let count_now = |gate: &Gate| gate.try_read(&long(), count).transpose().unwrap();
    assert_eq!(count_now(&gate), Some(1));
    for version in [2, 3] {
        let paths = commit(&mut writer, &format!("{version}.md"), version);
        let mut calls = 0;
        let result = gate.try_read(&long(), |_| {
            calls += 1;
            Ok(())
        });
        assert!(result.is_none());
        assert_eq!(calls, 0);
        gate.publish(paths);
        assert_eq!(count_now(&gate), Some(i64::try_from(version).unwrap()));
    }
    // Every connection is in use.
    assert_eq!(QUERY_THREADS, 2);
    let nested = gate.read(&long(), |_| {
        gate.read(&long(), |_| Ok(gate.try_read(&long(), count).is_none()))
    });
    assert_eq!(nested.unwrap().flatten(), Some(true));

    // Nobody is left behind by a reader that came too late.
    let late = gate.try_read(&context(Duration::ZERO), |snapshot| {
        let result = snapshot.transaction.query_row(ENDLESS, [], |_| Ok(()));
        result.map_err(failed)
    });
    assert_eq!(code(&late.unwrap().unwrap_err()), "runtime.timeout");
    assert_eq!(count_now(&gate), Some(3));
    gate.close(Duration::from_secs(20));
    assert!(gate.try_read(&long(), count).is_none());
    // The last connection of the database removes its log.
    writer.close().unwrap();
    assert_eq!(database.names(), ["index.db", "tmp"]);
}

const ENDLESS: &str = "WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n)
                       SELECT count(*) FROM n";

#[test]
fn a_statement_ends_when_nobody_waits_for_it() {
    let database = Database::new(&["a.md"]);
    let (gate, _writer) = opened(&database);
    let endless = |snapshot: &IndexSnapshot<'_>| {
        let result = snapshot.transaction.query_row(ENDLESS, [], |_| Ok(()));
        result.map_err(failed)
    };
    // More often than there are connections, so each of them is used again.
    for _ in 0..4 {
        let began = Instant::now();
        let late = gate.read(&context(Duration::from_millis(50)), endless);
        assert_eq!(code(&late.unwrap_err()), "runtime.timeout");
        assert!(began.elapsed() < Duration::from_secs(5));
        assert_eq!(gate.read(&long(), count).unwrap(), Some(1));
    }
    let cancelled = long();
    let cancel = cancelled.cancel.clone();
    let result = gate.read(&cancelled, |snapshot| {
        cancel.cancel();
        endless(snapshot)
    });
    assert_eq!(code(&result.unwrap_err()), "runtime.cancelled");
    assert_eq!(gate.read(&long(), count).unwrap(), Some(1));
}

#[test]
fn damage_is_reported_once_for_each_database() {
    let database = Database::new(&["a.md"]);
    let count = Arc::new(AtomicUsize::new(0));
    let shared = Arc::clone(&count);
    let gate = Gate::new(move || {
        shared.fetch_add(1, Ordering::SeqCst);
    });
    let error = |code| {
        let error = rusqlite::ffi::Error::new(code);
        failed(rusqlite::Error::SqliteFailure(error, None))
    };
    let read = |code| {
        let result = gate.read(&long(), |_| -> Result<(), ErrorReport> { Err(error(code)) });
        result.map_err(|report| self::code(&report))
    };
    for expected in 1..=2 {
        let opened = database.open().unwrap();
        gate.open(opened.readers, opened.paths);
        // Another attempt can succeed.
        assert_eq!(read(rusqlite::ffi::SQLITE_IOERR).unwrap_err(), "internal");
        assert_eq!(count.load(Ordering::SeqCst), expected - 1);
        let damaged = read(rusqlite::ffi::SQLITE_CORRUPT_VTAB);
        assert_eq!(damaged.unwrap_err(), "index.unavailable");
        // Nobody reads it any more.
        assert_eq!(read(rusqlite::ffi::SQLITE_CORRUPT_VTAB), Ok(None));
        gate.report_damage();
        assert_eq!(count.load(Ordering::SeqCst), expected);
        gate.close(Duration::from_secs(20));
    }
}

#[test]
fn a_panic_gives_the_connection_back() {
    let database = Database::new(&["a.md"]);
    let (gate, _writer) = opened(&database);
    for _ in 0..4 {
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            gate.read(&long(), |_| -> Result<(), ErrorReport> {
                panic!("a query panics")
            })
        }));
        assert!(result.is_err());
    }
    assert_eq!(gate.read(&long(), count).unwrap(), Some(1));
}

#[test]
fn closing_waits_for_readers_and_lets_nobody_in() {
    let database = Database::new(&["a.md"]);
    let (gate, writer) = opened(&database);
    let (started, is_done) = (Arc::new(Barrier::new(2)), Arc::new(AtomicBool::new(false)));
    let reader = {
        let (gate, started, is_done) = (
            Arc::clone(&gate),
            Arc::clone(&started),
            Arc::clone(&is_done),
        );
        std::thread::spawn(move || {
            gate.read(&long(), |snapshot| {
                started.wait();
                std::thread::sleep(Duration::from_millis(50));
                let found = count(snapshot);
                is_done.store(true, Ordering::SeqCst);
                found
            })
        })
    };
    started.wait();
    gate.close(Duration::from_secs(20));
    assert!(is_done.load(Ordering::SeqCst));
    assert_eq!(reader.join().unwrap().unwrap(), Some(1));
    assert_eq!(gate.read(&long(), count).unwrap(), None);
    writer.close().unwrap();
    // Nobody has the database open any more, so its log is gone.
    assert_eq!(database.names(), ["index.db", "tmp"]);
}

#[test]
fn a_writer_can_keep_the_readers_out() {
    let database = Database::new(&["a.md"]);
    let (gate, _writer) = opened(&database);
    let (started, is_done) = (Barrier::new(2), AtomicBool::new(false));
    std::thread::scope(|scope| {
        scope.spawn(|| {
            let read = gate.read(&long(), |_| {
                started.wait();
                std::thread::sleep(Duration::from_millis(50));
                is_done.store(true, Ordering::SeqCst);
                Ok(())
            });
            read.unwrap();
        });
        started.wait();
        let held = gate.hold(Duration::from_secs(20));
        assert!(is_done.load(Ordering::SeqCst));
        assert!(gate.try_read(&long(), count).is_none());
        let late = gate.read(&context(Duration::from_millis(50)), count);
        assert_eq!(
            late.unwrap_err().primary().code().as_ref(),
            "runtime.timeout"
        );
        let waiting = scope.spawn(|| gate.read(&long(), count).unwrap());
        std::thread::sleep(Duration::from_millis(20));
        assert!(!waiting.is_finished());
        drop(held);
        assert_eq!(waiting.join().unwrap(), Some(1));
        // It does not wait for ever.
        gate.read(&long(), |_| {
            drop(gate.hold(Duration::from_millis(10)));
            Ok(())
        })
        .unwrap();
    });
}

/// A database that was used on a local disk is opened where shared memory does not work, and the
/// other way round.
#[cfg(unix)]
#[test]
fn a_database_can_be_used_without_shared_memory() {
    let mut database = Database::new(&["a.md"]);
    let (gate, mut writer) = opened(&database);
    gate.publish(commit(&mut writer, "b.md", 2));
    // Copied while in use, so the last commit is only in the log.
    let file = database.file("index.db");
    let log = file.with_extension("db-wal");
    let (content, tail) = (fs::read(&file).unwrap(), fs::read(&log).unwrap());
    gate.close(Duration::ZERO);
    writer.close().unwrap();
    fs::write(&file, content).unwrap();
    fs::write(&log, tail).unwrap();

    // Nobody can use shared memory now.
    let memory = file.with_extension("db-shm");
    fs::create_dir(&memory).unwrap();
    database.set_shared_memory(false);
    let (gate, mut writer) = opened(&database);
    assert_eq!(gate.read(&long(), count).unwrap(), Some(2));
    let sql = "PRAGMA journal_mode";
    let mode: String = writer.query_row(sql, [], |row| row.get(0)).unwrap();
    assert_eq!(mode, "delete");
    gate.publish(commit(&mut writer, "c.md", 3));
    assert_eq!(gate.read(&long(), count).unwrap(), Some(3));
    gate.close(Duration::ZERO);
    writer.close().unwrap();
    fs::remove_dir(&memory).unwrap();

    database.set_shared_memory(true);
    let (gate, _writer) = opened(&database);
    assert_eq!(gate.read(&long(), count).unwrap(), Some(3));
}

#[test]
fn an_inspection_reads_the_state_and_nothing_else() {
    let inspect = |place: IndexPlace| match place.inspect() {
        IndexAccess::Inspect(status) => *status,
        IndexAccess::Full(..) => panic!("the index was opened"),
    };
    let database = Database::new(&["a.md", "b.md"]);
    let content = fs::read(database.file("index.db")).unwrap();
    let status = inspect(database.place());
    assert_eq!(
        (status.state, status.index_version.0),
        (IndexState::Stale, 1)
    );
    assert_eq!((status.documents, status.task), (2, None));
    assert!(status.coverage.complete && status.last_error.is_none());
    assert_eq!(fs::read(database.file("index.db")).unwrap(), content);

    for damage in ["damaged", ""] {
        fs::write(database.file("index.db"), damage).unwrap();
        fs::write(database.file("tmp/index-1.db"), "unfinished").unwrap();
        let status = inspect(database.place());
        assert_eq!(
            (status.state, status.index_version.0),
            (IndexState::Error, 0)
        );
        assert_eq!(status.last_error.unwrap().code.as_ref(), "index.failed");
        assert_eq!(
            fs::read(database.file("index.db")).unwrap(),
            damage.as_bytes()
        );
    }
    fs::remove_file(database.file("index.db")).unwrap();
    let status = inspect(database.place());
    assert_eq!(
        (status.state, status.last_error),
        (IndexState::Missing, None)
    );
    assert!(!database.file("index.db").exists());
    assert!(database.file("tmp/index-1.db").exists());
}

#[test]
fn clocks_are_compared_without_a_database() {
    let gate = Gate::new(|| {});
    assert_eq!(gate.read(&long(), count).unwrap(), None);
    let late = QueryContext {
        deadline: SystemClock.instant(),
        ..long()
    };
    assert_eq!(
        code(&gate.read(&late, count).unwrap_err()),
        "runtime.timeout"
    );
}
