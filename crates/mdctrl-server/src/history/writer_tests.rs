use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};

use mdctrl_core::HistoryIdSource;
use mdctrl_protocol::{ChangeId, HistoryNodeId};
use rusqlite::ffi;
use rusqlite::types::Value;

use super::*;
use crate::history::open::{bind, open};
use crate::history::testing::{Dump, POLICY, TestPlace, failure, input, present};
use crate::workspace::testing::source;

use DocumentState::{Deleted, Present, Unknown, Unreadable};
use HistoryNodeKind as Kind;

/// Kind and whether a node was made, for every answer.
fn results(acks: &[HistoryAck]) -> Vec<Option<(Kind, bool)>> {
    let results = acks.iter().map(|ack| match &ack.result {
        HistoryResult::Committed(change) => change
            .as_ref()
            .map(|change| (change.kind, change.is_new_node)),
        result => panic!("{result:?}"),
    });
    results.collect()
}

fn text(value: &str) -> Value {
    Value::Text(value.to_owned())
}

fn integers(row: &[Value], columns: &[usize]) -> Vec<Option<i64>> {
    let read = |index: &usize| match row[*index] {
        Value::Integer(value) => Some(value),
        Value::Null => None,
        ref value => panic!("{value:?}"),
    };
    columns.iter().map(read).collect()
}

/// H-02, and H-13 in the last part.
#[test]
fn observations_lead_to_the_documented_rows() {
    let place = TestPlace::new();
    let mut writer = place.writer();
    let steps = [
        // First seen.
        (Present, "A", 1_000, Some((Kind::Created, true))),
        // Seen again.
        (Present, "A", 1_010, None),
        // Two changes of one series.
        (Present, "B", 1_020, Some((Kind::Modified, true))),
        (Present, "A", 1_060, Some((Kind::Modified, false))),
        // Too late for the series.
        (Present, "B", 1_200, Some((Kind::Modified, true))),
        (Unreadable, "", 1_210, Some((Kind::Unreadable, true))),
        (Unreadable, "", 1_220, None),
        (Present, "B", 1_230, Some((Kind::Restored, true))),
        (Deleted, "", 1_240, Some((Kind::Deleted, true))),
        (Deleted, "", 1_250, None),
        (Present, "B", 1_260, Some((Kind::Restored, true))),
        (Unknown, "", 1_270, None),
        (Present, "B", 1_280, None),
    ];
    for (seq, (state, content, at, expected)) in (1..).zip(steps) {
        let input = input(seq, "a.md", state, content, at);
        let acks = writer.write(&[input]).unwrap();
        assert_eq!(results(&acks), [expected], "{seq}");
        let rows = place.dump();
        let [row] = &rows["paths"][..] else {
            panic!("expected one document");
        };
        assert_eq!(row[5], text(state.name()));
        let last_change = steps[..usize::try_from(seq).unwrap()]
            .iter()
            .rfind(|(_, _, _, expected)| expected.is_some());
        assert_eq!(
            integers(row, &[2, 3, 4]),
            [Some(1_000), Some(at), last_change.map(|(_, _, at, _)| *at)]
        );
        if state == Unknown {
            // The last readable version stays.
            let fingerprint = source("B").fingerprint;
            assert_eq!(row[7], text(fingerprint.as_str()));
            assert_eq!(integers(row, &[6]), [Some(7)]);
        }
    }
    let rows = place.dump();
    let kinds: Vec<_> = rows["nodes"].iter().map(|row| row[4].clone()).collect();
    let expected = [
        "Created",
        "Modified",
        "Modified",
        "Unreadable",
        "Restored",
        "Deleted",
        "Restored",
    ];
    assert_eq!(kinds, expected.map(text));
    // Start, end, last change and number of changes.
    let times: Vec<_> = rows["nodes"]
        .iter()
        .map(|row| integers(row, &[9, 10, 11, 12]))
        .collect();
    assert_eq!(times[0], [Some(1_000), None, Some(1_000), Some(1)]);
    assert_eq!(times[1][0], Some(1_020));
    assert_eq!(times[1][2..], [Some(1_060), Some(2)]);
    let parents: Vec<_> = rows["node_parents"]
        .iter()
        .map(|row| integers(row, &[0, 1, 2]))
        .collect();
    let expected: Vec<_> = (2..=7)
        .map(|node| [Some(node), Some(node - 1), Some(0)])
        .collect();
    assert_eq!(parents, expected);
    assert_eq!(rows["changes"].len(), 8);
    assert_eq!(rows["applied_inputs"].len(), steps.len());
}

