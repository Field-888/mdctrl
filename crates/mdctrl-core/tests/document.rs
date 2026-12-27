//! Document aggregate, metadata, link classification and error behavior.

use std::collections::BTreeMap;

use mdctrl_core::{
    BuiltinTag, CoreError, Document, DocumentError, DocumentLifecycle, DocumentLifecycleState,
    DocumentLink, DocumentMetadata, DocumentObservation, DocumentState, LinkKind, LinkResolution,
    ObservationSource, ResolvedTarget, TagSet,
};
use mdctrl_protocol::{
    AnchorId, ByteSize, DocumentFingerprint, DocumentPath, DocumentRevision, DocumentVersion,
    SourcePosition, SourceSpan, Timestamp, Value,
};

fn timestamp(millis: i64) -> Timestamp {
    Timestamp::from_unix_millis(millis).unwrap()
}

fn version(fingerprint: &str, revision: u64) -> DocumentVersion {
    DocumentVersion {
        fingerprint: DocumentFingerprint::new(fingerprint).unwrap(),
        revision: DocumentRevision(revision),
    }
}

fn metadata(
    title: Option<&str>,
    lifecycle: DocumentLifecycleState,
    tags: &[&str],
) -> DocumentMetadata {
    let classification =
        TagSet::classify(&tags.iter().map(|tag| (*tag).to_owned()).collect::<Vec<_>>());
    DocumentMetadata {
        title: title.map(str::to_owned),
        tags: classification.tags,
        lifecycle: DocumentLifecycle {
            state: lifecycle,
            reviewed_at: Some(timestamp(2)),
            owner: Some("owner".to_owned()),
        },
        frontmatter: BTreeMap::from([("title".to_owned(), Value::String("t".to_owned()))]),
    }
}

fn observation(
    path: &str,
    state: DocumentState,
    version: Option<DocumentVersion>,
    size: Option<u64>,
    modified_at: Option<i64>,
    metadata: Option<DocumentMetadata>,
    millis: i64,
) -> DocumentObservation {
    DocumentObservation {
        path: DocumentPath::new(path).unwrap(),
        state,
        version,
        size: size.map(ByteSize),
        modified_at: modified_at.map(timestamp),
        metadata,
        observed_at: timestamp(millis),
        source: ObservationSource::Watch,
    }
}

fn span(line: u32, start: u32, end: u32) -> SourceSpan {
    SourceSpan::new(
        SourcePosition::new(line, start).unwrap(),
        SourcePosition::new(line, end).unwrap(),
    )
    .unwrap()
}

#[test]
fn observation_merge_matrix_preserves_and_clears_fields() {
    let first = observation(
        "docs/a.md",
        DocumentState::Present,
        Some(version("fp-1", 1)),
        Some(12),
        Some(100),
        Some(metadata(
            Some("标题"),
            DocumentLifecycleState::Review,
            &["design"],
        )),
        10,
    );
    let mut document = Document::from_observation(&first);
    assert_eq!(document.path().as_str(), "docs/a.md");
    assert_eq!(document.state(), DocumentState::Present);
    assert_eq!(document.version(), Some(&version("fp-1", 1)));
    assert_eq!(document.size(), Some(ByteSize(12)));
    assert_eq!(document.modified_at(), Some(&timestamp(100)));
    assert_eq!(document.metadata().title.as_deref(), Some("标题"));

    let present_clears = observation(
        "docs/a.md",
        DocumentState::Present,
        None,
        None,
        None,
        None,
        11,
    );
    document.observe(&present_clears);
    assert_eq!(document.state(), DocumentState::Present);
    assert!(document.version().is_none());
    assert!(document.size().is_none());
    assert!(document.modified_at().is_none());
    assert_eq!(document.metadata(), &DocumentMetadata::default());

    let restored = observation(
        "docs/a.md",
        DocumentState::Present,
        Some(version("fp-2", 2)),
        Some(20),
        Some(200),
        Some(metadata(
            Some("新标题"),
            DocumentLifecycleState::Confirmed,
            &["guide"],
        )),
        12,
    );
    document.observe(&restored);
    assert_eq!(document.version(), Some(&version("fp-2", 2)));
    assert_eq!(document.metadata().title.as_deref(), Some("新标题"));

    for state in [
        DocumentState::Unreadable,
        DocumentState::Unknown,
        DocumentState::Deleted,
        DocumentState::Unreadable,
    ] {
        document.observe(&observation(
            "different/path.md",
            state,
            Some(version("ignored", 9)),
            Some(999),
            Some(999),
            Some(DocumentMetadata::default()),
            20,
        ));
        assert_eq!(document.state(), state);
        assert_eq!(document.path().as_str(), "docs/a.md");
        assert_eq!(document.version(), Some(&version("fp-2", 2)));
        assert_eq!(document.size(), Some(ByteSize(20)));
        assert_eq!(document.modified_at(), Some(&timestamp(200)));
        assert_eq!(document.metadata().title.as_deref(), Some("新标题"));
    }

    let initial_unreadable = Document::from_observation(&observation(
        "docs/b.md",
        DocumentState::Unreadable,
        Some(version("ignored", 1)),
        Some(5),
        Some(5),
        Some(metadata(
            Some("ignored"),
            DocumentLifecycleState::Draft,
            &["note"],
        )),
        1,
    ));
    assert_eq!(initial_unreadable.state(), DocumentState::Unreadable);
    assert!(initial_unreadable.version().is_none());
    assert!(initial_unreadable.size().is_none());
    assert!(initial_unreadable.modified_at().is_none());
    assert_eq!(initial_unreadable.metadata(), &DocumentMetadata::default());
    let summary = initial_unreadable.summary();
    assert!(summary.title.is_none());
    assert!(summary.version.is_none());
    assert!(summary.size.is_none());
    assert!(summary.modified_at.is_none());
    assert_eq!(summary.state, DocumentState::Unreadable);
    assert_eq!(summary.lifecycle.state, DocumentLifecycleState::Unknown);
    assert!(summary.tags.builtin.is_none());
    assert!(summary.tags.custom.is_empty());

    let summary = document.summary();
    assert_eq!(summary.path.as_str(), "docs/a.md");
    assert_eq!(summary.title.as_deref(), Some("新标题"));
    assert_eq!(summary.state, DocumentState::Unreadable);
    assert_eq!(summary.version, Some(version("fp-2", 2)));
    assert_eq!(summary.size, Some(ByteSize(20)));
    assert_eq!(summary.modified_at, Some(timestamp(200)));
    assert_eq!(summary.lifecycle.state, DocumentLifecycleState::Confirmed);
    assert_eq!(
        summary.tags,
        TagSet {
            builtin: Some(BuiltinTag::Guide),
            custom: Vec::new()
        }
    );
}

