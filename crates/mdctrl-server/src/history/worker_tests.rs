//! The recovery of the history thread, step by step on the test thread.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use rusqlite::ffi;
use rusqlite::types::Value;

use super::*;
use crate::history::KnownPath;
use crate::history::open::Step;
use crate::history::testing::{POLICY, TestPlace, failure, present};

struct Bench {
    place: TestPlace,
    worker: Worker,
    /// Steps that fail, with the error of SQLite.
    failing: Arc<Mutex<Option<(Step, i32)>>>,
}

impl Bench {
    fn new() -> Self {
        Self::started(TestPlace::new(), None)
    }

    fn started(place: TestPlace, fails: Option<(Step, i32)>) -> Self {
        let failing = Arc::new(Mutex::new(fails));
        let shared = Arc::clone(&failing);
        place.on_step(move |step| match *shared.lock().unwrap() {
            Some((failing, code)) if failing == step => Err(failure(code)),
            _ => Ok(()),
        });
        let database = place.place.open().unwrap();
        let worker = Worker::new(place.place.clone(), database, POLICY);
        Self {
            place,
            worker,
            failing,
        }
    }

    fn fail(&self, step: Step, code: i32) {
        *self.failing.lock().unwrap() = Some((step, code));
    }

    fn repair(&self) {
        *self.failing.lock().unwrap() = None;
    }

    fn observe(&mut self, inputs: Vec<HistoryInput>) -> HistoryReport {
        self.worker.process(Work {
            inputs,
            ..Work::default()
        })
    }

    fn replay(&mut self) -> HistoryReport {
        self.worker.process(Work {
            is_replay: true,
            ..Work::default()
        })
    }

    fn reconciled(&mut self, round: u64) -> HistoryReport {
        self.worker.process(Work {
            reconciled: Some(round),
            ..Work::default()
        })
    }

    fn advance(&self, seconds: u64) {
        self.place.clock.advance(Duration::from_secs(seconds));
    }

    /// Paths, kinds and times of all changes.
    fn changes(&self) -> Vec<String> {
        let rows = &self.place.dump()["changes"];
        rows.iter()
            .map(|row| match (&row[3], &row[4], &row[5]) {
                (Value::Text(path), Value::Text(kind), Value::Integer(at)) => {
                    format!("{path} {kind} {at}")
                }
                row => panic!("{row:?}"),
            })
            .collect()
    }

    fn keys(&self) -> Vec<String> {
        let rows = &self.place.dump()["applied_inputs"];
        rows.iter()
            .map(|row| match &row[0] {
                Value::Text(key) => key.clone(),
                key => panic!("{key:?}"),
            })
            .collect()
    }
}

/// Pause that a report asks for, in seconds.
fn pause(bench: &Bench, report: &HistoryReport) -> u64 {
    match report.notice {
        Some(HistoryNotice::RetryAt(at)) => (at - bench.place.place.clock.instant()).as_secs(),
        ref notice => panic!("{notice:?}"),
    }
}

fn round(report: &HistoryReport) -> (u64, Vec<KnownPath>) {
    match &report.notice {
        Some(HistoryNotice::ReconcileNeeded { round, known }) => (*round, known.clone()),
        notice => panic!("{notice:?}"),
    }
}

fn is_synced(report: &HistoryReport) -> bool {
    matches!(report.notice, Some(HistoryNotice::Synced))
}

/// Numbers of the observations that are recorded, and of the others.
fn answers(report: &HistoryReport) -> (Vec<u64>, Vec<u64>) {
    let numbers = |is_recorded: bool| {
        let acks = report.acks.iter();
        let acks =
            acks.filter(|ack| matches!(ack.result, HistoryResult::Committed(_)) == is_recorded);
        acks.map(|ack| ack.seq.0).collect()
    };
    (numbers(true), numbers(false))
}

