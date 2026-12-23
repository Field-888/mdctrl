//! Workspace, document and history behavior through the public API.

use std::collections::BTreeMap;
use std::path::PathBuf;

use mdctrl_core::history::HistoryNodeKind;
use mdctrl_core::{
    BuiltinTag, ConfigLayer, ConfigLayerKind, ConfigOverrides, Document, DocumentLifecycle,
    DocumentLifecycleState, DocumentLink, DocumentObservation, DocumentState, EffectiveConfig,
    ErrorReport, History, HistoryIdSource, LinkKind, LinkResolution, ObservationContext,
    ObservationOutcome, ObservationSource, ResolvedTarget, RootMarkers, SeriesPolicy, TagSet,
    Workspace, WorkspaceError, WorkspaceRoot, WorkspaceState, assemble_config,
    validate_document_path,
};
use mdctrl_protocol::{
    AnchorId, ChangeId, ConfigFingerprint, DocumentFingerprint, DocumentPath, DocumentRevision,
    DocumentVersion, DurationMs, HistoryNodeId, SourcePosition, SourceSpan, Timestamp, Value,
    WorkspaceId, WorkspaceSchemaVersion,
};

const SCHEMA: WorkspaceSchemaVersion = WorkspaceSchemaVersion(2);
const BOTH: RootMarkers = RootMarkers {
    has_shared_config: true,
    has_local_state: true,
};

fn code(report: &ErrorReport) -> String {
    report.primary().code().to_string()
}

fn version(fingerprint: &str, revision: u64) -> DocumentVersion {
    DocumentVersion {
        fingerprint: DocumentFingerprint::new(fingerprint).unwrap(),
        revision: DocumentRevision(revision),
    }
}

fn observation(state: DocumentState, fingerprint: &str, millis: i64) -> DocumentObservation {
    DocumentObservation {
        path: DocumentPath::new("docs/a.md").unwrap(),
        state,
        version: (state == DocumentState::Present).then(|| version(fingerprint, 1)),
        size: None,
        modified_at: None,
        metadata: None,
        observed_at: Timestamp::from_unix_millis(millis).unwrap(),
        source: ObservationSource::Watch,
    }
}

#[test]
fn workspace_state_follows_markers_and_schema() {
    let classify = |markers, observed| Workspace::classify(markers, observed, SCHEMA);
    let schema = |number| Some(WorkspaceSchemaVersion(number));
    assert_eq!(classify(BOTH, schema(2)).unwrap(), WorkspaceState::Ready);
    assert_eq!(
        classify(BOTH, schema(1)).unwrap(),
        WorkspaceState::Migrating
    );
    assert_eq!(classify(BOTH, schema(3)).unwrap(), WorkspaceState::Error);
    let damaged = classify(BOTH, None).unwrap_err();
    assert_eq!(code(&damaged), "workspace.state_invalid");
    let missing = classify(RootMarkers::default(), None).unwrap_err();
    assert_eq!(code(&missing), "workspace.not_found");
}

#[test]
fn workspace_construction_rejects_contradictions() {
    assert!(WorkspaceRoot::new(PathBuf::from("relative")).is_err());
    let build = |state, observed| {
        Workspace::new(
            WorkspaceId::new("w-1").unwrap(),
            SCHEMA,
            WorkspaceRoot::new(std::env::temp_dir()).unwrap(),
            state,
            EffectiveConfig::default(),
            BOTH,
            observed,
        )
    };
    let ready = build(WorkspaceState::Ready, Some(SCHEMA)).unwrap();
    assert_eq!(ready.state(), WorkspaceState::Ready);
    assert_eq!(ready.config().index.weights.title, 3.0);
    assert!(build(WorkspaceState::Error, None).is_ok());
    assert!(build(WorkspaceState::Ready, None).is_err());
    assert!(build(WorkspaceState::SharedOnly, None).is_err());
}

#[test]
fn rejected_paths_do_not_reveal_outside_locations() {
    let inside = validate_document_path("docs//a.md").unwrap_err();
    assert_eq!(code(&inside), "path.rejected");
    let details = format!("{:?}", inside.primary().details());
    assert!(details.contains("docs//a.md"));
    for outside in ["/srv/private/a.md", "../private/a.md", "C:\\private\\a.md"] {
        let report = validate_document_path(outside).unwrap_err();
        assert_eq!(code(&report), "path.rejected");
        assert!(!format!("{report:?}{:?}", report.primary().details()).contains("private"));
    }
}

#[test]
fn unsupported_configuration_values_fail_instead_of_being_ignored() {
    let layer = |kind, values| ConfigLayer {
        kind,
        fingerprint: ConfigFingerprint::new("f").unwrap(),
        values,
    };
    let empty = [
        layer(ConfigLayerKind::Local, BTreeMap::new()),
        layer(ConfigLayerKind::Shared, BTreeMap::new()),
    ];
    let assembly = assemble_config(&empty, &ConfigOverrides::default()).unwrap();
    assert_eq!(assembly.config.layers[0].kind, ConfigLayerKind::Shared);
    assert_eq!(assembly.config.workspace, Default::default());

    let repeated = [empty[0].clone(), empty[0].clone()];
    let filled = [layer(
        ConfigLayerKind::Shared,
        BTreeMap::from([("index".to_owned(), Value::Object(BTreeMap::new()))]),
    )];
    for layers in [&repeated[..], &filled[..]] {
        let report = assemble_config(layers, &ConfigOverrides::default()).unwrap_err();
        assert_eq!(code(&report), "workspace.config_invalid");
    }
}

