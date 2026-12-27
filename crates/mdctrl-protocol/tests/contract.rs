//! Contract tests that use only the public protocol API.

use std::collections::{BTreeMap, BTreeSet};

use mdctrl_protocol::codec::{
    decode_job_result, decode_json, decode_request, decode_response, encode_job_result,
    encode_json, encode_request, encode_response, encode_value,
};
use mdctrl_protocol::domain::document::{
    DocumentListPrimitive, DocumentListReply, DocumentListRequest, DocumentState,
    DocumentViewPrimitive, DocumentViewRequest,
};
use mdctrl_protocol::domain::index::{
    IndexCoverage, IndexJobResult, IndexRebuildPrimitive, IndexState, IndexUpdatePrimitive,
};
use mdctrl_protocol::domain::{document, history, index, search, workspace};
use mdctrl_protocol::runtime::{
    self, ImageProtocol, JobInfo, JobProgress, JobState, PingPrimitive, PingRequest, ThemeMode,
};
use mdctrl_protocol::{
    DocumentPath, ErrorInfo, EventScope, Execution, IndexVersion, JobId, PageInfo, PageRequest,
    Primitive, PrimitiveDescriptor, PrimitiveId, PrimitiveKind, PrimitiveRegistry, ProtocolError,
    Reply, Request, RequestId, RequestMeta, Response, ResponseMeta, SourcePosition, SourceSpan,
    Timestamp, Validate, Value, ViewGeneration, Viewport, Warning, WireRequest,
};

const CONTROL_IDS: [&str; 9] = [
    "runtime.cancel",
    "runtime.catalog",
    "runtime.hello",
    "runtime.job.cancel",
    "runtime.job.status",
    "runtime.ping",
    "runtime.status",
    "runtime.subscribe",
    "runtime.unsubscribe",
];

const SERVICE_IDS: [&str; 12] = [
    "document.backlinks",
    "document.links",
    "document.list",
    "document.metadata",
    "document.outline",
    "document.view",
    "index.rebuild",
    "index.status",
    "index.update",
    "search.find",
    "search.query",
    "workspace.status",
];

fn service_descriptors() -> impl Iterator<Item = &'static PrimitiveDescriptor> {
    [
        workspace::descriptors(),
        document::descriptors(),
        search::descriptors(),
        index::descriptors(),
    ]
    .into_iter()
    .flatten()
    .copied()
}

fn request<P: Primitive>(payload: P::Request, meta: Option<RequestMeta>) -> Request<P::Request> {
    Request {
        id: RequestId::new("r-1").unwrap(),
        primitive: P::descriptor().id.clone(),
        meta,
        payload,
    }
}

fn response<P: Primitive>(reply: Reply<P::Reply>) -> Response<P::Reply> {
    Response {
        id: RequestId::new("r-1").unwrap(),
        primitive: P::descriptor().id.clone(),
        meta: Some(ResponseMeta {
            generation: Some(ViewGeneration(7)),
        }),
        reply,
    }
}

fn position(line: u32, column: u32) -> SourcePosition {
    SourcePosition::new(line, column).unwrap()
}

#[test]
fn built_in_descriptors_match_the_mvp1_catalog() {
    let control: BTreeSet<_> = runtime::descriptors()
        .iter()
        .map(|descriptor| descriptor.id.to_string())
        .collect();
    let service: BTreeSet<_> = service_descriptors()
        .map(|descriptor| descriptor.id.to_string())
        .collect();
    assert_eq!(control, CONTROL_IDS.map(String::from).into());
    assert_eq!(service, SERVICE_IDS.map(String::from).into());

    let mut registry = PrimitiveRegistry::new();
    for descriptor in runtime::descriptors()
        .iter()
        .copied()
        .chain(service_descriptors())
    {
        registry.register(descriptor.clone()).unwrap();
    }
    assert_eq!(registry.catalog().len(), 21);
    assert!(registry.catalog().is_sorted_by(|a, b| a.id < b.id));

    let jobs: Vec<_> = registry
        .descriptors()
        .filter(|descriptor| descriptor.execution == Execution::Job)
        .map(|descriptor| descriptor.id.to_string())
        .collect();
    assert_eq!(jobs, ["index.rebuild", "index.update"]);
}