/// Two documents never share a node, and their numbers go on without gaps.
#[test]
fn a_batch_records_several_documents() {
    let place = TestPlace::new();
    let mut writer = place.writer();
    let batch = [
        present(1, "a.md", "A", 1_000),
        present(2, "中文.md", "B", 1_001),
        present(3, "a.md", "C", 1_002),
    ];
    let acks = writer.write(&batch).unwrap();
    assert_eq!(
        results(&acks),
        [
            Some((Kind::Created, true)),
            Some((Kind::Created, true)),
            Some((Kind::Modified, true)),
        ]
    );
    let rows = place.dump();
    let era = &writer.binding.id_era;
    let ids: Vec<_> = rows["nodes"].iter().map(|row| row[1].clone()).collect();
    let expected = [1, 2, 3].map(|number| text(&format!("hn{era}-{number}")));
    assert_eq!(ids, expected);
    let keys: Vec<_> = rows["applied_inputs"]
        .iter()
        .map(|row| row[0].clone())
        .collect();
    assert_eq!(keys, ["1-1", "1-2", "1-3"].map(text));
}

/// The state after a restart is the one before it, and the next run counts its versions anew.
#[test]
fn a_later_run_continues_the_history() {
    let place = TestPlace::new();
    let mut writer = place.writer();
    writer
        .write(&[
            present(1, "a.md", "A", 1_000),
            present(2, "a.md", "B", 1_010),
        ])
        .unwrap();
    writer.close().unwrap();
    let mut writer = place.writer();
    let acks = writer
        .write(&[
            present(1, "a.md", "B", 1_020),
            present(2, "a.md", "C", 1_030),
            input(3, "a.md", Unreadable, "", 1_040),
        ])
        .unwrap();
    assert_eq!(
        results(&acks),
        [
            None,
            // The series goes on, because only the times count.
            Some((Kind::Modified, false)),
            Some((Kind::Unreadable, true)),
        ]
    );
    let rows = place.dump();
    // Revision and launch of the last readable version.
    assert_eq!(integers(&rows["paths"][0], &[8, 9]), [Some(2), Some(2)]);
    let versions: Vec<_> = rows["changes"]
        .iter()
        .map(|row| integers(row, &[7, 8]))
        .collect();
    assert_eq!(
        versions,
        [
            [Some(1), Some(1)],
            [Some(2), Some(1)],
            [Some(2), Some(2)],
            [None, None],
        ]
    );
}

/// Reproducible numbers. Quality does not matter here.
struct Random(u64);

impl Random {
    fn below(&mut self, limit: u64) -> u64 {
        self.0 = self
            .0
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1);
        (self.0 >> 33) % limit
    }
}

/// H-03. Rebuilding the history before every step changes nothing.
#[test]
fn a_rebuilt_history_continues_like_the_original() {
    // One database for all sequences, each with a document of its own.
    let (kept, rebuilt) = (TestPlace::new(), TestPlace::new());
    let (mut left, mut right) = (kept.writer(), rebuilt.writer());
    let mut random = Random(7);
    let sequences: Vec<Vec<_>> = (0..1_000)
        .map(|number| {
            let path = format!("{number}.md");
            let mut at = 1_000;
            let length = 1 + random.below(12);
            (0..length)
                .map(|step| {
                    // The clock also goes back.
                    at += i64::try_from(random.below(160)).unwrap() - 20;
                    let seq = number * 100 + step;
                    let content = ["A", "B", "C"][usize::try_from(random.below(3)).unwrap()];
                    let state = match random.below(8) {
                        0 => Unreadable,
                        1 => Deleted,
                        2 => Unknown,
                        _ => Present,
                    };
                    input(seq, &path, state, content, at)
                })
                .collect()
        })
        .collect();
    for step in 0..12 {
        // Another document in between, so that a transaction has several.
        let batch: Vec<_> = sequences
            .iter()
            .filter_map(|sequence| sequence.get(step).cloned())
            .collect();
        for batch in batch.chunks(200) {
            let expected = left.write(batch).unwrap();
            right.histories = Histories::default();
            let found = right.write(batch).unwrap();
            assert_eq!(results(&found), results(&expected));
        }
    }
    let without_ids = |rows: Dump, era: &str| {
        let rows = format!("{rows:?}");
        rows.replace(era, "era")
    };
    assert_eq!(
        without_ids(rebuilt.dump(), &right.binding.id_era),
        without_ids(kept.dump(), &left.binding.id_era)
    );
}

