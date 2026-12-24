//! Agreements with the protocol crate that every direction relies on.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Debug;

use mdctrl_protocol::domain::common::{LinkKind, Severity};
use mdctrl_protocol::domain::document::{self, *};
use mdctrl_protocol::domain::index::{self, *};
use mdctrl_protocol::domain::search::{self, *};
use mdctrl_protocol::domain::view::*;
use mdctrl_protocol::domain::workspace::{self, *};
use mdctrl_protocol::runtime::{Accepted, JobInfo, JobProgress, JobState, ThemeMode};
use mdctrl_protocol::*;

const TIME: &str = "2026-12-23T08:00:00.123Z";

fn time() -> Timestamp {
    Timestamp::new(TIME).unwrap()
}

fn path(text: &str) -> DocumentPath {
    DocumentPath::new(text).unwrap()
}

fn span(start: (u32, u32), end: (u32, u32)) -> SourceSpan {
    let position = |(line, column)| SourcePosition::new(line, column).unwrap();
    SourceSpan::new(position(start), position(end)).unwrap()
}

fn version() -> DocumentVersion {
    DocumentVersion {
        fingerprint: DocumentFingerprint::new(format!("sha256:{}", "ab".repeat(32))).unwrap(),
        revision: DocumentRevision(7),
    }
}

fn page() -> PageRequest {
    PageRequest {
        offset: 100,
        limit: 50,
    }
}

fn page_info() -> PageInfo {
    PageInfo {
        truncated: true,
        total: Some(151),
    }
}

fn region() -> ScanFailedRegion {
    ScanFailedRegion {
        path: path("docs/私有"),
        reason: CoverageReason::PermissionDenied,
    }
}

fn coverage() -> IndexCoverage {
    IndexCoverage {
        complete: false,
        failed_regions: vec![region()],
        updated_at: time(),
    }
}

fn summary() -> DocumentSummary {
    DocumentSummary {
        path: path("docs/中文 指南.md"),
        title: Some("指南：检索".to_owned()),
        state: DocumentState::Present,
        version: Some(version()),
        size: Some(ByteSize(1234)),
        modified_at: Some(time()),
        lifecycle: DocumentLifecycle {
            state: DocumentLifecycleState::Confirmed,
            reviewed_at: Some(time()),
            owner: Some("张三".to_owned()),
        },
        tags: vec!["design".to_owned(), "检索".to_owned()],
    }
}

fn error(code: &ErrorCode) -> ErrorInfo {
    ErrorInfo {
        code: code.clone(),
        message: "failed".to_owned(),
        retryable: true,
        details: Some(Value::Object(BTreeMap::from([(
            "reason".to_owned(),
            Value::String("原因".to_owned()),
        )]))),
        hint: Some("retry".to_owned()),
    }
}

/// Collects the strings that enumerations and tags produce, to check their spelling.
fn assert_wire_names(value: &Value) {
    match value {
        Value::Object(entries) => {
            for (key, value) in entries {
                let is_snake = key
                    .bytes()
                    .all(|byte| matches!(byte, b'a'..=b'z' | b'0'..=b'9' | b'_'));
                assert!(is_snake, "field {key}");
                if let (Value::String(text), "state" | "kind" | "reason" | "mode") =
                    (value, key.as_str())
                {
                    assert_eq!(text, &text.to_lowercase(), "value of {key}");
                }
                assert_wire_names(value);
            }
        }
        Value::Array(items) => items.iter().for_each(assert_wire_names),
        _ => {}
    }
}

