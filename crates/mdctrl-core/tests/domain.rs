//! Workspace, document and history behavior through the public API.

use std::collections::BTreeMap;
use std::path::PathBuf;

use mdctrl_core::history::HistoryNodeKind;
use mdctrl_core::{
    BuiltinTag, ConfigLayer, ConfigLayerKind, ConfigOverrides, CoreError, Document,
    DocumentLifecycle, DocumentLifecycleState, DocumentLink, DocumentObservation, DocumentState,
    EffectiveConfig, ErrorReport, ErrorSource, History, HistoryIdSource, LinkKind, LinkResolution,
    LockHolder, LockMode, ObservationContext, ObservationOutcome, ObservationSource,
    ResolvedTarget, RootMarkers, SeriesPolicy, TagSet, Workspace, WorkspaceError, WorkspaceRoot,
    WorkspaceState, assemble_config, validate_document_path,
};
use mdctrl_protocol::{
    AnchorId, ChangeId, ConfigFingerprint, DocumentFingerprint, DocumentPath, DocumentRevision,
    DocumentVersion, DurationMs, HistoryNodeId, ProtocolVersion, SourcePosition, SourceSpan,
    Timestamp, Value, WorkspaceId, WorkspaceSchemaVersion,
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

    let shared_only = RootMarkers {
        has_shared_config: true,
        has_local_state: false,
    };
    let local_only = RootMarkers {
        has_shared_config: false,
        has_local_state: true,
    };
    for observed in [None, schema(1), schema(2), schema(3)] {
        assert_eq!(
            classify(shared_only, observed).unwrap(),
            WorkspaceState::SharedOnly
        );
        assert_eq!(
            classify(local_only, observed).unwrap(),
            WorkspaceState::LocalOnly
        );
    }
}

#[test]
fn workspace_construction_rejects_contradictions() {
    assert!(WorkspaceRoot::new(PathBuf::from("relative")).is_err());
    assert!(WorkspaceRoot::new(PathBuf::from("")).is_err());
    let root = WorkspaceRoot::new(std::env::temp_dir()).unwrap();
    assert_eq!(root.path(), std::env::temp_dir().as_path());
    let build_with = |state, markers, observed, config| {
        Workspace::new(
            WorkspaceId::new("w-1").unwrap(),
            SCHEMA,
            root.clone(),
            state,
            config,
            markers,
            observed,
        )
    };
    let build = |state, observed| build_with(state, BOTH, observed, EffectiveConfig::default());
    let ready = build(WorkspaceState::Ready, Some(SCHEMA)).unwrap();
    assert_eq!(ready.state(), WorkspaceState::Ready);
    assert_eq!(ready.id().as_ref(), "w-1");
    assert_eq!(ready.schema_version(), SCHEMA);
    assert_eq!(ready.root(), &root);
    assert_eq!(ready.config().index.weights.title, 3.0);
    assert!(build(WorkspaceState::Error, None).is_ok());
    assert!(build(WorkspaceState::Error, Some(WorkspaceSchemaVersion(3))).is_ok());
    assert!(build(WorkspaceState::Ready, None).is_err());
    assert!(build(WorkspaceState::Ready, Some(WorkspaceSchemaVersion(1))).is_err());
    assert!(build(WorkspaceState::SharedOnly, None).is_err());
    assert!(build(WorkspaceState::Migrating, Some(SCHEMA)).is_err());
    assert!(build(WorkspaceState::Error, Some(SCHEMA)).is_err());

    let shared_only = RootMarkers {
        has_shared_config: true,
        has_local_state: false,
    };
    let local_only = RootMarkers {
        has_shared_config: false,
        has_local_state: true,
    };
    assert!(
        build_with(
            WorkspaceState::SharedOnly,
            shared_only,
            None,
            EffectiveConfig::default()
        )
        .is_ok()
    );
    assert!(
        build_with(
            WorkspaceState::LocalOnly,
            local_only,
            None,
            EffectiveConfig::default()
        )
        .is_ok()
    );
    assert!(
        build_with(
            WorkspaceState::SharedOnly,
            BOTH,
            None,
            EffectiveConfig::default()
        )
        .is_err()
    );

    let layer = |kind| ConfigLayer {
        kind,
        fingerprint: ConfigFingerprint::new("f").unwrap(),
        values: BTreeMap::new(),
    };
    let config = EffectiveConfig {
        layers: vec![
            layer(ConfigLayerKind::Local),
            layer(ConfigLayerKind::Shared),
        ],
        ..EffectiveConfig::default()
    };
    assert!(build_with(WorkspaceState::Ready, BOTH, Some(SCHEMA), config).is_err());
    let config = EffectiveConfig {
        layers: vec![
            layer(ConfigLayerKind::Shared),
            layer(ConfigLayerKind::Shared),
        ],
        ..EffectiveConfig::default()
    };
    assert!(build_with(WorkspaceState::Ready, BOTH, Some(SCHEMA), config).is_err());
}

