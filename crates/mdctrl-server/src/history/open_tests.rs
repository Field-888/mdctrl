use std::fs;
use std::sync::atomic::{AtomicUsize, Ordering};

use rusqlite::types::Value;

use super::*;
use crate::history::testing::{TestPlace, dump, place, present};
use crate::history::writer::Writer;
use crate::util::ManualClock;
use crate::util::testing::{TempDir, TestChild, child_task};
use crate::workspace::testing::{Access, HookedFs};

fn meta_of(place: &TestPlace, key: &str) -> Option<String> {
    let connection = Connection::open(place.file("history.db")).unwrap();
    read_meta(&connection, key).unwrap()
}

/// Database with one recorded document.
fn recorded() -> TestPlace {
    let place = TestPlace::new();
    let mut writer = place.writer();
    writer.write(&[present(1, "a.md", "A", 1_000)]).unwrap();
    writer.close().unwrap();
    place
}

fn corrupted(place: &TestPlace) -> Vec<String> {
    let names = place.names().into_iter();
    names.filter(|name| name.starts_with(CORRUPT)).collect()
}

/// H-01.
#[test]
fn a_new_database_is_complete_and_keeps_its_era() {
    let place = TestPlace::new();
    let (mut connection, first, known) = place.open();
    assert!(known.is_empty());
    assert_eq!(first.launch_seq, 1);
    assert!(is_era(&first.id_era) && first.id_era.starts_with("1000"));
    let pragma = |connection: &Connection, name: &str| -> Value {
        connection
            .pragma_query_value(None, name, |row| row.get(0))
            .unwrap()
    };
    assert_eq!(pragma(&connection, "user_version"), Value::Integer(1));
    assert_eq!(pragma(&connection, "foreign_keys"), Value::Integer(1));
    assert_eq!(pragma(&connection, "synchronous"), Value::Integer(2));
    assert_eq!(read_meta(&connection, meta::RESTORED_FROM).unwrap(), None);
    connection
        .execute(
            "INSERT INTO applied_inputs (input_key, kind, applied_at) VALUES ('1-1', 'None', 0)",
            [],
        )
        .unwrap();
    // A reconnect in the same run.
    let before = dump(&connection);
    assert_eq!(
        bind(&mut connection, Some(&first)).unwrap(),
        (first.clone(), false)
    );
    connection.close().unwrap();
    let mut connection = open(&place.place, None).unwrap();
    assert_eq!(
        bind(&mut connection, Some(&first)).unwrap(),
        (first.clone(), false)
    );
    assert_eq!(dump(&connection), before);
    connection.close().unwrap();
    // The next run.
    let (connection, second, _) = place.open();
    assert_eq!(
        (&second.id_era, second.launch_seq),
        (&first.id_era, first.launch_seq + 1)
    );
    assert!(dump(&connection)["applied_inputs"].is_empty());
    connection.close().unwrap();
    assert_eq!(place.names(), [ACTIVE]);
}

#[test]
fn known_paths_are_the_last_recorded_states() {
    let place = TestPlace::new();
    let mut writer = place.writer();
    let state = |seq, path, state| crate::history::testing::input(seq, path, state, "", 5);
    writer
        .write(&[
            present(1, "a.md", "A", 1),
            present(2, "b.md", "B", 2),
            state(3, "b.md", DocumentState::Deleted),
            state(4, "c.md", DocumentState::Unknown),
        ])
        .unwrap();
    writer.close().unwrap();
    let connection = Connection::open(place.file(ACTIVE)).unwrap();
    connection
        .execute(
            "INSERT INTO paths
               (path, first_seen_at, last_observed_at, last_changed_at, current_state)
             VALUES ('../x.md', 0, 0, 0, 'Present')",
            [],
        )
        .unwrap();
    connection.close().unwrap();
    let (_, _, known) = place.open();
    let known: Vec<_> = known
        .iter()
        .map(|known| {
            (
                known.path.as_str(),
                known.state,
                known.fingerprint.is_some(),
            )
        })
        .collect();
    // The invalid path is left out.
    assert_eq!(
        known,
        [
            ("a.md", DocumentState::Present, true),
            ("b.md", DocumentState::Deleted, true),
            ("c.md", DocumentState::Unknown, false),
        ]
    );
}

type Damage = fn(&mut Vec<u8>);