#[test]
fn registry_rejects_duplicates_and_invalid_descriptors() {
    let mut registry = PrimitiveRegistry::new();
    let descriptor = DocumentViewPrimitive::descriptor();
    registry.register(descriptor.clone()).unwrap();
    assert!(registry.register(descriptor.clone()).is_err());
    assert!(registry.unregister(&descriptor.id).is_some());
    assert!(registry.unregister(&descriptor.id).is_none());

    let mut wrong_kind = descriptor.clone();
    wrong_kind.kind = PrimitiveKind::Control;
    assert!(registry.register(wrong_kind).is_err());
    let mut without_access = descriptor.clone();
    without_access.access = None;
    assert!(registry.register(without_access).is_err());
    let mut repeated = descriptor.clone();
    repeated.errors.push(repeated.errors[0].clone());
    assert!(registry.register(repeated).is_err());
    assert_eq!(registry.descriptors().count(), 0);
}

#[test]
fn descriptors_round_trip_as_json() {
    for descriptor in runtime::descriptors()
        .iter()
        .copied()
        .chain(service_descriptors())
    {
        let bytes = encode_json(descriptor).unwrap();
        assert_eq!(
            &decode_json::<PrimitiveDescriptor>(&bytes).unwrap(),
            descriptor
        );
    }
}

#[test]
fn typed_requests_round_trip_and_keep_their_meta() {
    let meta = RequestMeta {
        generation: Some(ViewGeneration(7)),
        timeout_ms: None,
        idempotency_key: Some("key".to_owned()),
    };
    let payload = DocumentViewRequest {
        path: DocumentPath::new("docs/指南.md").unwrap(),
        viewport: Viewport {
            start_line: 0,
            height: 24,
            width: 80,
        },
        version: None,
        theme_mode: Some(ThemeMode::Dark),
        source_position: Some(position(3, 1)),
        source_span: None,
    };
    let typed = request::<DocumentViewPrimitive>(payload, Some(meta));
    let wire = encode_request::<DocumentViewPrimitive>(typed.clone()).unwrap();
    let bytes = encode_json(&wire).unwrap();
    let decoded: WireRequest = decode_json(&bytes).unwrap();
    assert_eq!(
        decode_request::<DocumentViewPrimitive>(&decoded).unwrap(),
        typed
    );

    let ping = encode_request::<PingPrimitive>(request::<PingPrimitive>(PingRequest {}, None));
    assert_eq!(
        String::from_utf8(encode_json(&ping.unwrap()).unwrap()).unwrap(),
        r#"{"id":"r-1","primitive":"runtime.ping","payload":{}}"#
    );
}

#[test]
fn mismatched_or_invalid_payloads_are_rejected() {
    let ping = encode_request::<PingPrimitive>(request::<PingPrimitive>(PingRequest {}, None));
    let mut wire = ping.unwrap();
    assert!(matches!(
        decode_request::<DocumentViewPrimitive>(&wire),
        Err(ProtocolError::InvalidMessage { .. })
    ));

    wire.primitive = DocumentViewPrimitive::descriptor().id.clone();
    let error = decode_request::<DocumentViewPrimitive>(&wire).unwrap_err();
    assert_eq!(error.code().as_ref(), "protocol.invalid_message");

    let conflicting = DocumentViewRequest {
        path: DocumentPath::new("a.md").unwrap(),
        viewport: Viewport {
            start_line: 0,
            height: 1,
            width: 1,
        },
        version: None,
        theme_mode: None,
        source_position: Some(position(1, 1)),
        source_span: Some(SourceSpan::new(position(1, 1), position(1, 2)).unwrap()),
    };
    assert!(conflicting.validate().is_err());
    assert!(
        encode_request::<DocumentViewPrimitive>(request::<DocumentViewPrimitive>(
            conflicting,
            None
        ))
        .is_err()
    );
    let empty_key = RequestMeta {
        idempotency_key: Some(String::new()),
        ..RequestMeta::default()
    };
    assert!(empty_key.validate().is_err());
    assert!(decode_json::<Value>(b"1 2").is_err());
}

