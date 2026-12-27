//! Views with the real workspace and document services.

use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use mdctrl_protocol::domain::common::{LinkKind, Severity};
use mdctrl_protocol::domain::document::{DocumentViewPrimitive, DocumentViewRequest};
use mdctrl_protocol::domain::view::{LineKind, Span, View, ViewLine, ViewLink};
use mdctrl_protocol::runtime::ThemeMode;
use mdctrl_protocol::{
    DocumentRevision, DocumentVersion, Reply, SourcePosition, SourceSpan, Value, Viewport, codec,
};
use mdctrl_render::{ByteSpan, layout};

use super::index_tests::{Pause, indexed, workspace};
use super::workspace_tests::{
    Fixture, Gate, gated, init, path, result, scan_only, value, with_parser, with_slow_parser,
    with_text,
};
use crate::dispatch::testing::wire_request;
use crate::dispatch::{CancelToken, QueryContext, report_to_error_info};
use crate::logging::Log;
use crate::media::placeholder_metrics;
use crate::model::{model_key, parse_document};
use crate::util::testing::TempDir;
use crate::util::{Clock, ManualClock};
use crate::view::{LinkContext, ViewAssembler, ViewInputs};
use crate::workspace::Host;
use crate::workspace::testing::{Access, HookedFs, RealFs, source};

const WIDTHS: [u32; 4] = [120, 80, 60, 40];

/// Text whose characters, code points and cells all have different counts.
const WIDE_TEXT: &str = "# 标题，全角：标点！\n\n\
    中文与 English 混排，逗号、句号。“引号”（括号）《书名》——破折号……一直写到需要折行为止，再多写几个字。\n\n\
    家庭 👨‍👩‍👧‍👦 肤色 👍🏽 旗帜 🇨🇳 预组合 é 组合 e\u{301} 结束\n\n\
    - 列表项一，后面还有不少文字用来让窄终端折行，看看定位是否仍然正确\n\
    - second item with `inline code that is long enough to wrap` and more words\n\n\
    > 引用中的文字，也要折行，所以同样写得长一些，再长一些，再长一些\n\n\
    ```text\n代码\t制表符 and a long line of code that does not fit into forty cells\n```\n\n\
    | 列一 | Column two |\n| --- | --- |\n\
    | 单元格里的长文字，需要折行才能放得下，继续写 | another cell with enough words to wrap |\n";

pub(super) fn request(name: &str, viewport: Viewport) -> DocumentViewRequest {
    DocumentViewRequest {
        path: path(name),
        viewport,
        version: None,
        theme_mode: None,
        source_position: None,
        source_span: None,
    }
}

pub(super) fn viewport(start_line: u32, height: u32, width: u32) -> Viewport {
    Viewport {
        start_line,
        height,
        width,
    }
}

fn span(line: u32, start: u32, end: u32) -> SourceSpan {
    let position = |column| SourcePosition::new(line, column).unwrap();
    SourceSpan::new(position(start), position(end)).unwrap()
}

fn covers(span: &Span, target: SourceSpan) -> bool {
    span.source_span
        .is_some_and(|found| found.start() <= target.start() && target.end() <= found.end())
}

/// Text with a source, without the space that depends on the width.
fn text(view: &View) -> String {
    let spans = view.lines.iter().flat_map(|line| &line.spans);
    let shown = spans.filter(|span| span.source_span.is_some());
    let text: String = shown.map(|span| span.text.as_str()).collect();
    text.split_whitespace().collect()
}

fn find_link<'a>(view: &'a View, target: &str) -> &'a ViewLink {
    let spans = view.lines.iter().flat_map(|line| &line.spans);
    let mut links = spans.filter_map(|span| span.link.as_ref());
    links
        .find(|link| link.target == target)
        .unwrap_or_else(|| panic!("no link to {target}"))
}

/// Kind and path of a link.
fn leads_to(view: &View, target: &str) -> (LinkKind, Option<String>) {
    let link = find_link(view, target);
    (
        link.kind,
        link.resolved_path.as_ref().map(ToString::to_string),
    )
}

fn document(name: &str) -> (LinkKind, Option<String>) {
    (LinkKind::Document, Some(name.to_owned()))
}

const UNRESOLVED: (LinkKind, Option<String>) = (LinkKind::Unresolved, None);

impl Fixture {
    fn view_reply(&mut self, request: DocumentViewRequest) -> Reply<Value> {
        self.ask::<DocumentViewPrimitive>(request)
    }

