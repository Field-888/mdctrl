//! Minimal History aggregate, observation transitions and replay behavior.

use mdctrl_core::{
    CoreError, ErrorSource, History, HistoryError, HistoryIdSource, HistoryNodeKind,
    HistoryNodeRole, HistoryNodeStatus, ObservationContext, ObservationOutcome, ObservationSource,
    SeriesPolicy,
};
use mdctrl_protocol::{
    ByteSize, ChangeId, DocumentFingerprint, DocumentPath, DocumentRevision, DocumentVersion,
    DurationMs, HistoryNodeId, ProvenanceId, Timestamp, Value,
};

fn timestamp(millis: i64) -> Timestamp {
    Timestamp::from_unix_millis(millis).unwrap()
}

fn path(value: &str) -> DocumentPath {
    DocumentPath::new(value).unwrap()
}

fn version(fingerprint: &str, revision: u64) -> DocumentVersion {
    DocumentVersion {
        fingerprint: DocumentFingerprint::new(fingerprint).unwrap(),
        revision: DocumentRevision(revision),
    }
}

fn observation(
    document_path: &str,
    state: mdctrl_core::DocumentState,
    version: Option<DocumentVersion>,
    size: Option<u64>,
    millis: i64,
    source: ObservationSource,
) -> mdctrl_core::DocumentObservation {
    mdctrl_core::DocumentObservation {
        path: path(document_path),
        state,
        version,
        size: size.map(ByteSize),
        modified_at: None,
        metadata: None,
        observed_at: timestamp(millis),
        source,
    }
}

fn policy(idle_ms: u64, span_ms: u64, max_changes: u32) -> SeriesPolicy {
    SeriesPolicy {
        idle_ms: DurationMs(idle_ms),
        span_ms: DurationMs(span_ms),
        max_changes,
    }
}

#[derive(Default)]
struct RecordingIds {
    next: u32,
    calls: Vec<&'static str>,
}

impl HistoryIdSource for RecordingIds {
    fn next_node_id(&mut self) -> HistoryNodeId {
        self.calls.push("node");
        self.next += 1;
        HistoryNodeId::new(format!("n-{}", self.next)).unwrap()
    }

    fn next_change_id(&mut self) -> ChangeId {
        self.calls.push("change");
        self.next += 1;
        ChangeId::new(format!("c-{}", self.next)).unwrap()
    }
}

fn observe(
    history: &mut History,
    ids: &mut RecordingIds,
    document_path: &str,
    state: mdctrl_core::DocumentState,
    content_version: Option<DocumentVersion>,
    millis: i64,
    series: &SeriesPolicy,
) -> ObservationOutcome {
    history.observe(
        &observation(
            document_path,
            state,
            content_version,
            None,
            millis,
            ObservationSource::Watch,
        ),
        &ObservationContext {
            series,
            provenance_id: None,
        },
        ids,
    )
}

#[test]
fn new_and_default_start_with_empty_history() {
    let document_path = path("docs/a.md");
    let history = History::new();
    assert!(history.tree(&document_path).is_none());
    assert_eq!(history.trees().count(), 0);
    let history = History::default();
    assert!(history.tree(&document_path).is_none());
    assert_eq!(history.trees().count(), 0);
}

