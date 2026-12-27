//! Documents and their history together, with the real services and a real database.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use mdctrl_protocol::Viewport;
use mdctrl_protocol::codec;
use mdctrl_protocol::domain::common::HistoryState;
use mdctrl_protocol::domain::document::{
    self as document_domain, DocumentChangedEvent, DocumentViewPrimitive, DocumentViewRequest,
};
use rusqlite::{Connection, ffi};

use super::workspace_tests::{Fixture, init, path, value};
use crate::history::{ReplayLagged, Step};
use crate::util::Clock;
use crate::util::testing::TempDir;
use crate::workspace::{Host, Reconcile};

pub(super) const DATABASE: &str = ".mdctrl/history/history.db";

/// Values of all rows, separated by spaces.
pub(super) fn rows(directory: &TempDir, query: &str) -> Vec<String> {
    let connection = Connection::open(directory.path().join(DATABASE)).unwrap();
    let mut statement = connection.prepare(query).unwrap();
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

/// Every recorded change in order.
pub(super) fn changes(directory: &TempDir) -> Vec<String> {
    rows(directory, "SELECT path, kind FROM changes ORDER BY seq")
}

/// Workspace with these documents. The first scan has ended.
fn started(files: &[(&str, &str)]) -> Fixture {
    let directory = TempDir::new();
    init(&directory);
    for (name, text) in files {
        directory.write(name, text);
    }
    restarted(directory)
}

fn restarted(directory: TempDir) -> Fixture {
    restarted_with(directory, &Faults::default())
}

fn restarted_with(directory: TempDir, faults: &Faults) -> Fixture {
    let mut fixture = Fixture::start_with(directory, faults.host());
    fixture.settle();
    fixture
}

/// Error of SQLite at one step of the history.
#[derive(Clone, Default)]
pub(super) struct Faults(Arc<Mutex<Option<(Step, i32)>>>);

impl Faults {
    pub(super) fn new(step: Step, code: i32) -> Self {
        let faults = Self::default();
        faults.set(step, code);
        faults
    }

    pub(super) fn set(&self, step: Step, code: i32) {
        *self.0.lock().unwrap() = Some((step, code));
    }

    pub(super) fn repair(&self) {
        *self.0.lock().unwrap() = None;
    }

    pub(super) fn host(&self) -> Host {
        let faults = Arc::clone(&self.0);
        Host {
            history_hook: Arc::new(move |step| match *faults.lock().unwrap() {
                Some((failing, code)) if failing == step => {
                    Err(rusqlite::Error::SqliteFailure(ffi::Error::new(code), None))
                }
                _ => Ok(()),
            }),
            ..Host::default()
        }
    }
}

/// Lets the time of the next attempts come, however often they failed.
pub(super) fn wait_and_settle(fixture: &mut Fixture) {
    fixture.clock.advance(Duration::from_secs(30));
    fixture.settle();
}

fn is_waiting(fixture: &Fixture) -> bool {
    fixture.links.timers.is_set::<ReplayLagged>()
}

/// State of the history of a document as events show it.
fn history_of(fixture: &Fixture, name: &str) -> HistoryState {
    fixture
        .state
        .borrow()
        .document(&path(name))
        .unwrap()
        .history
}

#[test]
fn published_changes_are_recorded() {
    let mut fixture = started(&[("a.md", "# A")]);
    assert_eq!(fixture.history_changes(), ["a.md Node"]);
    for text in ["# B", "# C"] {
        fixture.directory.write("a.md", text);
        fixture.reconcile();
    }
    assert_eq!(fixture.history_changes(), ["a.md Node", "a.md Change"]);
    std::fs::remove_file(fixture.path("a.md")).unwrap();
    fixture.reconcile();
    assert_eq!(fixture.changes(), ["a.md Deleted"]);
    let recorded = rows(
        &fixture.directory,
        "SELECT kind, revision, source FROM changes ORDER BY seq",
    );
    assert_eq!(
        recorded,
        [
            "Created 1 InitialScan",
            "Modified 2 Reconcile",
            "Modified 3 Reconcile",
            "Deleted - Reconcile",
        ]
    );
}

/// D-06.
#[test]
fn looking_at_a_document_only_moves_its_last_observation() {
    let mut fixture = started(&[("a.md", "# A")]);
    fixture.changes();
    let query = "SELECT last_changed_at, last_observed_at FROM paths";
    let before = rows(&fixture.directory, query);
    fixture.clock.advance(Duration::from_secs(60));
    for _ in 0..3 {
        let request = DocumentViewRequest {
            path: path("a.md"),
            viewport: Viewport {
                start_line: 1,
                height: 10,
                width: 40,
            },
            version: None,
            source_position: None,
            source_span: None,
            theme_mode: None,
        };
        value::<DocumentViewPrimitive>(&fixture.ask::<DocumentViewPrimitive>(request));
    }
    let now = fixture.clock.now().unix_millis().unwrap();
    assert!(fixture.events_are_empty());
    // The time is written at the latest when the server ends.
    let directory = fixture.stop();
    let after = rows(&directory, query);
    let (changed_at, observed_at) = after[0].split_once(' ').unwrap();
    assert!(before[0].starts_with(changed_at));
    assert_eq!(observed_at, now.to_string());
    assert_eq!(changes(&directory), ["a.md Created"]);
}

/// D-19.
#[cfg(unix)]
#[test]
fn changes_between_two_runs_are_recorded_once() {
    use std::os::unix::fs::PermissionsExt;

    let fixture = started(&[
        ("same.md", "same"),
        ("changed.md", "one"),
        ("deleted.md", "x"),
        ("closed/deleted.md", "x"),
        ("excluded.md", "x"),
    ]);
    let directory = fixture.stop();
    let before = changes(&directory).len();
    directory.write("changed.md", "two");
    directory.write("new.md", "new");
    directory.write(".gitignore", ".mdctrl/\nexcluded.md\n");
    std::fs::remove_file(directory.path().join("deleted.md")).unwrap();
    std::fs::remove_file(directory.path().join("closed/deleted.md")).unwrap();
    let closed = directory.path().join("closed");
    let set_mode = |mode| {
        std::fs::set_permissions(&closed, std::fs::Permissions::from_mode(mode)).unwrap();
    };
    set_mode(0);
    if std::fs::read_dir(&closed).is_ok() {
        // A privileged user can read everything.
        return;
    }
    let mut fixture = restarted(directory);
    let mut published = fixture.changes();
    published.sort();
    set_mode(0o755);
    assert_eq!(
        published,
        [
            "changed.md Modified",
            "deleted.md Deleted",
            "new.md Created"
        ]
    );
    let mut recorded = changes(&fixture.directory).split_off(before);
    recorded.sort();
    assert_eq!(recorded, published);

    // Now the directory can be read, so the absence is proven.
    fixture.reconcile();
    assert_eq!(fixture.changes(), ["closed/deleted.md Deleted"]);
    fixture.reconcile();
    assert_eq!(fixture.changes(), [""; 0]);
    assert_eq!(
        changes(&fixture.directory).split_off(before + 3),
        ["closed/deleted.md Deleted"]
    );
    assert_eq!(
        rows(
            &fixture.directory,
            "SELECT current_state FROM paths WHERE path = 'excluded.md'"
        ),
        ["Present"]
    );
}

// Failures.

/// H-06 and H-07.
#[test]
fn reading_goes_on_while_nothing_can_be_recorded() {
    let faults = Faults::default();
    let directory = TempDir::new();
    init(&directory);
    directory.write("a.md", "# A");
    let mut fixture = restarted_with(directory, &faults);
    assert!(!fixture.is_history_behind());
    fixture.changes();
    faults.set(Step::Write, ffi::SQLITE_FULL);
    let mut times = Vec::new();
    for text in ["# B", "# C", "# D"] {
        fixture.directory.write("a.md", text);
        fixture.reconcile();
        let title = text.trim_start_matches("# ");
        assert_eq!(fixture.find("a.md").title.as_deref(), Some(title));
        assert_eq!(fixture.outline("a.md").unwrap().nodes.len(), 1);
        let events = fixture.events.take().into_iter();
        let mut changes = events.filter(|event| event.topic == document_domain::topics::CHANGED);
        let event: DocumentChangedEvent =
            codec::decode_value(&changes.next().unwrap().payload).unwrap();
        assert!(changes.next().is_none());
        assert_eq!(event.history_state, HistoryState::Lagged);
        assert!(fixture.is_history_behind());
        let state = fixture.state.borrow();
        let published = state.document(&path("a.md")).unwrap();
        times.push(published.changed_at.unix_millis().unwrap());
    }
    faults.repair();
    wait_and_settle(&mut fixture);
    assert!(!fixture.is_history_behind() && !is_waiting(&fixture));
    assert_eq!(history_of(&fixture, "a.md"), HistoryState::Synced);
    let expected: Vec<_> = times.iter().map(|at| format!("Modified {at}")).collect();
    let recorded = rows(
        &fixture.directory,
        "SELECT kind, observed_at FROM changes WHERE seq > 1 ORDER BY seq",
    );
    assert_eq!(recorded, expected);
    // The document was announced when it changed.
    let events = fixture.events.take();
    let topics: Vec<_> = events.iter().map(|event| event.topic.as_ref()).collect();
    assert_eq!(topics, ["history.changed"; 3]);
}

/// H-09.
#[test]
fn a_run_that_ends_behind_leaves_only_the_last_state_to_the_next_one() {
    let faults = Faults::default();
    let directory = TempDir::new();
    init(&directory);
    directory.write("a.md", "# A");
    let mut fixture = restarted_with(directory, &faults);
    faults.set(Step::Begin, ffi::SQLITE_IOERR);
    for text in ["# B", "# C"] {
        fixture.directory.write("a.md", text);
        fixture.reconcile();
    }
    let directory = fixture.stop();
    assert_eq!(changes(&directory), ["a.md Created"]);
    let mut fixture = restarted(directory);
    assert_eq!(fixture.changes(), ["a.md Modified"]);
    assert!(!fixture.is_history_behind());
    assert_eq!(
        rows(
            &fixture.directory,
            "SELECT path, kind, source, launch_seq FROM changes ORDER BY seq"
        ),
        ["a.md Created InitialScan 1", "a.md Modified InitialScan 2"]
    );
}

/// H-10, seen from outside.
#[test]
fn a_damaged_history_does_not_concern_readers() {
    let directory = started(&[("a.md", "# A")]).stop();
    directory.write(DATABASE, "damaged");
    let mut fixture = restarted(directory);
    assert_eq!(fixture.find("a.md").title.as_deref(), Some("A"));
    assert!(!fixture.is_history_behind());
    assert_eq!(changes(&fixture.directory), ["a.md Created"]);
}

/// H-16.
#[test]
fn changes_before_the_database_is_there_are_recorded_later() {
    let faults = Faults::new(Step::Open, ffi::SQLITE_CANTOPEN);
    let directory = TempDir::new();
    init(&directory);
    directory.write("a.md", "# A");
    let mut fixture = restarted_with(directory, &faults);
    assert!(fixture.is_history_behind());
    // Nobody can tell whether the document is new.
    assert_eq!(fixture.changes(), [""; 0]);
    for text in ["# B", "# C"] {
        fixture.directory.write("a.md", text);
        fixture.reconcile();
        assert_eq!(fixture.changes(), ["a.md Modified"]);
    }
    faults.repair();
    wait_and_settle(&mut fixture);
    assert!(!fixture.is_history_behind());
    assert_eq!(
        fixture.history_changes(),
        ["a.md Node", "a.md Node", "a.md Change"]
    );
    assert_eq!(
        rows(
            &fixture.directory,
            "SELECT input_key, kind FROM applied_inputs ORDER BY input_key"
        ),
        ["1-1 Created", "1-2 Modified", "1-3 Modified"]
    );
}

/// H-17.
#[test]
fn a_replaced_database_gets_the_state_of_every_document() {
    let faults = Faults::default();
    let directory = TempDir::new();
    init(&directory);
    for name in ["a.md", "b.md", "c.md"] {
        directory.write(name, "one");
    }
    let mut fixture = restarted_with(directory, &faults);
    let era = "SELECT value FROM history_meta WHERE key = 'id_era'";
    let before = rows(&fixture.directory, era);
    std::fs::remove_file(fixture.path("c.md")).unwrap();
    fixture.reconcile();
    // The first one may have been recorded, the second one waits.
    faults.set(Step::Committed, ffi::SQLITE_CORRUPT);
    fixture.directory.write("a.md", "two");
    fixture.reconcile();
    faults.set(Step::Open, ffi::SQLITE_CANTOPEN);
    fixture.directory.write("a.md", "three");
    fixture.reconcile();
    assert!(fixture.is_history_behind());
    fixture.changes();
    faults.repair();
    wait_and_settle(&mut fixture);
    assert!(!fixture.is_history_behind() && !is_waiting(&fixture));
    assert_eq!(fixture.changes(), [""; 0]);
    assert_ne!(rows(&fixture.directory, era), before);
    let mut recorded = changes(&fixture.directory);
    assert_eq!(recorded[..2], ["a.md Created", "a.md Modified"]);
    recorded[2..].sort();
    assert_eq!(recorded[2..], ["b.md Created", "c.md Deleted"]);
    for name in ["a.md", "b.md", "c.md"] {
        assert_eq!(history_of(&fixture, name), HistoryState::Synced);
    }
    let names = std::fs::read_dir(fixture.path(".mdctrl/history")).unwrap();
    let mut names = names.map(|entry| entry.unwrap().file_name().into_string().unwrap());
    assert!(names.any(|name| name.starts_with("history.db.corrupt-")));
}

/// H-18.
#[cfg(unix)]
#[test]
fn deletions_between_two_runs_are_found_when_the_database_is_back() {
    use std::os::unix::fs::PermissionsExt;

    use super::workspace_tests::{Gate, gated};

    for is_early in [false, true] {
        let directory = started(&[
            ("kept.md", "x"),
            ("deleted.md", "x"),
            ("closed/deleted.md", "x"),
            ("excluded.md", "x"),
        ])
        .stop();
        let before = changes(&directory).len();
        directory.write(".gitignore", ".mdctrl/\nexcluded.md\n");
        std::fs::remove_file(directory.path().join("deleted.md")).unwrap();
        std::fs::remove_file(directory.path().join("closed/deleted.md")).unwrap();
        let closed = directory.path().join("closed");
        let set_mode = |mode| {
            std::fs::set_permissions(&closed, std::fs::Permissions::from_mode(mode)).unwrap();
        };
        set_mode(0);
        if std::fs::read_dir(&closed).is_ok() {
            // A privileged user can read everything.
            return;
        }
        let faults = Faults::new(Step::Open, ffi::SQLITE_CANTOPEN);
        let gate = Arc::new(Gate::default());
        let host = Host {
            fs: gated(&gate),
            ..faults.host()
        };
        let mut fixture = if is_early {
            gate.set(Some("mdctrl-scan"));
            let mut fixture = Fixture::start_with(directory, host);
            faults.repair();
            fixture.clock.advance(Duration::from_secs(1));
            fixture.run_until(|state| state.is_reconciling());
            assert!(fixture.state.borrow().is_scanning());
            gate.set(None);
            fixture
        } else {
            let mut fixture = Fixture::start_with(directory, host);
            fixture.settle();
            faults.repair();
            fixture
        };
        assert!(fixture.is_history_behind());
        wait_and_settle(&mut fixture);
        let after = fixture.is_history_behind();
        let recorded = changes(&fixture.directory).split_off(before);
        set_mode(0o755);
        assert!(!after);
        assert_eq!(recorded, ["deleted.md Deleted"]);
        // The time of the proof, not the one of the deletion, which nobody knows.
        let at = rows(
            &fixture.directory,
            "SELECT observed_at FROM changes ORDER BY seq DESC LIMIT 1",
        );
        let state = fixture.state.borrow();
        let published = state.document(&path("deleted.md")).unwrap();
        assert_eq!(
            at,
            [published.changed_at.unix_millis().unwrap().to_string()]
        );
        drop(state);

        fixture.reconcile();
        let expected = ["deleted.md Deleted", "closed/deleted.md Deleted"];
        assert_eq!(changes(&fixture.directory).split_off(before), expected);
        let fixture = restarted(fixture.stop());
        assert_eq!(changes(&fixture.directory).split_off(before), expected);
    }
}

/// H-19. New content arrives while the workspace is compared, and the end of its transaction is
/// not known.
#[test]
fn a_change_during_the_comparison_is_recorded_once() {
    let faults = Faults::new(Step::Open, ffi::SQLITE_CANTOPEN);
    let directory = TempDir::new();
    init(&directory);
    directory.write("a.md", "one");
    let mut fixture = restarted_with(directory, &faults);
    faults.repair();
    fixture.clock.advance(Duration::from_secs(30));
    fixture.run_until(|state| state.is_reconciling());
    faults.set(Step::Committed, ffi::SQLITE_IOERR);
    fixture.directory.write("a.md", "two");
    fixture.links.follow_ups.push(Reconcile);
    fixture.settle();
    assert!(fixture.is_history_behind());
    assert_eq!(history_of(&fixture, "a.md"), HistoryState::Lagged);
    faults.repair();
    wait_and_settle(&mut fixture);
    assert!(!fixture.is_history_behind());
    assert_eq!(history_of(&fixture, "a.md"), HistoryState::Synced);
    assert_eq!(
        rows(
            &fixture.directory,
            "SELECT kind, size, input_key FROM changes JOIN applied_inputs USING (kind)
             ORDER BY seq"
        ),
        ["Created 3 1-1", "Modified 3 1-2"]
    );
}

/// H-20.
#[test]
fn an_empty_queue_is_retried_as_well() {
    let directory = started(&[("a.md", "# A")]).stop();
    std::fs::remove_file(directory.path().join("a.md")).unwrap();
    let faults = Faults::new(Step::Open, ffi::SQLITE_CANTOPEN);
    let mut fixture = restarted_with(directory, &faults);
    let next = |fixture: &Fixture| {
        let next = fixture.links.timers.next();
        next.map(|at| at - fixture.clock.instant())
    };
    // Ending the merge window took some of the first second.
    let rest = Duration::from_millis(750);
    assert_eq!(next(&fixture), Some(rest));
    fixture.clock.advance(rest);
    fixture.run_until(|_| true);
    assert_eq!(next(&fixture), Some(Duration::from_secs(2)));
    assert!(fixture.is_history_behind());
    faults.repair();
    fixture.clock.advance(Duration::from_secs(2));
    fixture.run_until(|state| state.is_reconciling());
    assert!(fixture.is_history_behind());
    // The round lasts until a scan has found out what became of the document.
    fixture.run_until(|state| state.is_scanning());
    assert!(fixture.state.borrow().is_reconciling());
    fixture.settle();
    assert!(!fixture.is_history_behind() && !is_waiting(&fixture));
    let expected = ["a.md Created", "a.md Deleted"];
    assert_eq!(changes(&fixture.directory), expected);
    let fixture = restarted(fixture.stop());
    assert_eq!(changes(&fixture.directory), expected);
}

/// H-14.
#[test]
fn a_comparison_makes_up_for_observations_that_were_not_kept() {
    const COUNT: usize = 4_200;
    let faults = Faults::default();
    let directory = TempDir::new();
    init(&directory);
    let name = |number: usize| format!("{number:04}.md");
    for number in 0..COUNT {
        std::fs::write(directory.path().join(name(number)), "one").unwrap();
    }
    faults.set(Step::Begin, ffi::SQLITE_FULL);
    let mut fixture = restarted_with(directory, &faults);
    assert!(fixture.is_history_behind());
    // Among the last ones are those that did not fit.
    let changed: Vec<_> = (COUNT - 3..COUNT).map(name).collect();
    for text in ["second", "third"] {
        for name in &changed {
            fixture.directory.write(name, text);
        }
        fixture.reconcile();
    }
    assert_eq!(fixture.changes().len(), 6);
    faults.repair();
    fixture.clock.advance(Duration::from_secs(30));
    fixture.run_until(|state| state.is_reconciling());
    assert!(fixture.is_history_behind());
    fixture.directory.write("0000.md", "during");
    fixture.links.follow_ups.push(Reconcile);
    fixture.settle();
    assert!(!fixture.is_history_behind() && !is_waiting(&fixture));
    // Published once, when it changed.
    assert_eq!(fixture.changes(), ["0000.md Modified"]);
    let state = fixture.state.borrow();
    for number in 0..COUNT {
        let published = state.document(&path(&name(number))).unwrap();
        assert_eq!(published.history, HistoryState::Synced, "{number}");
    }
    let stored = rows(
        &fixture.directory,
        "SELECT path, fingerprint FROM paths ORDER BY path",
    );
    let published: Vec<_> = (0..COUNT)
        .map(|number| {
            let name = name(number);
            let published = state.document(&path(&name)).unwrap();
            let version = published.document.version().unwrap();
            format!("{name} {}", version.fingerprint.as_str())
        })
        .collect();
    assert_eq!(stored, published);
    // Every document has the changes that were kept, and nothing else.
    let recorded = rows(
        &fixture.directory,
        "SELECT path, COUNT(*) FROM changes GROUP BY path HAVING COUNT(*) > 1",
    );
    assert_eq!(recorded[0], "0000.md 2");
}