    fn try_view(&mut self, request: DocumentViewRequest) -> Result<View, String> {
        result::<DocumentViewPrimitive>(&self.view_reply(request))
    }

    /// Start of a document with 80 columns.
    fn view(&mut self, name: &str) -> Result<View, String> {
        self.try_view(request(name, viewport(0, 200, 80)))
    }

    fn drop_models(&self) {
        self.state.borrow().models().clear();
    }
}

fn started(files: &[(&str, &str)]) -> Fixture {
    let directory = TempDir::new();
    init(&directory);
    for (name, text) in files {
        directory.write(name, text);
    }
    let mut fixture = Fixture::start(directory);
    fixture.settle();
    fixture.changes();
    fixture
}

// Layout and positions.

/// V-02.
#[test]
fn every_width_shows_the_same_text_within_its_limit() {
    let mut fixture = with_text(WIDE_TEXT);
    let mut texts = Vec::new();
    for width in WIDTHS {
        let view = fixture
            .try_view(request("a.md", viewport(0, 500, width)))
            .unwrap();
        assert_eq!(view.lines.len(), view.total_lines as usize);
        assert_eq!(view.viewport, viewport(0, 500, width));
        for line in &view.lines {
            assert!(line.display_width <= width, "{width}: {line:?}");
            let sum: u32 = line.spans.iter().map(|span| span.display_width).sum();
            assert_eq!(sum, line.display_width);
        }
        // The cells of a table are mixed when they are wrapped.
        let table = |line: &ViewLine| line.kind == LineKind::TableRow;
        let end = view
            .lines
            .iter()
            .position(table)
            .unwrap_or(view.lines.len());
        let start = View {
            lines: view.lines[..end].to_vec(),
            ..view
        };
        texts.push(text(&start));
    }
    assert!(texts[0].contains("一直写到需要折行为止") && texts[0].contains("👨‍👩‍👧‍👦"));
    assert!(texts.iter().all(|text| *text == texts[0]), "{texts:#?}");
}

/// V-03.
#[test]
fn every_character_is_found_at_every_width() {
    for (is_marked, end) in [(false, "\n"), (true, "\r\n")] {
        let mark = if is_marked { "\u{feff}" } else { "" };
        let mut fixture = with_text(&format!("{mark}{}", WIDE_TEXT.replace('\n', end)));
        for width in WIDTHS {
            let mut count = 0;
            for (line, content) in (1..).zip(WIDE_TEXT.lines()) {
                for (column, character) in (1..).zip(content.chars()) {
                    // Marks of Markdown have no text of their own.
                    if character.is_whitespace() || "#`>|-".contains(character) || line == 12 {
                        continue;
                    }
                    let target = span(line, column, column + 1);
                    let view = fixture
                        .try_view(DocumentViewRequest {
                            source_span: Some(target),
                            ..request("a.md", viewport(0, 1, width))
                        })
                        .unwrap();
                    let [shown] = &view.lines[..] else {
                        panic!("expected one line");
                    };
                    let found = shown.spans.iter().find(|span| covers(span, target));
                    let found = found.unwrap_or_else(|| panic!("{character} {target:?} {shown:?}"));
                    assert!(found.text.contains(character), "{character}: {found:?}");
                    count += 1;
                }
            }
            assert!(count > 250, "{count}");
        }
    }
}

/// V-15. The part that E-05 needs from the server: no text and no width is changed.
#[test]
fn spans_pass_from_render_to_the_client_unchanged() {
    let text = format!(
        "{WIDE_TEXT}\n实体 &amp; &#20013; 转义 \\* \\_ 结束\n\n`code\twith tab`\n\n[^1]\n\n[^1]: 注\n"
    );
    let model = parse_document(text.as_str().into()).unwrap();
    let source: Vec<Vec<char>> = text.lines().map(|line| line.chars().collect()).collect();
    let mut fixture = with_text(&text);
    for width in WIDTHS {
        let layout = layout(&model, width, &placeholder_metrics(&model)).unwrap();
        let view = fixture
            .try_view(request("a.md", viewport(0, 500, width)))
            .unwrap();
        assert_eq!(view.lines.len(), layout.lines.len());
        let mut verbatim = 0;
        for (found, expected) in view.lines.iter().zip(&layout.lines) {
            assert_eq!(found.display_width, expected.display_width);
            assert_eq!(found.source_span, expected.source_span);
            assert_eq!(found.spans.len(), expected.spans.len());
            for (found, expected) in found.spans.iter().zip(&expected.spans) {
                assert_eq!(found.text, expected.text);
                assert_eq!(found.display_width, expected.display_width);
                assert_eq!(found.source_span, expected.source_span);
                let Some(span) = found.source_span else {
                    continue;
                };
                let (start, end) = (span.start(), span.end());
                let count = found.text.chars().count();
                let is_verbatim =
                    start.line() == end.line() && (end.column() - start.column()) as usize == count;
                if is_verbatim && !found.text.trim().is_empty() {
                    let line = &source[start.line() as usize - 1];
                    let first = start.column() as usize - 1;
                    let slice: String = line[first..first + count].iter().collect();
                    assert_eq!(found.text, slice);
                    verbatim += 1;
                }
            }
        }
        assert!(verbatim >= 20, "{verbatim} at {width}");
    }
}