#[test]
fn created_node_records_ids_times_and_change_fields() {
    let series = policy(10, 100, 5);
    let mut history = History::new();
    let mut ids = RecordingIds::default();
    let first = history.observe(
        &observation(
            "docs/a.md",
            mdctrl_core::DocumentState::Present,
            Some(version("a", 1)),
            Some(42),
            1000,
            ObservationSource::Watch,
        ),
        &ObservationContext {
            series: &series,
            provenance_id: None,
        },
        &mut ids,
    );
    assert_eq!(ids.calls, ["node", "change"]);
    assert!(first.created_node);
    assert!(!first.appended_change);
    assert!(first.node_id.is_some());
    assert!(first.change_id.is_some());
    assert_eq!(first.head.node_id, first.node_id);
    assert_eq!(first.head.state, mdctrl_core::DocumentState::Present);
    assert_eq!(first.head.version, Some(version("a", 1)));

    let document_path = path("docs/a.md");
    {
        let tree = history.tree(&document_path).unwrap();
        assert_eq!(tree.path(), &document_path);
        assert_eq!(tree.nodes().len(), 1);
        assert_eq!(tree.first_seen_at(), &timestamp(1000));
        assert_eq!(tree.last_observed_at(), &timestamp(1000));
        assert_eq!(tree.last_changed_at(), &timestamp(1000));
        let node = &tree.nodes()[0];
        assert_eq!(node.id(), first.node_id.as_ref().unwrap());
        assert_eq!(node.path(), &document_path);
        assert_eq!(node.role(), HistoryNodeRole::Observation);
        assert_eq!(node.kind(), Some(HistoryNodeKind::Created));
        assert_eq!(node.state(), Some(mdctrl_core::DocumentState::Present));
        assert_eq!(node.version(), Some(&version("a", 1)));
        assert!(node.parent_ids().is_empty());
        assert_eq!(node.started_at(), &timestamp(1000));
        assert!(node.ended_at().is_none());
        assert_eq!(node.change_count(), 1);
        assert_eq!(node.status(), HistoryNodeStatus::Active);
        assert_eq!(node.changes().len(), 1);
        let change = &node.changes()[0];
        assert_eq!(change.id, first.change_id.as_ref().unwrap().clone());
        assert_eq!(change.node_id, node.id().clone());
        assert_eq!(change.path, document_path);
        assert_eq!(change.kind, HistoryNodeKind::Created);
        assert_eq!(change.observed_at, timestamp(1000));
        assert_eq!(change.version, Some(version("a", 1)));
        assert_eq!(change.size, Some(ByteSize(42)));
        assert_eq!(change.source, ObservationSource::Watch);
    }

    let calls_before = ids.calls.len();
    let repeated = history.observe(
        &observation(
            "docs/a.md",
            mdctrl_core::DocumentState::Present,
            Some(version("a", 1)),
            Some(42),
            2000,
            ObservationSource::Watch,
        ),
        &ObservationContext {
            series: &series,
            provenance_id: None,
        },
        &mut ids,
    );
    assert_eq!(ids.calls.len(), calls_before);
    assert_eq!(repeated.node_id, None);
    assert_eq!(repeated.change_id, None);
    assert!(!repeated.created_node && !repeated.appended_change);
    let tree = history.tree(&document_path).unwrap();
    assert_eq!(tree.last_observed_at(), &timestamp(2000));
    assert_eq!(tree.last_changed_at(), &timestamp(1000));
    assert_eq!(tree.nodes().len(), 1);
}