/// H-07, and the pauses.
#[test]
fn missing_observations_are_recorded_in_order_with_their_times() {
    let mut bench = Bench::new();
    bench.fail(Step::Write, ffi::SQLITE_FULL);
    let report = bench.observe(vec![present(1, "a.md", "A", 1_000)]);
    assert_eq!(answers(&report), (vec![], vec![1]));
    assert_eq!(pause(&bench, &report), 1);
    // Too early for another attempt.
    let report = bench.observe(vec![present(2, "a.md", "B", 1_001)]);
    assert_eq!(answers(&report), (vec![], vec![2]));
    assert!(report.notice.is_none());
    for expected in [2, 5, 10, 30, 30] {
        bench.advance(30);
        let report = bench.replay();
        assert_eq!(pause(&bench, &report), expected);
    }
    bench.repair();
    // A new observation is reason enough to try.
    bench.advance(1);
    let report = bench.observe(vec![present(3, "a.md", "C", 1_002)]);
    assert_eq!(answers(&report), (vec![1, 2, 3], vec![]));
    assert!(is_synced(&report));
    assert_eq!(
        bench.changes(),
        [
            "a.md Created 1000",
            "a.md Modified 1001",
            "a.md Modified 1002",
        ]
    );
    // The pauses start again.
    bench.fail(Step::Write, ffi::SQLITE_FULL);
    let report = bench.observe(vec![present(4, "a.md", "D", 1_003)]);
    assert_eq!(pause(&bench, &report), 1);
}

/// H-05 with the thread: the result is looked up, and one change is recorded either way.
#[test]
fn an_uncertain_observation_is_recorded_once() {
    for step in [Step::Commit, Step::Committed] {
        for code in [ffi::SQLITE_IOERR, ffi::SQLITE_FULL] {
            let mut bench = Bench::new();
            bench.fail(step, code);
            let report = bench.observe(vec![present(1, "a.md", "A", 1_000)]);
            assert_eq!(answers(&report), (vec![], vec![1]));
            // The connection fails several times before it is back.
            bench.fail(Step::Open, ffi::SQLITE_CANTOPEN);
            if code == ffi::SQLITE_IOERR {
                for _ in 0..3 {
                    let report = bench.replay();
                    assert!(pause(&bench, &report) > 1);
                }
            }
            bench.repair();
            let report = bench.replay();
            assert_eq!(answers(&report), (vec![1], vec![]));
            assert!(is_synced(&report));
            assert_eq!(bench.changes(), ["a.md Created 1000"]);
            assert_eq!(bench.keys(), ["1-1"]);
        }
    }
}

/// H-16.
#[test]
fn observations_before_the_first_connection_keep_their_numbers() {
    let mut bench = Bench::started(TestPlace::new(), Some((Step::Open, ffi::SQLITE_CANTOPEN)));
    for (seq, text) in [(1, "A"), (2, "B"), (3, "C")] {
        let report = bench.observe(vec![present(seq, "a.md", text, 1_000 + seq as i64)]);
        assert_eq!(answers(&report), (vec![], vec![seq]));
        assert!(report.notice.is_none());
    }
    bench.advance(1);
    // The start counts as the first failure.
    let report = bench.replay();
    assert_eq!(pause(&bench, &report), 2);
    bench.repair();
    bench.advance(2);
    let report = bench.replay();
    assert_eq!(answers(&report), (vec![1, 2, 3], vec![]));
    // The first scan had no documents to compare with.
    let (number, known) = round(&report);
    assert_eq!(known.len(), 1);
    assert_eq!(bench.keys(), ["1-1", "1-2", "1-3"]);
    assert!(is_synced(&bench.reconciled(number)));
}