/// H-10.
#[test]
fn a_damaged_database_is_kept_and_replaced() {
    let damages: [(&str, Damage); 5] = [
        ("truncated", |bytes| bytes.truncate(bytes.len() / 2)),
        ("overwritten", |bytes| {
            for (index, byte) in bytes.iter_mut().enumerate().skip(4096) {
                *byte = u8::try_from(index * 31 % 251).unwrap();
            }
        }),
        ("empty", Vec::clear),
        ("text", |bytes| *bytes = b"not a database".repeat(100)),
        ("header", |bytes| bytes[..16].fill(0)),
    ];
    for (name, damage) in damages {
        let place = recorded();
        let era = meta_of(&place, meta::ID_ERA);
        let mut bytes = fs::read(place.file(ACTIVE)).unwrap();
        damage(&mut bytes);
        fs::write(place.file(ACTIVE), &bytes).unwrap();
        fs::write(place.file("history.db-journal"), b"").unwrap();
        let (connection, binding, known) = place.open();
        assert!(known.is_empty(), "{name}");
        assert_eq!(binding.launch_seq, 1, "{name}");
        connection.close().unwrap();
        assert_eq!(meta_of(&place, meta::RESTORED_FROM).unwrap(), "new");
        assert_ne!(meta_of(&place, meta::ID_ERA), era, "{name}");
        let kept = corrupted(&place);
        assert_eq!(
            kept,
            [format!("{CORRUPT}1000"), format!("{CORRUPT}1000-journal")],
            "{name}"
        );
        assert_eq!(fs::read(place.file(&kept[0])).unwrap(), bytes, "{name}");
    }
}

/// Two damaged databases at the same time of the clock.
#[test]
fn a_kept_database_is_never_overwritten() {
    let place = recorded();
    for text in ["one", "two"] {
        fs::write(place.file(ACTIVE), text).unwrap();
        drop(place.open());
    }
    let kept = corrupted(&place);
    assert_eq!(kept, [format!("{CORRUPT}1000"), format!("{CORRUPT}1001")]);
    assert_eq!(fs::read(place.file(&kept[0])).unwrap(), b"one");
    assert_eq!(fs::read(place.file(&kept[1])).unwrap(), b"two");
}

#[test]
fn incomplete_databases_are_damaged() {
    let changes = [
        "DROP TABLE applied_inputs",
        "ALTER TABLE changes RENAME COLUMN source TO origin",
        "UPDATE history_meta SET value = CAST(x'FF' AS TEXT) WHERE key = 'id_era'",
        "PRAGMA user_version = 0",
        "PRAGMA user_version = -1",
        "DELETE FROM history_meta WHERE key = 'workspace_id'",
        "DELETE FROM history_meta WHERE key = 'id_era'",
        "UPDATE history_meta SET value = '../x' WHERE key = 'id_era'",
        "UPDATE history_meta SET value = 'x' WHERE key = 'launch_seq'",
        "UPDATE history_meta SET value = '-4' WHERE key = 'launch_seq'",
    ];
    for change in changes {
        let place = recorded();
        let connection = Connection::open(place.file(ACTIVE)).unwrap();
        connection.execute_batch(change).unwrap();
        connection.close().unwrap();
        let (_, binding, _) = place.open();
        assert_eq!(binding.launch_seq, 1, "{change}");
        assert_eq!(corrupted(&place).len(), 1, "{change}");
    }
}

/// H-12, and a database of another workspace.
#[test]
fn a_database_that_is_not_ours_stays_untouched() {
    let changes = [
        "PRAGMA user_version = 2",
        "PRAGMA user_version = 2; DROP TABLE applied_inputs",
        "UPDATE history_meta SET value = 'ws-2' WHERE key = 'workspace_id'",
    ];
    for change in changes {
        let place = recorded();
        let connection = Connection::open(place.file(ACTIVE)).unwrap();
        connection.execute_batch(change).unwrap();
        connection.close().unwrap();
        let before = fs::read(place.file(ACTIVE)).unwrap();
        let Err(report) = place.place.open() else {
            panic!("{change}: opened");
        };
        assert_eq!(report.primary().code().as_ref(), "workspace.state_invalid");
        assert_eq!(fs::read(place.file(ACTIVE)).unwrap(), before, "{change}");
        assert_eq!(place.names(), [ACTIVE], "{change}");
    }
}

#[test]
fn several_databases_that_wait_need_a_decision() {
    let place = recorded();
    for name in ["history.db.ready-1", "history.db.ready-2"] {
        fs::copy(place.file(ACTIVE), place.file(name)).unwrap();
    }
    let before = place.names();
    assert!(place.place.open().is_err());
    assert_eq!(place.names(), before);
}