#[test]
fn modified_series_respects_idle_span_and_change_count_boundaries() {
    let series = policy(10, 25, 5);
    let mut history = History::new();
    let mut ids = RecordingIds::default();
    use mdctrl_core::DocumentState::Present;

    assert!(
        observe(
            &mut history,
            &mut ids,
            "docs/a.md",
            Present,
            Some(version("a", 1)),
            0,
            &series
        )
        .created_node
    );
    let first_modified = observe(
        &mut history,
        &mut ids,
        "docs/a.md",
        Present,
        Some(version("b", 1)),
        10,
        &series,
    );
    assert!(first_modified.created_node);
    let node_id = first_modified.node_id.clone().unwrap();
    let calls = ids.calls.len();

    let boundary = observe(
        &mut history,
        &mut ids,
        "docs/a.md",
        Present,
        Some(version("c", 1)),
        20,
        &series,
    );
    assert!(boundary.appended_change);
    assert_eq!(boundary.node_id, Some(node_id.clone()));
    assert_eq!(ids.calls[calls..], ["change"]);

    let calls = ids.calls.len();
    let append = observe(
        &mut history,
        &mut ids,
        "docs/a.md",
        Present,
        Some(version("d", 1)),
        30,
        &series,
    );
    assert!(append.appended_change);
    assert_eq!(ids.calls[calls..], ["change"]);

    let idle_exceeded = observe(
        &mut history,
        &mut ids,
        "docs/a.md",
        Present,
        Some(version("e", 1)),
        41,
        &series,
    );
    assert!(idle_exceeded.created_node);
    assert_ne!(idle_exceeded.node_id, Some(node_id));
    let node3 = idle_exceeded.node_id.clone().unwrap();

    for (millis, fingerprint) in [(51, "f"), (61, "g"), (66, "h")] {
        let outcome = observe(
            &mut history,
            &mut ids,
            "docs/a.md",
            Present,
            Some(version(fingerprint, 1)),
            millis,
            &series,
        );
        assert!(outcome.appended_change, "{millis}");
        assert_eq!(outcome.node_id, Some(node3.clone()));
    }
    let span_exceeded = observe(
        &mut history,
        &mut ids,
        "docs/a.md",
        Present,
        Some(version("i", 1)),
        76,
        &series,
    );
    assert!(span_exceeded.created_node);
    assert_ne!(span_exceeded.node_id, Some(node3.clone()));

    let tree = history.tree(&path("docs/a.md")).unwrap();
    assert_eq!(tree.nodes().len(), 4);
    let node = tree
        .nodes()
        .iter()
        .find(|node| node.id() == &node3)
        .unwrap();
    assert_eq!(node.kind(), Some(HistoryNodeKind::Modified));
    assert_eq!(node.change_count(), 4);
    assert_eq!(node.started_at(), &timestamp(41));
    assert_eq!(node.ended_at(), Some(&timestamp(66)));
    assert_eq!(node.version(), Some(&version("h", 1)));

    let limited = policy(100, 100, 1);
    let mut limited_history = History::new();
    let mut limited_ids = RecordingIds::default();
    assert!(
        observe(
            &mut limited_history,
            &mut limited_ids,
            "docs/b.md",
            Present,
            Some(version("a", 1)),
            0,
            &limited
        )
        .created_node
    );
    let modified = observe(
        &mut limited_history,
        &mut limited_ids,
        "docs/b.md",
        Present,
        Some(version("b", 1)),
        1,
        &limited,
    );
    assert!(modified.created_node);
    let next = observe(
        &mut limited_history,
        &mut limited_ids,
        "docs/b.md",
        Present,
        Some(version("c", 1)),
        2,
        &limited,
    );
    assert!(next.created_node);
    assert_ne!(next.node_id, modified.node_id);

    let zero = policy(100, 100, 0);
    let mut zero_history = History::new();
    let mut zero_ids = RecordingIds::default();
    assert!(
        observe(
            &mut zero_history,
            &mut zero_ids,
            "docs/c.md",
            Present,
            Some(version("a", 1)),
            0,
            &zero
        )
        .created_node
    );
    let mut previous = observe(
        &mut zero_history,
        &mut zero_ids,
        "docs/c.md",
        Present,
        Some(version("b", 1)),
        1,
        &zero,
    );
    assert!(previous.created_node);
    for (millis, fingerprint) in [(2, "c"), (3, "d")] {
        let outcome = observe(
            &mut zero_history,
            &mut zero_ids,
            "docs/c.md",
            Present,
            Some(version(fingerprint, 1)),
            millis,
            &zero,
        );
        assert!(outcome.created_node);
        assert_ne!(outcome.node_id, previous.node_id);
        previous = outcome;
    }
    assert_eq!(
        zero_history.tree(&path("docs/c.md")).unwrap().nodes().len(),
        4
    );
}

#[test]
fn clock_backwards_counts_as_no_elapsed_time_and_empty_version_clears() {
    let series = policy(10, 100, 5);
    let mut history = History::new();
    let mut ids = RecordingIds::default();
    use mdctrl_core::DocumentState::Present;

    observe(
        &mut history,
        &mut ids,
        "docs/a.md",
        Present,
        Some(version("a", 1)),
        100,
        &series,
    );
    let modified = observe(
        &mut history,
        &mut ids,
        "docs/a.md",
        Present,
        Some(version("b", 1)),
        90,
        &series,
    );
    assert!(modified.created_node);
    let node_id = modified.node_id.clone().unwrap();
    let outcome = observe(
        &mut history,
        &mut ids,
        "docs/a.md",
        Present,
        Some(version("c", 1)),
        80,
        &series,
    );
    assert!(outcome.appended_change);
    assert_eq!(outcome.node_id, Some(node_id.clone()));

    let cleared = observe(
        &mut history,
        &mut ids,
        "docs/a.md",
        Present,
        None,
        70,
        &series,
    );
    assert!(cleared.appended_change);
    assert_eq!(cleared.node_id, Some(node_id.clone()));
    assert!(cleared.head.version.is_none());
    let tree = history.tree(&path("docs/a.md")).unwrap();
    let node = tree
        .nodes()
        .iter()
        .find(|node| node.id() == &node_id)
        .unwrap();
    assert!(node.version().is_none());
    assert!(node.changes().last().unwrap().version.is_none());
    assert_eq!(node.ended_at(), Some(&timestamp(70)));
    assert_eq!(node.change_count(), 3);
    assert_eq!(tree.last_changed_at(), &timestamp(70));
}