/// V-05.
#[test]
fn documents_without_lines_have_empty_views() {
    for text in ["", "\u{feff}", "---\ntitle: T\n---\n", "[a]: b.md\n"] {
        let mut fixture = with_text(text);
        let at = SourcePosition::new(1, 1).unwrap();
        for source_position in [None, Some(at)] {
            let view = fixture
                .try_view(DocumentViewRequest {
                    source_position,
                    ..request("a.md", viewport(7, 20, 80))
                })
                .unwrap();
            assert_eq!((view.total_lines, view.lines.len()), (0, 0), "{text:?}");
            assert_eq!(view.viewport, viewport(0, 20, 80), "{text:?}");
            assert!(view.diagnostics.is_empty());
        }
    }
}

/// V-06, V-07.
#[test]
fn requests_with_invalid_viewports_are_refused_before_anything_is_read() {
    let mut fixture = with_text(&"line\n\n".repeat(400));
    let code = |fixture: &mut Fixture, name: &str, viewport| {
        let view = fixture.try_view(request(name, viewport));
        view.map(|view| (view.viewport.start_line, view.lines.len(), view.total_lines))
    };
    let total = code(&mut fixture, "a.md", viewport(0, 0, 80)).unwrap().2;
    assert!(total > 500);
    let end = code(&mut fixture, "a.md", viewport(u32::MAX, 500, 80));
    assert_eq!(end, Ok((total - 500, 500, total)));
    let end = code(&mut fixture, "a.md", viewport(total - 3, 10, 80));
    assert_eq!(end, Ok((total - 3, 3, total)));
    // The path does not matter.
    for (viewport, expected) in [
        (viewport(0, 501, 80), "protocol.limit_exceeded"),
        (viewport(0, 10, 0), "protocol.invalid_message"),
        (viewport(0, 10, 1001), "protocol.invalid_message"),
    ] {
        for name in ["a.md", "missing.md"] {
            let error = code(&mut fixture, name, viewport).unwrap_err();
            assert!(error.starts_with(expected), "{error}");
        }
    }
    // Refused by the encoder of every client, so it has to be put together by hand.
    let located = DocumentViewRequest {
        source_position: Some(SourcePosition::new(1, 1).unwrap()),
        ..request("a.md", viewport(0, 10, 80))
    };
    let mut both = wire_request::<DocumentViewPrimitive>("r-1", located);
    let Value::Object(fields) = &mut both.payload else {
        panic!("expected an object");
    };
    let target = codec::encode_value(&span(1, 1, 2)).unwrap();
    fields.insert("source_span".to_owned(), target);
    let replies = fixture.send_wire(both, Duration::from_secs(30));
    let error = result::<DocumentViewPrimitive>(&fixture.wait_for(&replies)).unwrap_err();
    assert!(error.starts_with("protocol.invalid_message"), "{error}");
}

/// V-13. The part of D-06 that concerns history is in `history_tests`.
#[test]
fn equal_requests_have_equal_replies_and_no_events() {
    let mut fixture = started(&[("a.md", &format!("{WIDE_TEXT}\n[b](b.md) ![c](c.png)\n"))]);
    let mut bytes = |theme_mode| {
        let request = DocumentViewRequest {
            theme_mode,
            ..request("a.md", viewport(2, 30, 60))
        };
        let view = value::<DocumentViewPrimitive>(&fixture.view_reply(request));
        codec::encode_json(&view).unwrap()
    };
    let first = bytes(None);
    for _ in 0..10 {
        assert_eq!(bytes(None), first);
    }
    for theme in [ThemeMode::Dark, ThemeMode::Light] {
        assert_eq!(bytes(Some(theme)), first);
    }
    assert_eq!(fixture.changes(), [""; 0]);
}

// Versions and states.