/// H-17.
#[test]
fn a_database_that_breaks_is_replaced() {
    let mut bench = Bench::new();
    bench.observe(vec![present(1, "old.md", "A", 1_000)]);
    let era = bench.worker.binding.clone().unwrap().id_era;
    bench.fail(Step::Committed, ffi::SQLITE_CORRUPT);
    bench.observe(vec![present(2, "a.md", "A", 1_001)]);
    bench.repair();
    bench.observe(vec![present(3, "a.md", "B", 1_002)]);
    let report = bench.replay();
    assert_eq!(answers(&report), (vec![2, 3], vec![]));
    let (_, known) = round(&report);
    let known: Vec<_> = known.iter().map(|known| known.path.as_str()).collect();
    assert_eq!(known, ["a.md"]);
    let binding = bench.worker.binding.clone().unwrap();
    assert_ne!(binding.id_era, era);
    assert_eq!(bench.keys(), ["1-2", "1-3"]);
    assert_eq!(bench.changes(), ["a.md Created 1001", "a.md Modified 1002"]);
    // The old one has everything that was written to it.
    let names = bench.place.names();
    assert!(names.iter().any(|name| name == "history.db.corrupt-1000"));
}

/// A failure during a round ends it, and the next one starts from the beginning.
#[test]
fn a_round_with_a_failure_is_repeated() {
    let mut bench = Bench::started(TestPlace::new(), Some((Step::Open, ffi::SQLITE_CANTOPEN)));
    bench.repair();
    let (first, known) = round(&bench.replay());
    assert!(known.is_empty());
    bench.fail(Step::Write, ffi::SQLITE_IOERR);
    let report = bench.observe(vec![present(1, "a.md", "A", 1_000)]);
    assert_eq!(pause(&bench, &report), 1);
    // The end of the failed round is late.
    let report = bench.reconciled(first);
    assert!(report.notice.is_none() && report.acks.is_empty());
    bench.repair();
    let (second, known) = round(&bench.replay());
    assert_eq!((second, known.len()), (first + 1, 1));
    assert!(bench.reconciled(first).notice.is_none());
    assert!(is_synced(&bench.reconciled(second)));
}

/// Observations that were not kept ask for a comparison, also in the middle of another one.
#[test]
fn omitted_observations_lead_to_another_round() {
    let mut bench = Bench::new();
    let omitted = Omitted {
        merged: 0,
        deferred: 1,
    };
    // Not before the queue is empty.
    let report = bench.worker.process(Work {
        omitted,
        has_more: true,
        ..Work::default()
    });
    assert!(report.notice.is_none());
    let (first, _) = round(&bench.observe(vec![present(1, "a.md", "A", 1_000)]));
    let report = bench.worker.process(Work {
        omitted,
        ..Work::default()
    });
    assert!(report.notice.is_none());
    let (second, _) = round(&bench.reconciled(first));
    assert!(is_synced(&bench.reconciled(second)));
}

/// One observation breaks a rule of the tables. The others are recorded.
#[test]
fn an_impossible_observation_is_given_up() {
    let mut bench = Bench::new();
    let mut large = present(2, "b.md", "B", 1_001);
    large.size = Some(mdctrl_protocol::ByteSize(u64::MAX));
    let report = bench.observe(vec![
        present(1, "a.md", "A", 1_000),
        large,
        present(3, "c.md", "C", 1_002),
    ]);
    assert_eq!(answers(&report), (vec![1, 3], vec![2]));
    assert_eq!(report.acks[1].result, HistoryResult::Refused);
    assert!(report.notice.is_none());
    assert_eq!(bench.changes(), ["a.md Created 1000", "c.md Created 1002"]);
}

/// A later look never makes the last observation older.
#[test]
fn touches_wait_until_everything_is_recorded() {
    let mut bench = Bench::new();
    bench.fail(Step::Write, ffi::SQLITE_FULL);
    bench.observe(vec![present(1, "a.md", "A", 1_000)]);
    let at = Timestamp::from_unix_millis(5_000).unwrap();
    let touches = BTreeMap::from([(DocumentPath::new("a.md").unwrap(), at)]);
    bench.worker.process(Work {
        touches,
        ..Work::default()
    });
    bench.repair();
    bench.replay();
    bench.worker.process(Work {
        is_last: true,
        ..Work::default()
    });
    assert_eq!(bench.place.dump()["paths"][0][3], Value::Integer(5_000));
}