#[test]
fn rejected_paths_do_not_reveal_outside_locations() {
    assert_eq!(
        validate_document_path("docs/指南.md").unwrap().as_str(),
        "docs/指南.md"
    );
    let inside = validate_document_path("docs//a.md").unwrap_err();
    assert_eq!(code(&inside), "path.rejected");
    let details = format!("{:?}", inside.primary().details());
    assert!(details.contains("docs//a.md"));
    for outside in [
        "/srv/private/a.md",
        "../private/a.md",
        "..\\private\\a.md",
        "\\abs\\a.md",
        "a\\..\\b",
        "C:\\private\\a.md",
    ] {
        let report = validate_document_path(outside).unwrap_err();
        assert_eq!(code(&report), "path.rejected");
        assert!(!format!("{report:?}{:?}", report.primary().details()).contains("private"));
    }
    for invalid in [
        "",
        "a//b",
        "a/",
        "./a",
        "a/../b",
        "c:a",
        "\\\\host\\a",
        "a\0b",
        ".mdctrl/config",
        "a/.GIT/x",
    ] {
        let report = validate_document_path(invalid).unwrap_err();
        assert_eq!(code(&report), "path.rejected", "{invalid:?}");
    }
    let too_long = "a".repeat(mdctrl_protocol::MAX_PATH_BYTES + 1);
    assert_eq!(
        code(&validate_document_path(&too_long).unwrap_err()),
        "path.rejected"
    );
}

fn details_object(error: &WorkspaceError) -> BTreeMap<String, Value> {
    match error.details() {
        Some(Value::Object(entries)) => entries,
        other => panic!("expected object details, got {other:?}"),
    }
}