#[test]
fn exact_version_compares_only_fingerprints() {
    let document = Document::from_observation(&observation(
        "docs/a.md",
        DocumentState::Present,
        Some(version("fp-1", 7)),
        None,
        None,
        None,
        0,
    ));
    assert!(document.check_exact_version(&version("fp-1", 99)).is_ok());
    let error = document
        .check_exact_version(&version("fp-2", 1))
        .unwrap_err();
    assert_eq!(error.primary().code().as_ref(), "document.version_mismatch");
    let details = format!("{:?}", error.primary().details());
    assert!(details.contains("fp-1"));
    assert!(details.contains("fp-2"));
    assert!(details.contains("revision"));

    let unreadable = Document::from_observation(&observation(
        "docs/a.md",
        DocumentState::Unreadable,
        None,
        None,
        None,
        None,
        0,
    ));
    let error = unreadable
        .check_exact_version(&version("fp-1", 1))
        .unwrap_err();
    assert_eq!(error.primary().code().as_ref(), "document.version_mismatch");
    let details = error.primary().details().unwrap();
    let Value::Object(fields) = details else {
        panic!("details must be an object");
    };
    assert!(fields.contains_key("expected"));
    assert!(!fields.contains_key("current"));
}

#[test]
fn tags_and_lifecycle_follow_normalization_rules() {
    let raw = [
        " Overview ",
        "DESIGN",
        "design",
        " guide ",
        "reference",
        "operations",
        "policy",
        "release",
        "note",
    ];
    let classified = TagSet::classify(&raw.map(str::to_owned));
    assert_eq!(classified.tags.builtin, Some(BuiltinTag::Overview));
    assert_eq!(
        classified.ignored_builtin,
        [
            BuiltinTag::Design,
            BuiltinTag::Design,
            BuiltinTag::Guide,
            BuiltinTag::Reference,
            BuiltinTag::Operations,
            BuiltinTag::Policy,
            BuiltinTag::Release,
            BuiltinTag::Note,
        ]
    );
    assert!(classified.tags.custom.is_empty());

    let raw_custom = [
        " My_Tag  Name ",
        "my-tag-name",
        "__",
        "中文 标签",
        "_Design_",
        "custom--tag",
        "CUSTOM__TAG",
        "note_",
        "",
    ];
    let classified = TagSet::classify(&raw_custom.map(str::to_owned));
    assert_eq!(classified.tags.builtin, None);
    assert_eq!(
        classified.tags.custom,
        ["my-tag-name", "中文-标签", "custom-tag"]
    );
    assert!(classified.ignored_builtin.is_empty());

    let lifecycle = DocumentLifecycle::normalize(
        Some("  CoNfIrMeD "),
        Some(timestamp(5)),
        Some("owner".to_owned()),
    );
    assert_eq!(lifecycle.state, DocumentLifecycleState::Confirmed);
    assert_eq!(lifecycle.reviewed_at, Some(timestamp(5)));
    assert_eq!(lifecycle.owner.as_deref(), Some("owner"));
    for (raw, expected) in [
        (Some("draft"), DocumentLifecycleState::Draft),
        (Some("Review"), DocumentLifecycleState::Review),
        (Some("archived"), DocumentLifecycleState::Archived),
        (Some(""), DocumentLifecycleState::Unknown),
        (Some("invalid"), DocumentLifecycleState::Unknown),
        (None, DocumentLifecycleState::Unknown),
    ] {
        assert_eq!(
            DocumentLifecycle::normalize(raw, None, None).state,
            expected
        );
    }
}