/// Sends the payloads and every declared error through the codec and its JSON form.
fn round_trip<P: Primitive>(request: P::Request, reply: P::Reply) -> String
where
    P::Request: Clone + Debug + PartialEq,
    P::Reply: Clone + Debug + PartialEq,
{
    let descriptor = P::descriptor();
    let request = Request {
        id: RequestId::new("r-1").unwrap(),
        primitive: descriptor.id.clone(),
        meta: None,
        payload: request,
    };
    let wire = codec::encode_request::<P>(request.clone()).unwrap();
    assert_wire_names(&wire.payload);
    let wire: WireRequest = codec::decode_json(&codec::encode_json(&wire).unwrap()).unwrap();
    assert_eq!(codec::decode_request::<P>(&wire).unwrap(), request);

    let warning = Warning {
        code: ErrorCode::new("history.lagged").unwrap(),
        message: "history is behind".to_owned(),
        details: None,
    };
    let mut replies = vec![
        Reply::success(reply.clone()),
        Reply::success(reply).with_warnings(vec![warning]),
    ];
    assert!(!descriptor.errors.is_empty());
    for code in &descriptor.errors {
        let related = error(code)
            .with_related(vec![error(&descriptor.errors[0])])
            .unwrap();
        replies.push(Reply::failure(related));
    }
    for reply in replies {
        let response = Response {
            id: RequestId::new("r-1").unwrap(),
            primitive: descriptor.id.clone(),
            meta: None,
            reply,
        };
        let wire = codec::encode_response::<P>(response.clone()).unwrap();
        if let Some(data) = wire.reply.data() {
            assert_wire_names(data);
        }
        let wire: WireResponse = codec::decode_json(&codec::encode_json(&wire).unwrap()).unwrap();
        assert_eq!(codec::decode_response::<P>(&wire).unwrap(), response);
    }
    descriptor.id.to_string()
}

fn view() -> View {
    let formula = ResourceId::new("res-1").unwrap();
    View {
        document: path("docs/a.md"),
        version: version(),
        viewport: Viewport {
            start_line: 0,
            height: 24,
            width: 40,
        },
        total_lines: 80,
        lines: vec![ViewLine {
            block_id: BlockId::new("b1").unwrap(),
            kind: LineKind::TableRow,
            display_width: 8,
            source_span: Some(span((1, 1), (1, 9))),
            media_id: Some(formula.clone()),
            spans: vec![Span {
                text: "中文，a".to_owned(),
                style_token: tokens::LINK,
                emphasis: Some(true),
                strong: Some(false),
                strikethrough: None,
                code: Some(true),
                display_width: 7,
                source_span: Some(span((1, 1), (1, 5))),
                anchor: Some(AnchorId::new("标题").unwrap()),
                link: Some(ViewLink {
                    target: "b.md#节".to_owned(),
                    kind: LinkKind::Document,
                    anchor: Some(AnchorId::new("节").unwrap()),
                    resolved_path: Some(path("docs/b.md")),
                }),
            }],
        }],
        media: vec![MediaDescriptor {
            id: formula,
            kind: MediaKind::Mermaid,
            state: MediaState::Failed,
            alt: Some("流程图".to_owned()),
            reserved: MediaExtent {
                columns: 40,
                rows: 3,
            },
            actual: None,
            fallback: Some(MediaFallback::Source("graph LR".to_owned())),
        }],
        diagnostics: vec![ViewDiagnostic {
            severity: Severity::Warning,
            code: ErrorCode::new("media.unavailable").unwrap(),
            message: "no renderer".to_owned(),
            source_span: Some(span((3, 1), (5, 4))),
            related: vec![span((6, 1), (6, 2))],
        }],
    }
}