#[test]
fn workspace_error_details_follow_contract() {
    assert_eq!(
        WorkspaceError::NotFound.code().as_ref(),
        "workspace.not_found"
    );
    assert!(WorkspaceError::NotFound.details().is_none());
    assert_eq!(
        WorkspaceError::NotInitialized.code().as_ref(),
        "workspace.not_initialized"
    );
    assert!(WorkspaceError::NotInitialized.details().is_none());

    let locked = WorkspaceError::Locked {
        holder: LockHolder {
            pid: 42,
            mode: LockMode::Embedded,
            started_at: Timestamp::from_unix_millis(1).unwrap(),
            protocol_version: ProtocolVersion::CURRENT,
        },
    };
    assert_eq!(locked.code().as_ref(), "workspace.locked");
    let details = details_object(&locked);
    assert_eq!(details.get("pid"), Some(&Value::Integer(42)));
    assert_eq!(
        details.get("mode"),
        Some(&Value::String("embedded".to_owned()))
    );
    assert_eq!(
        details.get("started_at"),
        Some(&Value::String("1970-01-01T00:00:00.001Z".to_owned()))
    );
    assert!(matches!(
        details.get("protocol_version"),
        Some(Value::Object(_))
    ));

    let invalid = WorkspaceError::ConfigInvalid {
        layer: Some(ConfigLayerKind::Local),
        key_path: Some("index.tokenizer".to_owned()),
        reason: "invalid value".to_owned(),
    };
    assert_eq!(invalid.code().as_ref(), "workspace.config_invalid");
    let details = details_object(&invalid);
    assert_eq!(
        details.get("layer"),
        Some(&Value::String("local".to_owned()))
    );
    assert_eq!(
        details.get("key_path"),
        Some(&Value::String("index.tokenizer".to_owned()))
    );
    assert_eq!(
        details.get("reason"),
        Some(&Value::String("invalid value".to_owned()))
    );

    let conflict = WorkspaceError::ConfigConflict {
        base: ConfigFingerprint::new("old").unwrap(),
        current: ConfigFingerprint::new("new").unwrap(),
    };
    assert_eq!(conflict.code().as_ref(), "workspace.config_conflict");
    let details = details_object(&conflict);
    assert_eq!(details.get("base"), Some(&Value::String("old".to_owned())));
    assert_eq!(
        details.get("current"),
        Some(&Value::String("new".to_owned()))
    );

    let forbidden = WorkspaceError::ConfigForbidden {
        layer: ConfigLayerKind::Shared,
        key_path: "workspace.include".to_owned(),
        reason: "not allowed".to_owned(),
    };
    assert_eq!(forbidden.code().as_ref(), "workspace.config_forbidden");
    let details = details_object(&forbidden);
    assert_eq!(
        details.get("layer"),
        Some(&Value::String("shared".to_owned()))
    );
    assert_eq!(
        details.get("key_path"),
        Some(&Value::String("workspace.include".to_owned()))
    );

    let unsupported = WorkspaceError::SchemaUnsupported {
        found: WorkspaceSchemaVersion(3),
        supported: SCHEMA,
    };
    assert_eq!(unsupported.code().as_ref(), "workspace.schema_unsupported");
    let details = details_object(&unsupported);
    assert_eq!(details.get("found"), Some(&Value::Integer(3)));
    assert_eq!(details.get("supported"), Some(&Value::Integer(2)));

    let migrated = WorkspaceError::SchemaMigrationFailed {
        from: WorkspaceSchemaVersion(1),
        to: SCHEMA,
        source: ErrorSource::new(std::io::Error::other("migration failed")),
    };
    assert_eq!(
        migrated.code().as_ref(),
        "workspace.schema_migration_failed"
    );
    let details = details_object(&migrated);
    assert_eq!(details.get("from"), Some(&Value::Integer(1)));
    assert_eq!(details.get("to"), Some(&Value::Integer(2)));
    let source = std::error::Error::source(&migrated).unwrap();
    assert_eq!(source.to_string(), "migration failed");

    let invalid_state = WorkspaceError::StateInvalid {
        reason: "broken".to_owned(),
    };
    assert_eq!(invalid_state.code().as_ref(), "workspace.state_invalid");
    assert_eq!(
        details_object(&invalid_state).get("reason"),
        Some(&Value::String("broken".to_owned()))
    );

    let not_writable = WorkspaceError::NotWritable {
        area: "lock".to_owned(),
    };
    assert_eq!(not_writable.code().as_ref(), "workspace.not_writable");
    assert_eq!(
        details_object(&not_writable).get("area"),
        Some(&Value::String("lock".to_owned()))
    );

    let rejected = WorkspaceError::PathRejected {
        path: Some("docs//a.md".to_owned()),
        reason: "empty segment".to_owned(),
    };
    assert_eq!(rejected.code().as_ref(), "path.rejected");
    let details = details_object(&rejected);
    assert_eq!(
        details.get("path"),
        Some(&Value::String("docs//a.md".to_owned()))
    );
    let hidden = WorkspaceError::PathRejected {
        path: None,
        reason: "outside".to_owned(),
    };
    assert!(!details_object(&hidden).contains_key("path"));
}

#[test]
fn configuration_layers_are_ordered_and_duplicates_fail() {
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
    assert_eq!(assembly.config.layers[1].kind, ConfigLayerKind::Local);
    assert_eq!(assembly.config.workspace, Default::default());

    let repeated = [empty[0].clone(), empty[0].clone()];
    let report = assemble_config(&repeated, &ConfigOverrides::default()).unwrap_err();
    assert_eq!(code(&report), "workspace.config_invalid");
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