/// D-08.
#[test]
fn another_version_than_the_expected_one_is_refused() {
    let mut fixture = started(&[("a.md", "# A")]);
    let exact = |version: &DocumentVersion| DocumentViewRequest {
        version: Some(version.clone()),
        ..request("a.md", viewport(0, 10, 80))
    };
    let first = fixture.view("a.md").unwrap().version;
    assert_eq!(fixture.try_view(exact(&first)).unwrap().version, first);
    // Another size, because the clock of the test runs ahead of the times of the files.
    fixture.directory.write("a.md", "# Other");
    fixture.reconcile();
    let second = fixture.view("a.md").unwrap().version;
    assert_eq!(second.revision, DocumentRevision(2));

    let reply = fixture.view_reply(exact(&first));
    let error = reply.error().unwrap();
    assert_eq!(error.code.as_ref(), "document.version_mismatch");
    let Some(Value::Object(details)) = &error.details else {
        panic!("expected details: {error:?}");
    };
    let version = |name: &str| codec::decode_value::<DocumentVersion>(&details[name]).unwrap();
    assert_eq!(
        (version("expected"), version("current")),
        (first.clone(), second)
    );

    // The same content again is the same version for a reader, with a new number.
    fixture.directory.write("a.md", "# A");
    fixture.reconcile();
    let third = fixture.try_view(exact(&first)).unwrap().version;
    assert_eq!(third.fingerprint, first.fingerprint);
    assert_eq!(third.revision, DocumentRevision(3));
}

/// D-09.
#[test]
fn an_expected_version_is_compared_after_the_change_is_published() {
    let (mut fixture, gate) = with_slow_parser();
    let version = |text: &str| DocumentVersion {
        fingerprint: source(text).fingerprint,
        revision: DocumentRevision(1),
    };
    fixture.directory.write("a.md", "# Other");
    scan_only(&mut fixture);
    let limit = Duration::from_secs(30);
    let replies = ["# A", "# Other"].map(|text| {
        let request = DocumentViewRequest {
            version: Some(version(text)),
            ..request("a.md", viewport(0, 10, 80))
        };
        let replies = fixture.send::<DocumentViewPrimitive>(request, limit);
        let message = fixture.inbox.recv_timeout(Duration::from_secs(20)).unwrap();
        fixture.handle(message);
        assert!(replies.take().is_empty(), "nothing is published yet");
        replies
    });
    gate.set(None);
    let old = result::<DocumentViewPrimitive>(&fixture.wait_for(&replies[0]));
    assert_eq!(old.unwrap_err(), "document.version_mismatch");
    let new = result::<DocumentViewPrimitive>(&fixture.wait_for(&replies[1])).unwrap();
    assert_eq!(new.version.fingerprint, version("# Other").fingerprint);
    assert_eq!(new.version.revision, DocumentRevision(2));
}

/// D-11, D-12.
#[test]
fn the_state_of_a_document_explains_why_there_is_no_view() {
    let mut fixture = started(&[("a.md", "# A")]);
    let version = fixture.view("a.md").unwrap().version;
    let exact = DocumentViewRequest {
        version: Some(DocumentVersion {
            fingerprint: source("# B").fingerprint,
            revision: DocumentRevision(1),
        }),
        ..request("a.md", viewport(0, 10, 80))
    };
    std::fs::remove_file(fixture.path("a.md")).unwrap();
    fixture.reconcile();
    assert_eq!(fixture.view("a.md").unwrap_err(), "document.not_found");
    let error = fixture.try_view(exact.clone()).unwrap_err();
    assert_eq!(error, "document.not_found");
    fixture.directory.write("a.md", "# A");
    fixture.reconcile();
    assert_eq!(fixture.view("a.md").unwrap().version, version);
    assert_eq!(fixture.changes(), ["a.md Deleted", "a.md Restored"]);

    fixture.directory.write("a.md", [0xff]);
    fixture.reconcile();
    let error = fixture.view("a.md").unwrap_err();
    assert_eq!(error, "document.unreadable invalid_utf8");
    assert_eq!(fixture.try_view(exact).unwrap_err(), error);
    fixture.directory.write("a.md", "# A");
    fixture.reconcile();
    assert_eq!(fixture.view("a.md").unwrap().version, version);
    assert_eq!(fixture.view("none.md").unwrap_err(), "document.not_found");
}

