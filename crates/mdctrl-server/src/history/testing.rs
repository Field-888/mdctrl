//! Database files for the tests of this module.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use mdctrl_core::{DocumentState, ObservationSource, SeriesPolicy};
use mdctrl_protocol::{
    ByteSize, DocumentPath, DocumentRevision, DocumentVersion, DurationMs, Timestamp, WorkspaceId,
};
use rusqlite::Connection;
use rusqlite::types::Value;

use super::open::{HistoryDatabase, HistoryPlace, KnownPath, LaunchBinding, Step};
use super::writer::Writer;
use super::{HistoryInput, InputSeq};
use crate::util::ManualClock;
use crate::util::testing::TempDir;
use crate::workspace::testing::source;
use crate::workspace::{Anchor, Host};

pub(super) const POLICY: SeriesPolicy = SeriesPolicy {
    idle_ms: DurationMs(100),
    span_ms: DurationMs(250),
    max_changes: 3,
};

/// Decides whether a step fails.
type Hook = dyn FnMut(Step) -> rusqlite::Result<()> + Send;

/// Workspace directory with an empty history directory.
pub(super) struct TestPlace {
    pub directory: TempDir,
    pub clock: Arc<ManualClock>,
    pub place: HistoryPlace,
    hook: Arc<Mutex<Box<Hook>>>,
}

impl TestPlace {
    pub fn new() -> Self {
        let directory = TempDir::new();
        std::fs::create_dir_all(directory.path().join(".mdctrl/history")).unwrap();

        let clock = Arc::new(ManualClock::new(1_000));
        let hook: Arc<Mutex<Box<Hook>>> = Arc::new(Mutex::new(Box::new(|_| Ok(()))));
        let shared = Arc::clone(&hook);
        let host = Host {
            clock: Arc::<ManualClock>::clone(&clock),
            history_hook: Arc::new(move |step| (shared.lock().unwrap())(step)),
            ..Host::default()
        };
        let place = place(&host, &directory, "ws-1");
        Self {
            directory,
            clock,
            place,
            hook,
        }
    }

    pub fn on_step(&self, hook: impl FnMut(Step) -> rusqlite::Result<()> + Send + 'static) {
        *self.hook.lock().unwrap() = Box::new(hook);
    }

    pub fn open(&self) -> (Connection, LaunchBinding, Vec<KnownPath>) {
        match self.place.open().unwrap() {
            HistoryDatabase::Ready {
                connection,
                binding,
                known,
            } => (connection, binding, known),
            HistoryDatabase::Unavailable => panic!("the database is not available"),
        }
    }

    pub fn writer(&self) -> Writer {
        let (connection, binding, _) = self.open();
        Writer::new(&self.place, connection, binding, POLICY)
    }

    pub fn file(&self, name: &str) -> std::path::PathBuf {
        self.directory.path().join(".mdctrl/history").join(name)
    }

    /// Sorted names of the files in the history directory.
    pub fn names(&self) -> Vec<String> {
        let entries = std::fs::read_dir(self.file("")).unwrap();
        let mut names: Vec<_> = entries
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort();
        names
    }

    /// All rows, read through another connection.
    pub fn dump(&self) -> Dump {
        dump(&Connection::open(self.file("history.db")).unwrap())
    }
}

pub(super) fn place(host: &Host, directory: &TempDir, workspace: &str) -> HistoryPlace {
    let anchor = Anchor::without_lock(host.fs.as_ref(), directory.path()).unwrap();
    HistoryPlace::new(host, &anchor, &WorkspaceId::new(workspace).unwrap())
}

/// Rows of every table in the order of their keys.
pub(super) type Dump = BTreeMap<&'static str, Vec<Vec<Value>>>;

pub(super) fn dump(connection: &Connection) -> Dump {
    let tables = [
        ("history_meta", "key"),
        ("paths", "seq"),
        ("nodes", "seq"),
        ("node_parents", "child"),
        ("changes", "seq"),
        ("applied_inputs", "input_key"),
    ];
    let read = |(table, key)| {
        let query = format!("SELECT * FROM {table} ORDER BY {key}");
        let mut statement = connection.prepare(&query).unwrap();
        let count = statement.column_count();
        let rows = statement.query_map([], |row| (0..count).map(|index| row.get(index)).collect());
        let rows = rows.unwrap().collect::<Result<_, _>>().unwrap();
        (table, rows)
    };
    tables.into_iter().map(read).collect()
}

/// Observation of `path`. A text makes it readable.
pub(super) fn input(
    seq: u64,
    path: &str,
    state: DocumentState,
    text: &str,
    at: i64,
) -> HistoryInput {
    let is_present = state == DocumentState::Present;
    HistoryInput {
        seq: InputSeq(seq),
        path: DocumentPath::new(path).unwrap(),
        state,
        version: is_present.then(|| DocumentVersion {
            fingerprint: source(text).fingerprint,
            revision: DocumentRevision(seq),
        }),
        size: is_present.then(|| ByteSize(text.len().try_into().unwrap())),
        observed_at: Timestamp::from_unix_millis(at).unwrap(),
        source: ObservationSource::Reconcile,
    }
}

pub(super) fn present(seq: u64, path: &str, text: &str, at: i64) -> HistoryInput {
    input(seq, path, DocumentState::Present, text, at)
}

/// Error as SQLite reports it.
pub(super) fn failure(code: i32) -> rusqlite::Error {
    rusqlite::Error::SqliteFailure(rusqlite::ffi::Error::new(code), None)
}