#[test]
fn unreadable_deleted_unknown_and_restored_follow_priority() {
    let series = policy(10, 100, 5);
    let mut history = History::new();
    let mut ids = RecordingIds::default();
    use mdctrl_core::DocumentState::{Deleted, Present, Unknown, Unreadable};

    let created = observe(
        &mut history,
        &mut ids,
        "docs/a.md",
        Present,
        Some(version("a", 1)),
        0,
        &series,
    );
    assert!(created.created_node);
    let first_node = created.node_id.clone().unwrap();

    let calls = ids.calls.len();
    let unknown = observe(
        &mut history,
        &mut ids,
        "docs/a.md",
        Unknown,
        None,
        1,
        &series,
    );
    assert_eq!(ids.calls.len(), calls);
    assert_eq!(unknown.node_id, None);
    assert_eq!(unknown.head.state, Unknown);
    assert_eq!(unknown.head.node_id, Some(first_node.clone()));
    assert_eq!(unknown.head.version, Some(version("a", 1)));
    {
        let tree = history.tree(&path("docs/a.md")).unwrap();
        assert_eq!(tree.last_changed_at(), &timestamp(0));
        assert_eq!(tree.last_observed_at(), &timestamp(1));
    }

    let recovered = observe(
        &mut history,
        &mut ids,
        "docs/a.md",
        Present,
        Some(version("a", 1)),
        2,
        &series,
    );
    assert_eq!(recovered.node_id, None);
    assert_eq!(recovered.head.state, Present);
    assert_eq!(recovered.head.version, Some(version("a", 1)));
    assert_eq!(history.tree(&path("docs/a.md")).unwrap().nodes().len(), 1);

    let unreadable = observe(
        &mut history,
        &mut ids,
        "docs/a.md",
        Unreadable,
        None,
        3,
        &series,
    );
    assert!(unreadable.created_node);
    assert_eq!(unreadable.head.state, Unreadable);
    assert_eq!(unreadable.head.version, Some(version("a", 1)));
    {
        let tree = history.tree(&path("docs/a.md")).unwrap();
        let unreadable_node = tree.nodes().last().unwrap();
        assert_eq!(unreadable_node.kind(), Some(HistoryNodeKind::Unreadable));
        assert!(unreadable_node.version().is_none());
        assert!(unreadable_node.ended_at().is_none());
    }

    let calls = ids.calls.len();
    let repeated = observe(
        &mut history,
        &mut ids,
        "docs/a.md",
        Unreadable,
        None,
        4,
        &series,
    );
    assert_eq!(ids.calls.len(), calls);
    assert_eq!(repeated.node_id, None);
    assert_eq!(repeated.head.state, Unreadable);
    assert_eq!(
        history.tree(&path("docs/a.md")).unwrap().last_changed_at(),
        &timestamp(3)
    );

    let deleted = observe(
        &mut history,
        &mut ids,
        "docs/a.md",
        Deleted,
        None,
        5,
        &series,
    );
    assert!(deleted.created_node);
    assert_eq!(deleted.head.state, Deleted);
    assert_eq!(deleted.head.version, Some(version("a", 1)));
    let deleted_node = deleted.node_id.clone().unwrap();
    let calls = ids.calls.len();
    let repeated_deleted = observe(
        &mut history,
        &mut ids,
        "docs/a.md",
        Deleted,
        None,
        6,
        &series,
    );
    assert_eq!(ids.calls.len(), calls);
    assert_eq!(repeated_deleted.node_id, None);

    let restored = observe(
        &mut history,
        &mut ids,
        "docs/a.md",
        Present,
        Some(version("a", 1)),
        7,
        &series,
    );
    assert!(restored.created_node);
    assert_eq!(restored.head.state, Present);
    assert_eq!(restored.head.version, Some(version("a", 1)));
    {
        let tree = history.tree(&path("docs/a.md")).unwrap();
        let restored_node = tree.nodes().last().unwrap();
        assert_eq!(restored_node.kind(), Some(HistoryNodeKind::Restored));
        assert_eq!(restored_node.parent_ids(), &[deleted_node]);
        assert!(restored_node.ended_at().is_none());
    }

    let no_change = observe(
        &mut history,
        &mut ids,
        "docs/a.md",
        Present,
        Some(version("a", 1)),
        8,
        &series,
    );
    assert_eq!(no_change.node_id, None);
    let changed = observe(
        &mut history,
        &mut ids,
        "docs/a.md",
        Present,
        Some(version("b", 1)),
        9,
        &series,
    );
    assert!(changed.created_node);
    assert_eq!(changed.head.state, Present);
    let tree = history.tree(&path("docs/a.md")).unwrap();
    let last = tree.nodes().last().unwrap();
    assert_eq!(last.kind(), Some(HistoryNodeKind::Modified));
    assert_eq!(last.state(), Some(Present));
}