/// D-13.
#[test]
fn a_view_does_not_need_a_cached_model() {
    let mut fixture = started(&[("a.md", "# A")]);
    fixture.drop_models();
    let view = fixture.view("a.md").unwrap();
    assert_eq!((text(&view).as_str(), view.version.revision.0), ("A", 1));
    assert_eq!(fixture.changes(), [""; 0]);
    fixture.drop_models();
    fixture.directory.write("a.md", "# B");
    let view = fixture.view("a.md").unwrap();
    assert_eq!((text(&view).as_str(), view.version.revision.0), ("B", 2));
    assert_eq!(fixture.changes(), ["a.md Modified"]);
}

/// D-22 without the versions of the parser, which the key of the cache contains.
#[test]
fn equal_contents_share_a_model_but_not_their_links() {
    let first = "# A\n\n[next](next.md)\n";
    let parsed = Arc::new(AtomicUsize::new(0));
    let count = Arc::clone(&parsed);
    let host = with_parser(Arc::new(RealFs), move |text| {
        if text == first {
            count.fetch_add(1, Ordering::Relaxed);
        }
    });
    let directory = TempDir::new();
    init(&directory);
    directory.write("x/a.md", first);
    directory.write("x/next.md", "");
    let mut fixture = Fixture::start_with(directory, host);
    fixture.settle();
    let view = fixture.view("x/a.md").unwrap();
    assert_eq!(leads_to(&view, "next.md"), document("x/next.md"));
    for text in ["# B", first] {
        fixture.directory.write("x/a.md", text);
        fixture.reconcile();
    }
    let returned = fixture.view("x/a.md").unwrap();
    assert_eq!(returned.version.fingerprint, view.version.fingerprint);
    // One counter for the whole workspace, and the first scan publishes in any order.
    assert!(returned.version.revision > view.version.revision);

    fixture.directory.write("y/a.md", first);
    fixture.reconcile();
    let other = fixture.view("y/a.md").unwrap();
    assert_eq!(other.document.as_str(), "y/a.md");
    assert_eq!(other.version.revision.0, returned.version.revision.0 + 1);
    assert_eq!(leads_to(&other, "next.md"), UNRESOLVED);
    assert_eq!(parsed.load(Ordering::Relaxed), 1);
}

#[test]
fn a_view_that_nobody_waits_for_is_not_finished() {
    let fixture = started(&[("a.md", "[a](a.md)")]);
    let assemble = |elapsed: u64, is_cancelled: bool| {
        let clock = Arc::new(ManualClock::new(0));
        let cancel = CancelToken::default();
        let state = fixture.state.borrow();
        let document = Arc::clone(state.document(&path("a.md")).unwrap());
        let version = document.document.version().unwrap().clone();
        let key = model_key(&version.fingerprint);
        let inputs = ViewInputs {
            document,
            version,
            model: state.models().get(&key).unwrap(),
            viewport: viewport(0, 10, 80),
            locate: None,
            links: LinkContext {
                snapshot: state.snapshot(),
                workspace: Arc::clone(state.workspace()),
                index: None,
            },
        };
        let context = QueryContext {
            clock: Arc::<ManualClock>::clone(&clock),
            deadline: clock.instant() + Duration::from_secs(2),
            cancel: cancel.clone(),
        };
        clock.advance(Duration::from_secs(elapsed));
        if is_cancelled {
            cancel.cancel();
        }
        let views = ViewAssembler::new(Arc::clone(state.models()), Log::default());
        let view = views.assemble(inputs, &context);
        view.map_err(|report| report_to_error_info(report).code.to_string())
    };
    assert_eq!(assemble(1, false).unwrap().lines.len(), 1);
    assert_eq!(assemble(2, false).unwrap_err(), "runtime.timeout");
    assert_eq!(assemble(0, true).unwrap_err(), "runtime.cancelled");
}

// Links.

