//! Documents and their history together, with the real services and a real database.

use std::time::Duration;

use mdctrl_protocol::Viewport;
use mdctrl_protocol::domain::document::{DocumentViewPrimitive, DocumentViewRequest};
use rusqlite::Connection;

use super::workspace_tests::{Fixture, init, path, value};
use crate::util::Clock;
use crate::util::testing::TempDir;

const DATABASE: &str = ".mdctrl/history/history.db";

/// Values of all rows, separated by spaces.
fn rows(directory: &TempDir, query: &str) -> Vec<String> {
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
fn changes(directory: &TempDir) -> Vec<String> {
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
    let mut fixture = Fixture::start(directory);
    fixture.settle();
    fixture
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