#[test]
fn reports_keep_their_entries_in_order() {
    let mut report = ErrorReport::new(WorkspaceError::NotFound);
    report.push(WorkspaceError::NotInitialized);
    let codes: Vec<_> = report
        .entries()
        .map(|entry| entry.code().to_string())
        .collect();
    assert_eq!(codes, ["workspace.not_found", "workspace.not_initialized"]);
    assert_eq!(report.len(), 2);
}

#[test]
fn unreadable_observations_keep_the_last_readable_values() {
    let mut document = Document::from_observation(&observation(DocumentState::Present, "a", 0));
    document.observe(&observation(DocumentState::Unreadable, "", 1));
    assert_eq!(document.state(), DocumentState::Unreadable);
    assert!(document.check_exact_version(&version("a", 9)).is_ok());
    let mismatch = document.check_exact_version(&version("b", 1)).unwrap_err();
    assert_eq!(code(&mismatch), "document.version_mismatch");

    let mut first = observation(DocumentState::Unreadable, "", 0);
    first.version = Some(version("ignored", 1));
    assert!(Document::from_observation(&first).version().is_none());
}

#[test]
fn tags_and_lifecycle_are_normalized() {
    let raw = [
        " Guide ",
        "design",
        "My_Tag  Name",
        "my-tag-name",
        "__",
        "中文 标签",
        "note_",
    ];
    let classified = TagSet::classify(&raw.map(String::from));
    assert_eq!(classified.tags.builtin, Some(BuiltinTag::Guide));
    assert_eq!(classified.tags.custom, ["my-tag-name", "中文-标签"]);
    assert_eq!(classified.ignored_builtin, [BuiltinTag::Design]);
    let state = |text| DocumentLifecycle::normalize(text, None, None).state;
    assert_eq!(state(Some(" Review ")), DocumentLifecycleState::Review);
    assert_eq!(state(Some("other")), DocumentLifecycleState::Unknown);
}

#[test]
fn links_with_missing_anchors_are_unresolved() {
    let position = SourcePosition::new(1, 1).unwrap();
    let classify = |target, anchor: Option<&str>, anchor_exists| {
        DocumentLink::classify(
            "b.md#x".to_owned(),
            anchor.map(|anchor| AnchorId::new(anchor).unwrap()),
            SourceSpan::new(position, position).unwrap(),
            LinkResolution {
                target,
                resolved_path: Some(DocumentPath::new("b.md").unwrap()),
                anchor_exists,
            },
        )
    };
    assert_eq!(
        classify(ResolvedTarget::Document, None, false).kind,
        LinkKind::Document
    );
    let missing = classify(ResolvedTarget::Document, Some("x"), false);
    assert_eq!(missing.kind, LinkKind::Unresolved);
    assert!(missing.resolved_path.is_none() && missing.anchor.is_none());
    let resource = classify(ResolvedTarget::Resource, Some("x"), false);
    assert_eq!(resource.kind, LinkKind::Resource);
    assert!(resource.anchor.is_none() && resource.resolved_path.is_some());
    assert_eq!(
        classify(ResolvedTarget::External, None, false).resolved_path,
        None
    );
    assert_eq!(
        classify(ResolvedTarget::Internal, None, false).kind,
        LinkKind::Unresolved
    );
}

#[derive(Default)]
struct Ids(u32);

impl HistoryIdSource for Ids {
    fn next_node_id(&mut self) -> HistoryNodeId {
        self.0 += 1;
        HistoryNodeId::new(format!("n-{}", self.0)).unwrap()
    }

    fn next_change_id(&mut self) -> ChangeId {
        self.0 += 1;
        ChangeId::new(format!("c-{}", self.0)).unwrap()
    }
}

#[test]
fn history_groups_modifications_and_records_state_changes() {
    let policy = SeriesPolicy {
        idle_ms: DurationMs(10),
        span_ms: DurationMs(25),
        max_changes: 3,
    };
    let context = ObservationContext {
        series: &policy,
        provenance_id: None,
    };
    let mut history = History::new();
    let mut ids = Ids::default();
    let mut observe = |state, fingerprint, millis| -> ObservationOutcome {
        history.observe(&observation(state, fingerprint, millis), &context, &mut ids)
    };
    use DocumentState::{Deleted, Present, Unknown, Unreadable};
    assert!(observe(Present, "a", 0).created_node);
    assert_eq!(observe(Present, "a", 1).node_id, None);
    assert!(observe(Present, "b", 2).created_node);
    assert!(observe(Present, "c", 12).appended_change);
    let gap = observe(Unknown, "", 13);
    assert_eq!((gap.node_id, gap.head.state), (None, Unknown));
    assert_eq!(observe(Present, "c", 14).head.state, Present);
    assert!(
        observe(Present, "d", 23).created_node,
        "idle limit exceeded"
    );
    assert!(
        observe(Present, "e", 5).appended_change,
        "clock moved backwards"
    );
    assert!(observe(Deleted, "", 30).created_node);
    assert_eq!(observe(Deleted, "", 31).node_id, None);
    assert!(observe(Unreadable, "", 32).created_node);
    assert!(observe(Present, "e", 33).created_node);

    let tree = history
        .tree(&DocumentPath::new("docs/a.md").unwrap())
        .unwrap();
    let kinds: Vec<_> = tree.nodes().iter().filter_map(|node| node.kind()).collect();
    assert_eq!(
        kinds,
        [
            HistoryNodeKind::Created,
            HistoryNodeKind::Modified,
            HistoryNodeKind::Modified,
            HistoryNodeKind::Deleted,
            HistoryNodeKind::Unreadable,
            HistoryNodeKind::Restored,
        ]
    );
    for pair in tree.nodes().windows(2) {
        assert_eq!(pair[1].parent_ids(), std::slice::from_ref(pair[0].id()));
    }
    assert_eq!(tree.last_changed_at().unix_millis(), Ok(33));
}