#[test]
fn replay_matches_continuous_observation() {
    let normal = policy(10, 100, 5);
    let new_node_policy = SeriesPolicy {
        idle_ms: DurationMs(u64::MAX),
        span_ms: DurationMs(u64::MAX),
        max_changes: 0,
    };
    let unlimited = SeriesPolicy {
        idle_ms: DurationMs(u64::MAX),
        span_ms: DurationMs(u64::MAX),
        max_changes: u32::MAX,
    };
    let steps: Vec<(&str, &str, Option<&str>, i64)> = vec![
        ("docs/a.md", "present", Some("a"), 0),
        ("docs/a.md", "present", Some("b"), 1),
        ("docs/a.md", "present", Some("c"), 2),
        ("docs/a.md", "present", Some("c"), 3),
        ("docs/a.md", "unreadable", None, 4),
        ("docs/a.md", "present", Some("c"), 5),
        ("docs/a.md", "unknown", None, 6),
        ("docs/a.md", "present", Some("d"), 7),
        ("docs/a.md", "present", Some("e"), 8),
        ("docs/b.md", "present", Some("x"), 0),
        ("docs/b.md", "present", Some("y"), 5),
        ("docs/b.md", "deleted", None, 6),
        ("docs/b.md", "present", Some("y"), 7),
    ];
    let observations: Vec<_> = steps
        .iter()
        .map(|(path, state, fingerprint, millis)| {
            let state = match *state {
                "present" => mdctrl_core::DocumentState::Present,
                "unreadable" => mdctrl_core::DocumentState::Unreadable,
                "deleted" => mdctrl_core::DocumentState::Deleted,
                "unknown" => mdctrl_core::DocumentState::Unknown,
                other => panic!("unknown state {other}"),
            };
            observation(
                path,
                state,
                fingerprint.map(|fingerprint| version(fingerprint, 1)),
                None,
                *millis,
                ObservationSource::Watch,
            )
        })
        .collect();

    let mut continuous = History::new();
    let mut ids = RecordingIds::default();
    let mut outcomes = Vec::new();
    for observation in &observations {
        outcomes.push(continuous.observe(
            observation,
            &ObservationContext {
                series: &normal,
                provenance_id: None,
            },
            &mut ids,
        ));
    }

    let mut replay = History::new();
    let mut replay_ids = RecordingIds::default();
    for (observation, expected) in observations.iter().zip(&outcomes) {
        let series = if expected.created_node {
            &new_node_policy
        } else {
            &unlimited
        };
        let outcome = replay.observe(
            observation,
            &ObservationContext {
                series,
                provenance_id: None,
            },
            &mut replay_ids,
        );
        assert_eq!(&outcome, expected);
    }
    for document_path in ["docs/a.md", "docs/b.md"] {
        assert_eq!(
            replay.tree(&path(document_path)),
            continuous.tree(&path(document_path)),
            "{document_path}"
        );
    }
    assert_eq!(ids.calls, replay_ids.calls);
}