/// V-10. The index adds nothing but the anchors of documents that are not loaded.
#[test]
fn visible_links_lead_to_what_the_workspace_contains() {
    let text = "# 开始\n\n[b](b.md) [part](b.md#part) [none](b.md#none) [self](#开始) [lost](#lost) \
                [up](../x.md) [dir](docs) [js](javascript:x) [web](https://example.org) \
                [case](B.md) [gone](gone.md) [bad](bad.md) [empty](b.md#) [image](docs/i.png)\n\n\
                [hidden](hidden.md) [text](docs/t.txt) [no](docs/no.txt) [[b.md|wiki]] \
                [bad part](bad.md#part)\n";
    let files = [
        ("a.md", text),
        ("b.md", "# Part\n\n[a](a.md)"),
        ("docs/i.png", "i"),
        ("docs/t.txt", "t"),
        ("hidden.md", ""),
        (".gitignore", ".mdctrl/\nhidden.md\n"),
    ];
    let resource = |name: &str| (LinkKind::Resource, Some(name.to_owned()));
    let mut fixtures = [false, true].map(|has_index| {
        let directory = workspace(&files);
        directory.write("bad.md", [0xff]);
        if has_index {
            return indexed(directory);
        }
        let mut fixture = Fixture::start(directory);
        fixture.settle();
        fixture
    });
    for (number, is_cached) in [(0, true), (0, false), (1, true), (1, false)] {
        let fixture = &mut fixtures[number];
        if is_cached {
            fixture.view("b.md").unwrap();
        } else {
            fixture.drop_models();
        }
        let view = fixture.view("a.md").unwrap();
        for (target, expected) in [
            ("b.md", document("b.md")),
            ("b.md#part", document("b.md")),
            ("b.md#", document("b.md")),
            ("#开始", document("a.md")),
            ("#lost", UNRESOLVED),
            ("../x.md", UNRESOLVED),
            ("docs", UNRESOLVED),
            ("javascript:x", UNRESOLVED),
            ("https://example.org", (LinkKind::External, None)),
            ("B.md", UNRESOLVED),
            ("gone.md", UNRESOLVED),
            // It exists, and opening it explains the problem.
            ("bad.md", document("bad.md")),
            // Nobody knows its anchors.
            ("bad.md#part", document("bad.md")),
            ("docs/i.png", resource("docs/i.png")),
            // It is no document of this workspace, so it cannot be opened.
            ("hidden.md", UNRESOLVED),
            ("docs/t.txt", resource("docs/t.txt")),
            ("docs/no.txt", UNRESOLVED),
        ] {
            assert_eq!(leads_to(&view, target), expected, "{target}");
        }
        let anchor = |target| {
            find_link(&view, target)
                .anchor
                .as_ref()
                .map(ToString::to_string)
        };
        assert_eq!(anchor("b.md#part").as_deref(), Some("part"));
        assert_eq!(anchor("b.md#"), None);
        // Without the outline of the target nothing proves that the anchor is missing.
        let expected = if is_cached || fixture.index.is_some() {
            UNRESOLVED
        } else {
            document("b.md")
        };
        assert_eq!(leads_to(&view, "b.md#none"), expected);
    }
}

/// The index is behind the document, so it knows nothing about its present anchors.
#[test]
fn anchors_of_another_content_are_no_evidence() {
    let files = [("a.md", "[b](b.md#one) [c](b.md#two)"), ("b.md", "# One")];
    let pause = Pause::default();
    let mut fixture = pause.indexed(workspace(&files));
    fixture.drop_models();
    let view = fixture.view("a.md").unwrap();
    assert_eq!(leads_to(&view, "b.md#one"), document("b.md"));
    assert_eq!(leads_to(&view, "b.md#two"), UNRESOLVED);
    fixture.directory.write("b.md", "# Two");
    fixture.reconcile();
    pause.wait(&mut fixture);
    fixture.drop_models();
    let view = fixture.view("a.md").unwrap();
    for target in ["b.md#one", "b.md#two"] {
        assert_eq!(leads_to(&view, target), document("b.md"), "{target}");
    }
    pause.release();
    fixture.rest();
    fixture.drop_models();
    let view = fixture.view("a.md").unwrap();
    assert_eq!(leads_to(&view, "b.md#one"), UNRESOLVED);
    assert_eq!(leads_to(&view, "b.md#two"), document("b.md"));
    fixture.stop();
}

#[test]
fn a_target_that_the_scan_has_not_met_is_looked_up() {
    let gate = Arc::new(Gate::default());
    gate.set(Some("mdctrl-scan"));
    let directory = TempDir::new();
    init(&directory);
    let text = "[b](b.md) [gone](gone.md) [hidden](hidden.md) [case](B.md) [dir](docs.md)";
    for (name, text) in [
        ("a.md", text),
        ("b.md", ""),
        ("hidden.md", ""),
        ("docs.md/x.txt", ""),
        (".gitignore", ".mdctrl/\nhidden.md\n"),
    ] {
        directory.write(name, text);
    }
    let mut fixture = Fixture::start_on(directory, gated(&gate));
    let view = fixture.view("a.md").unwrap();
    assert_eq!(leads_to(&view, "b.md"), document("b.md"));
    for target in ["gone.md", "hidden.md", "B.md", "docs.md"] {
        assert_eq!(leads_to(&view, target), UNRESOLVED, "{target}");
    }
    gate.set(None);
    fixture.settle();
    assert_eq!(fixture.view("a.md").unwrap(), view);
}