#[test]
fn every_service_payload_survives_the_codec() {
    let accepted = Accepted {
        job_id: JobId::new("job-3").unwrap(),
    };
    let covered = [
        round_trip::<WorkspaceStatusPrimitive>(
            WorkspaceStatusRequest {},
            WorkspaceStatus {
                workspace_id: WorkspaceId::new("ws-0123456789abcdef").unwrap(),
                schema_version: WorkspaceSchemaVersion(1),
                state: WorkspaceState::LocalOnly,
                display_name: "知识库".to_owned(),
                config_summary: ConfigSummary {
                    sections: vec!["workspace".to_owned()],
                    warnings: vec![ConfigWarning {
                        layer: ConfigLayerKind::Shared,
                        key_path: "index.unknown".to_owned(),
                        kind: ConfigWarningKind::ReloadFailed,
                        message: Some("kept the previous values".to_owned()),
                    }],
                },
                scan_summary: ScanSummary {
                    state: ScanState::Incomplete,
                    complete: false,
                    documents: 69,
                    failed_regions: vec![region()],
                    updated_at: time(),
                },
                lock: Some(LockInfo {
                    pid: 42,
                    mode: LockMode::Embedded,
                    started_at: time(),
                    protocol_version: ProtocolVersion::CURRENT,
                }),
            },
        ),
        round_trip::<DocumentListPrimitive>(
            DocumentListRequest {
                prefix: Some("docs/".to_owned()),
                page: page(),
            },
            DocumentListReply {
                documents: vec![summary()],
                page: page_info(),
                scan_complete: true,
                scan_updated_at: time(),
            },
        ),
        round_trip::<DocumentMetadataPrimitive>(
            DocumentMetadataRequest {
                path: path("docs/a.md"),
            },
            DocumentMetadata {
                summary: summary(),
                frontmatter: BTreeMap::from([
                    ("owner".to_owned(), Value::String("张三".to_owned())),
                    ("order".to_owned(), Value::Integer(-3)),
                    ("ratio".to_owned(), Value::Float(0.5)),
                    ("empty".to_owned(), Value::Null),
                    (
                        "list".to_owned(),
                        Value::Array(vec![Value::Bool(true), Value::Object(BTreeMap::new())]),
                    ),
                ]),
            },
        ),
        round_trip::<DocumentOutlinePrimitive>(
            DocumentOutlineRequest {
                path: path("docs/a.md"),
            },
            DocumentOutline {
                version: version(),
                nodes: vec![OutlineNode {
                    level: 2,
                    title: "检索".to_owned(),
                    anchor: AnchorId::new("检索").unwrap(),
                    block_id: Some(BlockId::new("b7").unwrap()),
                    source_span: span((9, 1), (9, 6)),
                }],
            },
        ),
        round_trip::<DocumentViewPrimitive>(
            DocumentViewRequest {
                path: path("docs/a.md"),
                viewport: view().viewport,
                version: Some(version()),
                theme_mode: Some(ThemeMode::Dark),
                source_position: None,
                source_span: Some(span((1, 2), (3, 4))),
            },
            view(),
        ),
        round_trip::<DocumentLinksPrimitive>(
            DocumentLinksRequest {
                path: path("docs/a.md"),
                page: page(),
            },
            DocumentLinks {
                links: vec![DocumentLink {
                    target: "../外部.md".to_owned(),
                    kind: LinkKind::Unresolved,
                    anchor: Some(AnchorId::new("x").unwrap()),
                    source_span: span((7, 77), (7, 95)),
                    resolved_path: Some(path("外部.md")),
                }],
                page: page_info(),
                index_version: IndexVersion(9),
            },
        ),
        round_trip::<DocumentBacklinksPrimitive>(
            DocumentBacklinksRequest {
                path: path("docs/a.md"),
                page: page(),
            },
            DocumentBacklinks {
                backlinks: vec![Backlink {
                    source: path("README.md"),
                    source_span: span((1, 1), (1, 3)),
                    anchor: None,
                }],
                page: page_info(),
                index_version: IndexVersion(9),
            },
        ),
        round_trip::<SearchQueryPrimitive>(
            SearchQueryRequest {
                query: "中文 \"检索\"".to_owned(),
                path: Some("docs/".to_owned()),
                page: page(),
            },
            SearchQueryReply {
                hits: vec![SearchHit {
                    path: path("docs/devPlan.md"),
                    title: Some("计划".to_owned()),
                    score: 1.25,
                    snippet: SearchSnippet {
                        text: "中文检索".to_owned(),
                        source_span: span((85, 16), (85, 20)),
                        highlights: vec![span((85, 16), (85, 20))],
                    },
                }],
                page: page_info(),
                index_version: IndexVersion(9),
            },
        ),
        round_trip::<SearchFindPrimitive>(
            SearchFindRequest {
                pattern: "devplan".to_owned(),
                path: None,
                page: page(),
            },
            SearchFindReply {
                hits: vec![FindHit {
                    path: path("docs/devPlan.md"),
                    title: None,
                    score: Some(96.0),
                }],
                page: page_info(),
                index_version: IndexVersion(9),
            },
        ),
        round_trip::<IndexStatusPrimitive>(
            IndexStatusRequest {},
            IndexStatus {
                state: IndexState::Stale,
                task: Some(IndexTask {
                    kind: IndexTaskKind::Rebuilding,
                    job_id: accepted.job_id.clone(),
                    progress: IndexTaskProgress {
                        done: 3,
                        total: Some(69),
                        phase: Some("extract".to_owned()),
                    },
                }),
                index_version: IndexVersion(9),
                documents: 69,
                updated_at: time(),
                coverage: coverage(),
                last_error: Some(error(&index::errors::FAILED)),
            },
        ),
        round_trip::<IndexUpdatePrimitive>(
            IndexUpdateRequest {
                paths: Some(vec![path("docs/a.md"), path("b.md")]),
            },
            accepted.clone(),
        ),
        round_trip::<IndexRebuildPrimitive>(IndexRebuildRequest {}, accepted),
    ];
    let declared: BTreeSet<_> = [
        workspace::descriptors(),
        document::descriptors(),
        search::descriptors(),
        index::descriptors(),
    ]
    .into_iter()
    .flatten()
    .map(|descriptor| descriptor.id.to_string())
    .collect();
    assert_eq!(declared.len(), 12);
    assert_eq!(BTreeSet::from(covered), declared);
}