/// The last attempt does not wait for its time.
#[test]
fn the_end_tries_once_more() {
    let mut bench = Bench::new();
    bench.fail(Step::Write, ffi::SQLITE_FULL);
    bench.observe(vec![present(1, "a.md", "A", 1_000)]);
    bench.repair();
    let report = bench.worker.process(Work {
        is_last: true,
        ..Work::default()
    });
    assert_eq!(answers(&report), (vec![1], vec![]));
}

/// The dispatcher learns about the end, and nothing piles up in the queue.
#[test]
fn a_panic_ends_the_history_only() {
    use crate::assembly::StartupMode;
    use crate::dispatch::testing::TestCore;

    let TestCore { core, inbox } = TestCore::new(StartupMode::Full, 8);
    let has_begun = Arc::new(AtomicBool::new(false));
    let place = TestPlace::new();
    let shared = Arc::clone(&has_begun);
    place.on_step(move |step| {
        if step == Step::Begin {
            shared.store(true, Ordering::Relaxed);
            panic!("a defect of the test");
        }
        Ok(())
    });
    let database = place.place.open().unwrap();
    let worker = Worker::new(place.place.clone(), database, POLICY);
    let queue = HistoryQueue::default();
    assert!(queue.push(present(1, "a.md", "A", 1_000)));
    worker.run(&queue, &core.worker_inbox());
    assert!(has_begun.load(Ordering::Relaxed));
    assert!(inbox.try_recv().is_ok());
    assert!(!queue.push(present(2, "a.md", "B", 1_001)));
}

/// A document whose rows contradict each other must not make a complete transaction look
/// incomplete.
#[test]
fn a_refused_document_does_not_condemn_the_database() {
    let mut bench = Bench::new();
    bench.observe(vec![present(1, "a.md", "A", 1_000)]);
    let connection = rusqlite::Connection::open(bench.place.file("history.db")).unwrap();
    connection
        .execute("UPDATE paths SET current_node = NULL", [])
        .unwrap();
    connection.close().unwrap();
    let mut bench = Bench::started(bench.place, None);
    for step in [Step::Commit, Step::Committed] {
        let seq = if step == Step::Commit { 2 } else { 4 };
        let text = format!("{seq}");
        bench.fail(step, ffi::SQLITE_IOERR);
        bench.observe(vec![
            present(seq, "a.md", &text, 1_001),
            present(seq + 1, "b.md", &text, 1_002),
        ]);
        bench.repair();
        let report = bench.replay();
        assert_eq!(answers(&report), (vec![seq + 1], vec![seq]));
        assert_eq!(report.acks[0].result, HistoryResult::Refused);
        assert!(is_synced(&report));
    }
    let names = bench.place.names();
    assert!(!names.iter().any(|name| name.contains("corrupt")));
}

#[test]
fn another_policy_applies_to_the_next_observation() {
    let mut bench = Bench::new();
    let node = |bench: &mut Bench, seq, text: &str, policy| {
        let report = bench.worker.process(Work {
            inputs: vec![present(seq, "a.md", text, i64::try_from(seq).unwrap())],
            policy,
            ..Work::default()
        });
        match &report.acks[0].result {
            HistoryResult::Committed(Some(recorded)) => recorded.node_id.clone(),
            other => panic!("{other:?}"),
        }
    };
    node(&mut bench, 1, "A", None);
    let single = SeriesPolicy {
        max_changes: 1,
        ..POLICY
    };
    let second = node(&mut bench, 2, "B", None);
    // Still in the series, because the policy comes after it.
    assert_eq!(node(&mut bench, 3, "C", Some(single)), second);
    assert_ne!(node(&mut bench, 4, "D", None), second);
    // The next connection uses it as well.
    bench.fail(Step::Begin, rusqlite::ffi::SQLITE_IOERR);
    bench.observe(vec![present(5, "b.md", "B", 5)]);
    bench.repair();
    bench.advance(60);
    bench.replay();
    let last = node(&mut bench, 6, "E", None);
    assert_ne!(node(&mut bench, 7, "F", None), last);
}