/// H-11. The process ends before or after every rename.
#[test]
fn an_interrupted_installation_is_finished() {
    // Without a database and with a damaged one. One rename more is needed then.
    for (is_damaged, renames) in [(false, 2), (true, 3)] {
        for step in 0..renames * 2 {
            let place = TestPlace::new();
            if is_damaged {
                fs::write(place.file(ACTIVE), b"damaged").unwrap();
            }
            let root = place.directory.path();
            let test = "history::open::tests::installs_until_it_is_interrupted";
            let mut child = TestChild::spawn(test, root, &step.to_string());
            assert!(!child.process.wait().unwrap().success(), "{step}");
            let (connection, binding, known) = place.open();
            assert_eq!((binding.launch_seq, known.len()), (1, 0));
            connection.close().unwrap();
            let kept = corrupted(&place);
            assert_eq!(kept.len(), usize::from(is_damaged), "{step}");
            for name in &kept {
                assert_eq!(fs::read(place.file(name)).unwrap(), b"damaged");
            }
            assert_eq!(place.names().len(), 1 + kept.len(), "{:?}", place.names());
        }
    }
}

/// Runs in a second process, which ends before or after one of the renames.
#[test]
fn installs_until_it_is_interrupted() {
    let Some((root, step)) = child_task() else {
        return;
    };
    let last: usize = step.parse().unwrap();
    let renames = AtomicUsize::new(0);
    let fs = HookedFs::shared(move |access, _| {
        let step = if access == Access::Change {
            Some(renames.fetch_add(1, Ordering::Relaxed) * 2)
        } else {
            // The first look at the files after a rename.
            (renames.load(Ordering::Relaxed) * 2).checked_sub(1)
        };
        if step == Some(last) {
            std::process::abort();
        }
        Ok(())
    });
    let host = Host {
        fs,
        clock: Arc::new(ManualClock::new(1_000)),
        ..Host::default()
    };
    let anchor = Anchor::without_lock(host.fs.as_ref(), &root).unwrap();
    let id = WorkspaceId::new("ws-1").unwrap();
    let _ = HistoryPlace::new(&host, &anchor, &id).open();
}

/// A complete new database that waits is installed, whatever the state of the active one is.
#[test]
fn a_waiting_database_replaces_the_active_one() {
    for damage in [None, Some(b"damaged")] {
        let place = recorded();
        fs::rename(place.file(ACTIVE), place.file("history.db.ready-7")).unwrap();
        let other = TestPlace::new();
        drop(other.open());
        fs::copy(other.file(ACTIVE), place.file(ACTIVE)).unwrap();
        if let Some(bytes) = damage {
            fs::write(place.file(ACTIVE), bytes).unwrap();
        }
        fs::write(place.file("history.db.prep-3"), b"rest").unwrap();
        let (_, _, known) = place.open();
        assert_eq!(known.len(), 1);
        assert_eq!(corrupted(&place), [format!("{CORRUPT}7")]);
        assert!(!place.file("history.db.prep-3").exists());
        assert!(!place.file("history.db.ready-7").exists());
    }
}

#[test]
fn a_damaged_waiting_database_does_not_replace_the_active_one() {
    let place = recorded();
    fs::write(place.file("history.db.ready-7"), b"damaged").unwrap();
    let (_, _, known) = place.open();
    assert_eq!(known.len(), 1);
    assert_eq!(corrupted(&place), [format!("{CORRUPT}7")]);
}

/// The server starts nevertheless, and nothing is moved.
#[test]
fn a_database_that_cannot_be_opened_is_only_unavailable() {
    let directory = TempDir::new();
    fs::create_dir_all(directory.path().join(".mdctrl/history")).unwrap();
    let full = Host {
        fs: HookedFs::shared(|access, _| match access {
            Access::Change => Err(io::ErrorKind::StorageFull.into()),
            _ => Ok(()),
        }),
        ..Host::default()
    };
    let database = place(&full, &directory, "ws-1").open().unwrap();
    assert!(matches!(database, HistoryDatabase::Unavailable));

    let place = TestPlace::new();
    fs::create_dir(place.file(ACTIVE)).unwrap();
    assert!(matches!(
        place.place.open().unwrap(),
        HistoryDatabase::Unavailable
    ));
    assert_eq!(place.names(), [ACTIVE]);
}