#[test]
fn deterministic_random_sequences_replay_equivalently() {
    let normal = policy(15, 120, 4);
    let new_node_policy = SeriesPolicy {
        idle_ms: DurationMs(u64::MAX),
        span_ms: DurationMs(u64::MAX),
        max_changes: 0,
    };
    let unlimited = SeriesPolicy {
        idle_ms: DurationMs(u64::MAX),
        span_ms: DurationMs(u64::MAX),
        max_changes: u32::MAX,
    };
    fn next_random(state: &mut u64) -> u64 {
        *state = state
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        *state
    }
    for seed in 0..20_u64 {
        let mut rng = 0x5eed_u64.wrapping_add(seed);
        let mut observations = Vec::new();
        for step in 0..80_i64 {
            let document_path = if next_random(&mut rng).is_multiple_of(2) {
                "docs/a.md"
            } else {
                "docs/b.md"
            };
            let state = match next_random(&mut rng) % 4 {
                0 => mdctrl_core::DocumentState::Present,
                1 => mdctrl_core::DocumentState::Unreadable,
                2 => mdctrl_core::DocumentState::Deleted,
                _ => mdctrl_core::DocumentState::Unknown,
            };
            let content_version = if state == mdctrl_core::DocumentState::Present
                && !next_random(&mut rng).is_multiple_of(5)
            {
                let names = ["a", "b", "c"];
                Some(version(names[(next_random(&mut rng) % 3) as usize], 1))
            } else {
                None
            };
            let jitter = (next_random(&mut rng) % 11) as i64 - 5;
            observations.push(observation(
                document_path,
                state,
                content_version,
                None,
                step * 7 + jitter,
                ObservationSource::Watch,
            ));
        }

        let mut continuous = History::new();
        let mut ids = RecordingIds::default();
        let outcomes: Vec<_> = observations
            .iter()
            .map(|observation| {
                continuous.observe(
                    observation,
                    &ObservationContext {
                        series: &normal,
                        provenance_id: None,
                    },
                    &mut ids,
                )
            })
            .collect();

        let mut replay = History::new();
        let mut replay_ids = RecordingIds::default();
        for (observation, expected) in observations.iter().zip(&outcomes) {
            let series = if expected.created_node {
                &new_node_policy
            } else {
                &unlimited
            };
            let outcome = replay.observe(
                observation,
                &ObservationContext {
                    series,
                    provenance_id: None,
                },
                &mut replay_ids,
            );
            assert_eq!(&outcome, expected, "seed {seed}");
        }
        for document_path in ["docs/a.md", "docs/b.md"] {
            assert_eq!(
                replay.tree(&path(document_path)),
                continuous.tree(&path(document_path)),
                "seed {seed}, {document_path}"
            );
        }
        assert_eq!(ids.calls, replay_ids.calls, "seed {seed}");
    }
}

#[test]
fn history_errors_map_codes_and_details() {
    let path = path("docs/a.md");
    let node_id = HistoryNodeId::new("n-1").unwrap();
    let provenance_id = ProvenanceId::new("p-1").unwrap();
    let errors = [
        (
            HistoryError::NotFound { path: path.clone() },
            "history.not_found",
        ),
        (
            HistoryError::NodeNotFound {
                node_id: node_id.clone(),
            },
            "history.node_not_found",
        ),
        (
            HistoryError::ProvenanceNotFound {
                provenance_id: provenance_id.clone(),
            },
            "history.provenance_not_found",
        ),
        (
            HistoryError::Unavailable {
                reason: "disk full".to_owned(),
                source: Some(ErrorSource::new(std::io::Error::other("io"))),
            },
            "history.unavailable",
        ),
    ];
    for (error, code) in errors {
        assert_eq!(error.code().as_ref(), code);
        assert!(error.details().is_some());
    }
    let Value::Object(fields) = HistoryError::NotFound { path }.details().unwrap() else {
        panic!("details must be an object");
    };
    assert!(fields.contains_key("path"));
    let Value::Object(fields) = HistoryError::NodeNotFound { node_id }.details().unwrap() else {
        panic!("details must be an object");
    };
    assert!(fields.contains_key("node_id"));
    let Value::Object(fields) = HistoryError::ProvenanceNotFound { provenance_id }
        .details()
        .unwrap()
    else {
        panic!("details must be an object");
    };
    assert!(fields.contains_key("provenance_id"));
    let unavailable = HistoryError::Unavailable {
        reason: "disk full".to_owned(),
        source: Some(ErrorSource::new(std::io::Error::other("io"))),
    };
    let Value::Object(fields) = unavailable.details().unwrap() else {
        panic!("details must be an object");
    };
    assert_eq!(
        fields.get("reason"),
        Some(&Value::String("disk full".to_owned()))
    );
    assert!(!fields.contains_key("source"));
    assert!(std::error::Error::source(&unavailable).is_some());
}