/// H-04. The database contains all of a transaction or nothing, wherever it fails.
#[test]
fn a_failed_transaction_leaves_nothing() {
    let place = TestPlace::new();
    let mut writer = place.writer();
    writer.write(&[present(1, "a.md", "A", 1_000)]).unwrap();
    let before = place.dump();
    let batch = [
        present(2, "a.md", "B", 1_010),
        present(3, "b.md", "B", 1_011),
        present(4, "a.md", "C", 1_012),
    ];
    let steps = Arc::new(AtomicU32::new(0));
    let mut fail_at = 0;
    loop {
        steps.store(0, Ordering::Relaxed);
        let count = Arc::clone(&steps);
        place.on_step(move |_| {
            if count.fetch_add(1, Ordering::Relaxed) == fail_at {
                return Err(failure(ffi::SQLITE_IOERR));
            }
            Ok(())
        });
        let result = writer.write(&batch);
        if steps.load(Ordering::Relaxed) <= fail_at {
            break;
        }
        // Reported by the end of the transaction, after it took effect.
        if place.dump() != before {
            let failure = result.unwrap_err();
            assert!(failure.is_uncertain);
            break;
        }
        let failure = result.unwrap_err();
        assert_eq!(failure.remedy, Remedy::Reopen);
        assert!(writer.histories.entries.is_empty(), "{fail_at}");
        fail_at += 1;
    }
    // Begin, the rows of three observations and the end.
    assert!(fail_at > 15, "{fail_at}");
    place.on_step(|_| Ok(()));
    // Repeating it is recognized by the keys.
    let acks = writer.write(&batch).unwrap();
    assert_eq!(
        results(&acks),
        [
            Some((Kind::Modified, true)),
            Some((Kind::Created, true)),
            Some((Kind::Modified, false)),
        ]
    );
    assert_eq!(place.dump()["changes"].len(), 4);
}

/// H-05. The end of the transaction fails, and nobody knows whether it took effect.
#[test]
fn an_uncertain_transaction_is_looked_up_before_it_is_repeated() {
    for step in [Step::Commit, Step::Committed] {
        for reconnects in [1, 3] {
            let place = TestPlace::new();
            let mut writer = place.writer();
            let binding = writer.binding.clone();
            place.on_step(move |found| {
                if found == step {
                    return Err(failure(ffi::SQLITE_IOERR_FSYNC));
                }
                Ok(())
            });
            let batch = [
                present(7, "a.md", "A", 1_000),
                present(8, "a.md", "A", 1_001),
                present(9, "b.md", "B", 1_002),
            ];
            let failure = writer.write(&batch).unwrap_err();
            assert!(failure.is_uncertain);
            place.on_step(|_| Ok(()));
            for _ in 0..reconnects {
                writer.close().unwrap();
                let mut connection = open(&place.place, None).unwrap();
                let (found, is_new) = bind(&mut connection, Some(&binding)).unwrap();
                assert_eq!((&found, is_new), (&binding, false));
                writer = Writer::new(&place.place, connection, found, POLICY);
            }
            let verified = writer.verify(&batch).unwrap();
            assert_eq!(verified.is_some(), step == Step::Committed);
            let acks = match verified {
                Some(acks) => acks,
                None => writer.write(&batch).unwrap(),
            };
            let created = Some((Kind::Created, true));
            assert_eq!(results(&acks), [created, None, created]);
            let rows = place.dump();
            assert_eq!(rows["changes"].len(), 2);
            let keys: Vec<_> = rows["applied_inputs"]
                .iter()
                .map(|row| row[0].clone())
                .collect();
            assert_eq!(keys, ["1-7", "1-8", "1-9"].map(text));
        }
    }
}

/// One transaction cannot have been recorded in part.
#[test]
fn a_partly_recorded_transaction_is_damage() {
    let place = TestPlace::new();
    let mut writer = place.writer();
    let batch = [
        present(1, "a.md", "A", 1_000),
        present(2, "b.md", "B", 1_001),
    ];
    writer.write(&batch[..1]).unwrap();
    let failure = writer.verify(&batch).unwrap_err();
    assert_eq!(failure.remedy, Remedy::Replace);
}