#[test]
fn path_prefixes_are_not_part_of_payload_validation() {
    let payload = DocumentListRequest {
        prefix: Some("../docs".to_owned()),
        page: PageRequest {
            offset: 0,
            limit: 10,
        },
    };
    let wire =
        encode_request::<DocumentListPrimitive>(request::<DocumentListPrimitive>(payload, None))
            .unwrap();
    let decoded = decode_request::<DocumentListPrimitive>(&wire).unwrap();
    let prefix = decoded.payload.prefix.unwrap();
    assert!(mdctrl_protocol::validate::validate_path_prefix(&prefix).is_err());
}

#[test]
fn business_errors_and_warnings_survive_typed_responses() {
    let warning = Warning {
        code: index::warnings::PINYIN_UNSUPPORTED,
        message: "pinyin matching is not available".to_owned(),
        details: None,
    };
    let error = ErrorInfo {
        code: document::errors::PATH_REJECTED,
        message: "path rejected".to_owned(),
        retryable: false,
        details: Some(Value::Object(BTreeMap::from([(
            "path".to_owned(),
            Value::String("docs//".to_owned()),
        )]))),
        hint: None,
    };
    let list = DocumentListReply {
        documents: Vec::new(),
        page: PageInfo {
            truncated: false,
            total: Some(0),
        },
        scan_complete: true,
        scan_updated_at: Timestamp::from_unix_millis(0).unwrap(),
    };
    for reply in [Reply::success(list), Reply::failure(error)] {
        let typed = response::<DocumentListPrimitive>(reply.with_warnings(vec![warning.clone()]));
        let wire = encode_response::<DocumentListPrimitive>(typed.clone()).unwrap();
        let bytes = encode_json(&wire).unwrap();
        let decoded = decode_json(&bytes).unwrap();
        assert_eq!(
            decode_response::<DocumentListPrimitive>(&decoded).unwrap(),
            typed
        );
    }
}

#[test]
fn job_results_decode_only_for_the_primitive_that_started_them() {
    let result = IndexJobResult {
        state: IndexState::Ready,
        index_version: IndexVersion(3),
        updated: 2,
        skipped: 1,
        errors: 0,
        coverage: IndexCoverage {
            complete: true,
            failed_regions: Vec::new(),
            updated_at: Timestamp::from_unix_millis(1).unwrap(),
        },
    };
    let mut job = JobInfo {
        job_id: JobId::new("j-1").unwrap(),
        primitive: IndexUpdatePrimitive::descriptor().id.clone(),
        state: JobState::Succeeded,
        progress: JobProgress::default(),
        result: Some(encode_job_result::<IndexUpdatePrimitive>(result.clone()).unwrap()),
    };
    assert_eq!(
        decode_job_result::<IndexUpdatePrimitive>(&job).unwrap(),
        result
    );
    assert!(decode_job_result::<IndexRebuildPrimitive>(&job).is_err());
    job.result = None;
    assert!(decode_job_result::<IndexUpdatePrimitive>(&job).is_err());
}

#[test]
fn wire_names_and_unknown_values_follow_the_contract() {
    let scope = EventScope::Document(DocumentPath::new("a.md").unwrap());
    assert_eq!(
        encode_json(&scope).unwrap(),
        br#"{"kind":"document","id":"a.md"}"#
    );
    assert_eq!(
        encode_json(&EventScope::Workspace).unwrap(),
        br#"{"kind":"workspace"}"#
    );
    assert_eq!(
        encode_value(&ImageProtocol::ITerm2).unwrap(),
        Value::String("iterm2".to_owned())
    );
    let text = |text: &str| Value::String(text.to_owned());
    let state = |value: &str| {
        serde_json::from_value::<DocumentState>(serde_json::to_value(text(value)).unwrap())
    };
    assert_eq!(state("present").unwrap(), DocumentState::Present);
    assert_eq!(state("future").unwrap(), DocumentState::Unknown);
    assert_eq!(
        encode_value(&DocumentState::Unknown).unwrap(),
        text("unknown")
    );
    assert!(serde_json::from_str::<IndexState>("\"future\"").is_err());
    assert_eq!(history::topics::CHANGED.as_ref(), "history.changed");
    assert!(PrimitiveId::new("Document.View").is_err());
}