#[test]
fn job_results_survive_the_codec() {
    let result = IndexJobResult {
        state: IndexState::Ready,
        index_version: IndexVersion(10),
        updated: 3,
        skipped: 66,
        errors: 0,
        coverage: coverage(),
    };
    let encoded = codec::encode_job_result::<IndexUpdatePrimitive>(result.clone()).unwrap();
    assert_wire_names(&encoded);
    let job = JobInfo {
        job_id: JobId::new("job-1").unwrap(),
        primitive: IndexUpdatePrimitive::descriptor().id.clone(),
        state: JobState::Succeeded,
        progress: JobProgress::default(),
        result: Some(encoded),
    };
    let job: JobInfo = codec::decode_json(&codec::encode_json(&job).unwrap()).unwrap();
    let decoded = codec::decode_job_result::<IndexUpdatePrimitive>(&job).unwrap();
    assert_eq!(decoded, result);
}

#[test]
fn timestamps_convert_both_ways_within_their_range() {
    let first = -62_135_596_800_000;
    let last = 253_402_300_799_999;
    for (millis, text) in [
        (-1, "1969-12-31T23:59:59.999Z"),
        (0, "1970-01-01T00:00:00.000Z"),
        (1, "1970-01-01T00:00:00.001Z"),
        (951_782_400_000, "2000-02-29T00:00:00.000Z"),
        (1_709_251_199_999, "2024-02-29T23:59:59.999Z"),
        (first, "0001-01-01T00:00:00.000Z"),
        (last, "9999-12-31T23:59:59.999Z"),
    ] {
        let timestamp = Timestamp::from_unix_millis(millis).unwrap();
        assert_eq!(timestamp.as_str(), text);
        assert_eq!(Timestamp::new(text).unwrap().unix_millis().unwrap(), millis);
    }
    assert!(Timestamp::from_unix_millis(first - 1).is_err());
    assert!(Timestamp::from_unix_millis(last + 1).is_err());
    for text in [
        "",
        "1970-01-01",
        "1970-01-01T00:00:00Z",
        "1970-01-01T00:00:00.000+08:00",
        "1970-01-01t00:00:00.000z",
        "2023-02-29T00:00:00.000Z",
        "1900-02-29T00:00:00.000Z",
        "2024-13-01T00:00:00.000Z",
        "2024-01-01T24:00:00.000Z",
        "2024-01-01T00:00:60.000Z",
        "0000-01-01T00:00:00.000Z",
        "10000-01-01T00:00:00.000Z",
        "１970-01-01T00:00:00.000Z",
    ] {
        assert!(Timestamp::new(text).is_err(), "{text}");
    }
}