/// Every walk to the targets ends with a look at the root, so their number is known.
#[test]
fn targets_that_the_scan_has_not_met_are_looked_up_together() {
    let gate = Arc::new(Gate::default());
    gate.set(Some("mdctrl-scan"));
    let reads = Arc::new(AtomicUsize::new(0));
    let (count, scan) = (Arc::clone(&reads), Arc::clone(&gate));
    let directory = TempDir::new();
    init(&directory);
    let root = directory.path().to_path_buf();
    let fs = HookedFs::shared(move |_, path: &Path| {
        scan.pass();
        if path == root {
            count.fetch_add(1, Ordering::Relaxed);
        }
        Ok(())
    });
    let links: String = (0..40)
        .map(|name| format!("[{name}](docs/{name}.md) "))
        .collect();
    directory.write("one.md", "[0](docs/0.md)");
    directory.write("all.md", format!("{links} [gone](docs/gone.md)"));
    for name in 0..40 {
        directory.write(&format!("docs/{name}.md"), "");
    }
    let mut fixture = Fixture::start_on(directory, fs);
    let mut looks = |name: &str| {
        reads.store(0, Ordering::Relaxed);
        let view = fixture.view(name).unwrap();
        (view, reads.load(Ordering::Relaxed))
    };
    let (_, expected) = looks("one.md");
    let (view, found) = looks("all.md");
    assert!(expected > 0);
    assert_eq!(found, expected);
    for name in 0..40 {
        let name = format!("docs/{name}.md");
        assert_eq!(leads_to(&view, &name), document(&name));
    }
    assert_eq!(leads_to(&view, "docs/gone.md"), UNRESOLVED);
    gate.set(None);
    fixture.settle();
}

/// W-22 for the targets of links.
#[test]
fn files_with_several_names_are_no_targets() {
    let mut fixture = started(&[
        ("a.md", "[one](one.png) [alias](alias.png) [doc](alias.md)"),
        ("one.png", "1"),
        (".mdctrl/secret", "s"),
    ]);
    let secret = fixture.path(".mdctrl/secret");
    for alias in ["alias.png", "alias.md"] {
        std::fs::hard_link(&secret, fixture.path(alias)).unwrap();
    }
    fixture.reconcile();
    let view = fixture.view("a.md").unwrap();
    assert_eq!(leads_to(&view, "one.png").0, LinkKind::Resource);
    assert_eq!(leads_to(&view, "alias.png"), UNRESOLVED);
    assert_eq!(leads_to(&view, "alias.md"), UNRESOLVED);
}

/// W-22, when the file system does not answer.
#[test]
fn targets_are_looked_up_once_and_never_opened() {
    let seen = Arc::new(Mutex::new(Vec::new()));
    let log = Arc::clone(&seen);
    let fs = HookedFs::shared(move |access, path: &Path| {
        let name = path.file_name().and_then(|name| name.to_str());
        if let Some(name @ ("good.png" | "bad.png")) = name {
            log.lock().unwrap().push((access, name.to_owned()));
            if name == "bad.png" {
                return Err(std::io::ErrorKind::PermissionDenied.into());
            }
        }
        Ok(())
    });
    let directory = TempDir::new();
    init(&directory);
    let one = "[文字](good.png)";
    directory.write("a.md", format!("{one} {one} {one} [b](bad.png)"));
    directory.write("b.md", one);
    directory.write("good.png", "g");
    directory.write("bad.png", "b");
    let mut fixture = Fixture::start_on(directory, fs);
    fixture.settle();
    let looks = |name: &str, fixture: &mut Fixture| {
        seen.lock().unwrap().clear();
        let view = fixture.view(name).unwrap();
        let seen = seen.lock().unwrap();
        assert!(seen.iter().all(|(access, _)| *access != Access::Open));
        let good = seen.iter().filter(|(_, name)| name == "good.png").count();
        (view, good)
    };
    let (once, expected) = looks("b.md", &mut fixture);
    let (view, found) = looks("a.md", &mut fixture);
    assert!(expected > 0);
    assert_eq!(found, expected);
    assert_eq!(leads_to(&once, "good.png").0, LinkKind::Resource);
    assert_eq!(leads_to(&view, "good.png").0, LinkKind::Resource);
    assert_eq!(leads_to(&view, "bad.png"), UNRESOLVED);
}