/// The rows of one document contradict each other. The others go on.
#[test]
fn a_contradictory_document_is_not_continued() {
    let changes = [
        "UPDATE paths SET current_state = 'Deleted' WHERE path = 'a.md'",
        "UPDATE paths SET current_node = NULL WHERE path = 'a.md'",
        "UPDATE changes SET kind = 'Merged' WHERE seq = 2",
        "UPDATE nodes SET id = '' WHERE seq = 1",
        "UPDATE changes SET fingerprint = '' WHERE seq = 1",
        "UPDATE changes SET size = -1 WHERE seq = 1",
        // Not UTF-8.
        "UPDATE changes SET fingerprint = CAST(x'FF' AS TEXT) WHERE seq = 1",
        "UPDATE paths SET fingerprint = CAST(x'FF' AS TEXT) WHERE path = 'a.md'",
        "DELETE FROM changes WHERE seq = 1",
        "UPDATE changes SET observed_at = 9223372036854775807 WHERE seq = 1",
    ];
    for change in changes {
        let place = TestPlace::new();
        let mut writer = place.writer();
        writer
            .write(&[
                present(1, "a.md", "A", 1_000),
                present(2, "a.md", "B", 1_010),
            ])
            .unwrap();
        writer.connection.execute_batch(change).unwrap();
        writer.histories = Histories::default();
        let acks = writer
            .write(&[
                present(3, "a.md", "C", 1_020),
                present(4, "b.md", "B", 1_021),
                present(5, "a.md", "D", 1_022),
            ])
            .unwrap();
        let refused: Vec<_> = acks
            .iter()
            .map(|ack| ack.result == HistoryResult::Refused)
            .collect();
        assert_eq!(refused, [true, false, true], "{change}");
    }
}

/// Times are never cut off or replaced.
#[test]
fn an_observation_that_does_not_fit_is_named() {
    let place = TestPlace::new();
    let mut writer = place.writer();
    let mut large = present(1, "a.md", "A", 1_000);
    large.size = Some(mdctrl_protocol::ByteSize(u64::MAX));
    let failure = writer.write(&[large]).unwrap_err();
    assert_eq!(failure.remedy, Remedy::Discard);
    assert!(!failure.is_uncertain);
    assert!(place.dump()["paths"].is_empty());
}

#[test]
fn touches_change_one_time_only() {
    let place = TestPlace::new();
    let mut writer = place.writer();
    writer.write(&[present(1, "a.md", "A", 1_000)]).unwrap();
    let mut expected = place.dump();
    let at = Timestamp::from_unix_millis(5_000).unwrap();
    let touches = ["a.md", "unknown.md"].map(|path| (DocumentPath::new(path).unwrap(), at.clone()));
    writer.touch(&touches.into_iter().collect()).unwrap();
    expected.get_mut("paths").unwrap()[0][3] = Value::Integer(5_000);
    assert_eq!(place.dump(), expected);
}

#[test]
fn only_the_last_histories_stay_in_memory() {
    let mut histories = Histories::default();
    let path = |number| DocumentPath::new(format!("{number}.md")).unwrap();
    for number in 0..MAX_HISTORIES {
        histories.put(&path(number), History::new());
    }
    // Used again, so the second one is the oldest.
    let first = histories.take(&path(0)).unwrap();
    histories.put(&path(0), first);
    histories.put(&path(MAX_HISTORIES), History::new());
    assert_eq!(histories.entries.len(), MAX_HISTORIES);
    assert!(histories.take(&path(1)).is_none());
    assert!(histories.take(&path(0)).is_some());
}

/// Identifiers in the order of their use.
#[derive(Default)]
struct Counter(u32);

impl HistoryIdSource for Counter {
    fn next_node_id(&mut self) -> HistoryNodeId {
        self.0 += 1;
        HistoryNodeId::new(format!("n-{}", self.0)).unwrap()
    }
    fn next_change_id(&mut self) -> ChangeId {
        self.0 += 1;
        ChangeId::new(format!("c-{}", self.0)).unwrap()
    }
}

/// H-15.
#[test]
fn both_ways_to_make_an_empty_history_are_equal() {
    let mut histories = [History::new(), History::default()];
    let mut ids = [Counter::default(), Counter::default()];
    let context = ObservationContext {
        series: &POLICY,
        provenance_id: None,
    };
    let states = [Present, Unreadable, Present, Unknown, Deleted, Present];
    for history in &histories {
        assert_eq!(history.trees().count(), 0);
    }
    for (seq, state) in (1..).zip(states) {
        let content = if seq > 4 { "B" } else { "A" };
        let observation = input(seq, "a.md", state, content, 1_000).observation();
        let [left, right] = &mut histories;
        let [left_ids, right_ids] = &mut ids;
        let left = left.observe(&observation, &context, left_ids);
        assert_eq!(left, right.observe(&observation, &context, right_ids));
        assert_eq!(left.created_node, state != Unknown);
    }
}