#[test]
fn link_classification_covers_every_resolution() {
    let raw_target = "docs/b.md#part".to_owned();
    let source_span = span(2, 3, 9);
    let anchor = AnchorId::new("part").unwrap();
    let path = DocumentPath::new("docs/b.md").unwrap();
    let classify = |target: ResolvedTarget,
                    resolved_path: Option<DocumentPath>,
                    link_anchor: Option<AnchorId>,
                    anchor_exists: bool| {
        DocumentLink::classify(
            raw_target.clone(),
            link_anchor,
            source_span,
            LinkResolution {
                target,
                resolved_path,
                anchor_exists,
            },
        )
    };

    let external = classify(
        ResolvedTarget::External,
        Some(path.clone()),
        Some(anchor.clone()),
        true,
    );
    assert_eq!(external.kind, LinkKind::External);
    assert!(external.anchor.is_none() && external.resolved_path.is_none());
    assert_eq!(external.target, raw_target);
    assert_eq!(external.source_span, source_span);

    let document = classify(ResolvedTarget::Document, Some(path.clone()), None, false);
    assert_eq!(document.kind, LinkKind::Document);
    assert_eq!(document.resolved_path, Some(path.clone()));
    assert!(document.anchor.is_none());

    let document_anchor = classify(
        ResolvedTarget::Document,
        Some(path.clone()),
        Some(anchor.clone()),
        true,
    );
    assert_eq!(document_anchor.kind, LinkKind::Document);
    assert_eq!(document_anchor.anchor, Some(anchor.clone()));
    assert_eq!(document_anchor.resolved_path, Some(path.clone()));

    let missing_anchor = classify(
        ResolvedTarget::Document,
        Some(path.clone()),
        Some(anchor.clone()),
        false,
    );
    assert_eq!(missing_anchor.kind, LinkKind::Unresolved);
    assert!(missing_anchor.anchor.is_none() && missing_anchor.resolved_path.is_none());

    let missing_path = classify(ResolvedTarget::Document, None, Some(anchor.clone()), true);
    assert_eq!(missing_path.kind, LinkKind::Unresolved);
    let resource = classify(
        ResolvedTarget::Resource,
        Some(path.clone()),
        Some(anchor.clone()),
        true,
    );
    assert_eq!(resource.kind, LinkKind::Resource);
    assert!(resource.anchor.is_none());
    assert_eq!(resource.resolved_path, Some(path.clone()));
    let resource_without_path = classify(ResolvedTarget::Resource, None, Some(anchor), true);
    assert_eq!(resource_without_path.kind, LinkKind::Unresolved);

    for target in [
        ResolvedTarget::Directory,
        ResolvedTarget::Missing,
        ResolvedTarget::Internal,
        ResolvedTarget::OutsideWorkspace,
        ResolvedTarget::Invalid,
    ] {
        let link = classify(target, Some(path.clone()), None, true);
        assert_eq!(link.kind, LinkKind::Unresolved);
        assert!(link.anchor.is_none() && link.resolved_path.is_none());
        assert_eq!(link.target, raw_target);
        assert_eq!(link.source_span, source_span);
    }
}

#[test]
fn document_errors_map_codes_and_details() {
    let path = DocumentPath::new("docs/a.md").unwrap();
    let cases = [
        (
            DocumentError::NotFound { path: path.clone() },
            "document.not_found",
        ),
        (
            DocumentError::Unreadable {
                path: path.clone(),
                reason: "permission denied".to_owned(),
            },
            "document.unreadable",
        ),
        (
            DocumentError::StateUnknown { path: path.clone() },
            "document.state_unknown",
        ),
        (
            DocumentError::VersionMismatch {
                expected: version("fp-1", 1),
                current: Some(version("fp-2", 2)),
            },
            "document.version_mismatch",
        ),
    ];
    for (error, code) in cases {
        assert_eq!(error.code().as_ref(), code);
        assert!(error.details().is_some());
    }
    let unreadable = DocumentError::Unreadable {
        path,
        reason: "permission denied".to_owned(),
    };
    let Value::Object(fields) = unreadable.details().unwrap() else {
        panic!("details must be an object");
    };
    assert_eq!(
        fields.get("reason"),
        Some(&Value::String("permission denied".to_owned()))
    );
    let mismatch = DocumentError::VersionMismatch {
        expected: version("fp-1", 1),
        current: Some(version("fp-2", 2)),
    };
    let Value::Object(fields) = mismatch.details().unwrap() else {
        panic!("details must be an object");
    };
    assert!(fields.contains_key("expected"));
    assert!(fields.contains_key("current"));
}