/// Another process holds the database for a moment only, so this is no damage.
#[test]
fn a_locked_database_is_only_unavailable() {
    let place = recorded();
    let other = Connection::open(place.file(ACTIVE)).unwrap();
    other
        .execute_batch("PRAGMA locking_mode = EXCLUSIVE; BEGIN EXCLUSIVE")
        .unwrap();
    assert!(matches!(
        place.place.open().unwrap(),
        HistoryDatabase::Unavailable
    ));
    other.close().unwrap();
    assert_eq!(place.open().2.len(), 1);
}

#[cfg(unix)]
#[test]
fn a_link_is_not_followed() {
    let place = recorded();
    let outside = TempDir::new();
    let target = outside.path().join("other.db");
    fs::rename(place.file(ACTIVE), &target).unwrap();
    std::os::unix::fs::symlink(&target, place.file(ACTIVE)).unwrap();
    let before = fs::read(&target).unwrap();
    assert!(matches!(
        place.place.open().unwrap(),
        HistoryDatabase::Unavailable
    ));
    assert_eq!(fs::read(&target).unwrap(), before);
}

/// Nothing that somebody else wrote into the file is executed.
#[test]
fn triggers_of_the_file_do_not_run() {
    let place = recorded();
    let connection = Connection::open(place.file(ACTIVE)).unwrap();
    connection
        .execute_batch("CREATE TRIGGER t AFTER INSERT ON changes BEGIN DELETE FROM changes; END")
        .unwrap();
    connection.close().unwrap();
    let (connection, binding, _) = place.open();
    let policy = crate::history::testing::POLICY;
    let mut writer = Writer::new(&place.place, connection, binding, policy);
    writer.write(&[present(1, "a.md", "B", 2_000)]).unwrap();
    writer.close().unwrap();
    assert_eq!(place.dump()["changes"].len(), 2);
}

#[test]
fn mounts_without_shared_memory_are_recognized() {
    let mounts = "\
/dev/sdc / ext4 rw 0 0
drives /mnt/e 9p rw 0 0
/dev/sdd /mnt/e/local ext4 rw 0 0
server:/x /net/my\\040files nfs4 rw 0 0
none /mnt/wsl tmpfs rw 0 0
sshfs /ssh fuse.sshfs rw 0 0
/dev/sde /over ext4 rw 0 0
//s/x /over cifs rw 0 0
";
    for (path, expected) in [
        ("/home/x", false),
        ("/mnt/e/work", true),
        ("/mnt/e", true),
        ("/mnt/east", false),
        ("/mnt/e/local/x", false),
        ("/net/my files/x", true),
        ("/ssh/x", true),
        ("/over/x", true),
    ] {
        assert_eq!(is_remote(mounts, Path::new(path)), expected, "{path}");
    }
    assert!(!is_remote("", Path::new("/x")));
}

/// A database that was used on a local disk is opened where shared memory does not work.
#[test]
fn a_write_ahead_log_is_ended_without_shared_memory() {
    let mut place = recorded();
    // Nobody can use shared memory now.
    fs::create_dir(place.file("history.db-shm")).unwrap();
    place.place.has_shared_memory = false;
    let (connection, _, known) = place.open();
    assert_eq!(known.len(), 1);
    fs::remove_dir(place.file("history.db-shm")).unwrap();
    let mode: String = connection
        .pragma_query_value(None, "journal_mode", |row| row.get(0))
        .unwrap();
    assert_eq!(mode, "delete");
    // Another program can look into it.
    assert_eq!(place.dump()["paths"].len(), 1);
}

/// Opening fails after the new database is in its place, so the caller asks again.
#[test]
fn a_database_is_replaced_once() {
    let place = recorded();
    let first = meta_of(&place, meta::ID_ERA);
    open(&place.place, first.as_deref()).unwrap();
    let second = meta_of(&place, meta::ID_ERA);
    assert_ne!(first, second);
    open(&place.place, first.as_deref()).unwrap();
    assert_eq!(meta_of(&place, meta::ID_ERA), second);
    assert_eq!(corrupted(&place), [format!("{CORRUPT}1000")]);
}

#[test]
fn a_text_that_is_not_valid_concerns_one_document_only() {
    let place = recorded();
    let connection = Connection::open(place.file(ACTIVE)).unwrap();
    connection
        .execute_batch("UPDATE paths SET fingerprint = CAST(x'FF' AS TEXT)")
        .unwrap();
    connection.close().unwrap();
    assert!(place.open().2.is_empty());
}