/// S-20: one defective link does not cost the others.
#[test]
fn a_link_that_cannot_be_read_is_shown_as_text() {
    let directory = TempDir::new();
    init(&directory);
    directory.write("a.md", "[one](a.md) [two](a.md)");
    let host = Host {
        parse: Arc::new(|text| {
            let mut model = parse_document(text)?;
            model.links[0].target = ByteSpan::new(900, 901).unwrap();
            Ok(model)
        }),
        ..Host::default()
    };
    let mut fixture = Fixture::start_with(directory, host);
    fixture.settle();
    let view = fixture.view("a.md").unwrap();
    let spans = view.lines.iter().flat_map(|line| &line.spans);
    let linked: Vec<_> = spans
        .filter(|span| span.link.is_some())
        .map(|span| span.text.as_str())
        .collect();
    assert_eq!(linked, ["two"]);
    assert_eq!(text(&view), "onetwo");
}

// Media and diagnostics.

/// V-11.
#[test]
fn media_are_shown_as_their_text() {
    let touched = Arc::new(AtomicUsize::new(0));
    let count = Arc::clone(&touched);
    let fs = HookedFs::shared(move |access, path: &Path| {
        if access == Access::Open && path.extension().is_some_and(|found| found == "png") {
            count.fetch_add(1, Ordering::Relaxed);
        }
        Ok(())
    });
    let directory = TempDir::new();
    init(&directory);
    directory.write(
        "a.md",
        "![替代文字](i.png)\n\ntext ![行内](i.png)\n\n$$\nx^2\n$$\n\n```mermaid\ngraph TD\n```\n",
    );
    directory.write("i.png", "i");
    let mut fixture = Fixture::start_on(directory, fs);
    fixture.settle();
    for width in WIDTHS {
        let view = fixture
            .try_view(request("a.md", viewport(0, 100, width)))
            .unwrap();
        assert!(view.media.is_empty());
        assert!(view.lines.iter().all(|line| line.media_id.is_none()));
        let text = text(&view);
        for expected in ["替代文字", "行内", "x^2", "graphTD"] {
            assert!(text.contains(expected), "{expected} in {text}");
        }
    }
    assert_eq!(touched.load(Ordering::Relaxed), 0);
}

/// V-14.
#[test]
fn a_tag_conflict_is_reported_with_the_first_line() {
    let front = "---\ntags: [design, guide, own]\n---\n";
    let long = format!("{front}\n{}", "line\n\n".repeat(40));
    let mut fixture = started(&[
        ("a.md", &long),
        ("empty.md", front),
        ("fine.md", "---\ntags: [design, own]\n---\n\ntext\n"),
    ]);
    let mut conflicts = |name: &str, start_line, height| {
        let view = fixture
            .try_view(request(name, viewport(start_line, height, 80)))
            .unwrap();
        let mut found = view.diagnostics;
        found.retain(|found| found.code.as_ref() == "document.tag_conflict");
        found
    };
    let [first] = &conflicts("a.md", 0, 10)[..] else {
        panic!("expected one diagnostic");
    };
    assert_eq!(first.severity, Severity::Warning);
    assert_eq!(first.source_span.unwrap().start().line(), 1);
    assert!(
        first
            .message
            .contains("`design` is used, `guide` is ignored")
    );
    assert_eq!(conflicts("empty.md", 0, 10).len(), 1);
    assert_eq!(conflicts("empty.md", 0, 0).len(), 1);
    assert!(conflicts("a.md", 1, 10).is_empty());
    // No line is shown.
    assert!(conflicts("a.md", 0, 0).is_empty());
    assert!(conflicts("fine.md", 0, 10).is_empty());
    let tags = fixture.metadata("a.md").unwrap().summary.tags;
    assert_eq!(tags, ["design", "own"]);
}

/// An outline and a view of the same version use the same names and positions.
#[test]
fn headings_of_the_outline_are_found_in_the_view() {
    let mut fixture = with_text(&format!("{WIDE_TEXT}\n## 第二节 *强调*\n\n{WIDE_TEXT}"));
    let outline = fixture.outline("a.md").unwrap();
    assert_eq!(outline.nodes.len(), 3);
    for width in WIDTHS {
        for node in &outline.nodes {
            let view = fixture
                .try_view(DocumentViewRequest {
                    version: Some(outline.version.clone()),
                    source_span: Some(node.source_span),
                    ..request("a.md", viewport(0, 1, width))
                })
                .unwrap();
            assert_eq!(Some(&view.lines[0].block_id), node.block_id.as_ref());
            assert_eq!(view.lines[0].spans[0].anchor, Some(node.anchor.clone()));
        }
    }
}
