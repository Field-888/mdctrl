//! Searches with the real services and a real database.

use std::collections::BTreeSet;
use std::time::Instant;

use mdctrl_protocol::domain::document::{DocumentViewPrimitive, DocumentViewRequest};
use mdctrl_protocol::domain::index::{self as index_domain, IndexState};
use mdctrl_protocol::domain::search::{
    SearchFindPrimitive, SearchFindReply, SearchFindRequest, SearchQueryPrimitive,
    SearchQueryReply, SearchQueryRequest, SearchSnippet,
};
use mdctrl_protocol::domain::view::View;
use mdctrl_protocol::domain::workspace::{WorkspaceStatusPrimitive, WorkspaceStatusRequest};
use mdctrl_protocol::{PageRequest, Reply, SourcePosition, SourceSpan, Value, Viewport, codec};

use super::index_tests::{DATABASE, Fault, Pause, damage_positions, indexed, status, workspace};
use super::session_tests::export_corpus;
use super::view_tests::{request as view_request, viewport};
use super::workspace_tests::{Fixture, path, result, value};
use crate::index::IndexStep;
use crate::index::testing::{Lines, Reference};
use crate::util::testing::TempDir;
use crate::workspace::Host;

/// Two characters, more than two, no Chinese, and a mixture.
const QUERIES: [&[&str]; 4] = [
    &[
        "索引", "历史", "插件", "审批", "布局", "文档", "检索", "中文", "分词", "拼音", "链接",
        "反链", "锚点", "大纲", "视口", "渲染", "缓存", "快照", "指纹", "观察", "监听", "扫描",
        "配置", "权限", "会话", "协议", "事件", "窗格", "主题", "公式", "图片", "脚注", "表格",
        "引用", "终端", "宽度", "撤销", "溯源", "健康", "日志",
    ],
    &[
        "中文检索",
        "工作区",
        "模糊查找",
        "全角标点",
        "布局行",
        "写入意图",
        "增量更新",
        "窄终端",
        "源码位置",
        "不可读",
        "文档化",
        "单一写入者",
    ],
    &[
        "ratatui",
        "comrak",
        "FTS5",
        "BM25",
        "frontmatter",
        "CJK",
        "mdctrl-core",
        "document.view",
        "devPlan",
    ],
    &[
        "DocModel缓存",
        "CJK宽度",
        "WSL挂载",
        "daemon端点",
        "Markdown解析",
        "server 布局",
        "FTS5 分词",
        "view 缓存",
    ],
];

fn request(query: &str) -> SearchQueryRequest {
    SearchQueryRequest {
        query: query.to_owned(),
        path: None,
        page: PageRequest {
            offset: 0,
            limit: 1000,
        },
    }
}

fn search(fixture: &mut Fixture, query: &str) -> SearchQueryReply {
    value::<SearchQueryPrimitive>(&fixture.ask::<SearchQueryPrimitive>(request(query)))
}

fn find_request(pattern: &str) -> SearchFindRequest {
    let SearchQueryRequest { query, path, page } = request(pattern);
    SearchFindRequest {
        pattern: query,
        path,
        page,
    }
}

fn find(fixture: &mut Fixture, pattern: &str) -> SearchFindReply {
    value::<SearchFindPrimitive>(&fixture.ask::<SearchFindPrimitive>(find_request(pattern)))
}

/// Code of the error, which is the same for both searches.
fn failure(fixture: &mut Fixture, request: SearchQueryRequest) -> String {
    let find = SearchFindRequest {
        pattern: request.query.clone(),
        path: request.path.clone(),
        page: request.page,
    };
    let found = fixture.ask::<SearchFindPrimitive>(find);
    let found = result::<SearchFindPrimitive>(&found).unwrap_err();
    let reply = fixture.ask::<SearchQueryPrimitive>(request);
    let code = result::<SearchQueryPrimitive>(&reply).unwrap_err();
    assert_eq!(found, code);
    code
}

/// State in the details of the error, and its hint.
fn unavailable(fixture: &mut Fixture) -> (String, String) {
    let reply = fixture.ask::<SearchQueryPrimitive>(request("检索"));
    let error = reply.error().unwrap();
    assert_eq!(error.code.as_ref(), "index.unavailable");
    let Some(Value::Object(details)) = &error.details else {
        panic!("{error:?}");
    };
    let Value::String(state) = &details["state"] else {
        panic!("{error:?}");
    };
    (state.clone(), error.hint.clone().unwrap())
}

fn span(line: u32, start: u32, end: u32) -> SourceSpan {
    let position = |column| SourcePosition::new(line, column).unwrap();
    SourceSpan::new(position(start), position(end)).unwrap()
}

// Availability.

/// I-01 and I-02.
#[test]
fn searches_need_a_database_but_no_scan() {
    let directory = workspace(&[("a.md", "中文检索"), ("b.md", "其他")]);
    let pause = Pause::default();
    let mut fixture = Fixture::start_indexed(directory, pause.host());
    let (state, hint) = unavailable(&mut fixture);
    assert_eq!(state, "missing");
    assert!(hint.contains("mdctrl open"));
    let reply = fixture.ask::<SearchFindPrimitive>(find_request("a"));
    let error = result::<SearchFindPrimitive>(&reply).unwrap_err();
    assert_eq!(error, "index.unavailable");
    pause.wait(&mut fixture);
    unavailable(&mut fixture);
    pause.release();
    assert_eq!(fixture.finish_index().topic, index_domain::topics::UPDATED);
    let first = search(&mut fixture, "检索");
    assert_eq!((first.index_version.0, first.hits.len()), (1, 1));
    assert_eq!(status(&mut fixture).index_version, first.index_version);

    // Nothing of the scan is handled before this search.
    let mut fixture = Fixture::start_indexed(fixture.stop(), Host::default());
    assert_eq!(status(&mut fixture).state, IndexState::Stale);
    assert_eq!(search(&mut fixture, "检索"), first);
    let found = find(&mut fixture, "A.md");
    assert_eq!((found.index_version.0, found.hits.len()), (1, 1));
    fixture.stop();
}

/// Documents without a content are found by their paths, and the title comes with the path.
#[test]
fn documents_are_found_by_their_paths() {
    let directory = workspace(&[
        ("docs/devPlan.md", "# 开发计划"),
        ("设计/检索.md", "正文"),
        ("notes.txt", ""),
    ]);
    directory.write("bad-plan.md", [0xff]);
    let mut fixture = indexed(directory);
    let mut found = |pattern: &str| {
        let hits = find(&mut fixture, pattern).hits.into_iter();
        hits.map(|hit| (hit.path.to_string(), hit.title))
            .collect::<Vec<_>>()
    };
    let title = Some("开发计划".to_owned());
    let plan = ("docs/devPlan.md".to_owned(), title);
    assert_eq!(found("devplan"), std::slice::from_ref(&plan));
    // Titles are shown and not searched.
    assert_eq!(found("计划"), []);
    assert_eq!(found("设 检"), [("设计/检索.md".to_owned(), None)]);
    assert_eq!(found("notes"), []);
    assert_eq!(found("plan"), [("bad-plan.md".to_owned(), None), plan]);
    fixture.stop();
}

/// A search that meets damage starts the repair.
#[test]
fn a_damaged_index_is_replaced_while_the_server_runs() {
    let mut fixture = indexed(workspace(&[("a.md", "中文检索")]));
    damage_positions(&fixture.path(DATABASE));
    assert_eq!(unavailable(&mut fixture).0, "missing");
    assert_eq!(fixture.finish_index().topic, index_domain::topics::UPDATED);
    let found = search(&mut fixture, "检索");
    assert_eq!((found.index_version.0, found.hits.len()), (2, 1));
    assert_eq!(status(&mut fixture).state, IndexState::Ready);
    fixture.stop();
}

/// V-09.
#[test]
fn documents_can_be_read_without_an_index() {
    let directory = workspace(&[("a.md", "# 标题\n\n[乙](b.md)"), ("b.md", "检索")]);
    let fault = Fault::at(IndexStep::Create);
    let mut fixture = Fixture::start_indexed(directory, fault.host());
    assert_eq!(fixture.finish_index().topic, index_domain::topics::FAILED);
    assert!(!fixture.path(DATABASE).exists());
    assert_eq!(unavailable(&mut fixture).0, "error");
    let view = view(&mut fixture, "a.md", None);
    let mut spans = view.lines.iter().flat_map(|line| &line.spans);
    let link = spans.find_map(|span| span.link.as_ref()).unwrap();
    assert_eq!(link.resolved_path, Some(path("b.md")));
    assert_eq!(fixture.outline("a.md").unwrap().nodes.len(), 1);
    fixture.stop();
}

// Requests.

/// S-09 and S-10.
#[test]
fn requests_beyond_the_limits_are_refused() {
    let mut fixture = indexed(workspace(&[("docs/a.md", "检索")]));
    // Characters count, not bytes.
    assert!(search(&mut fixture, &"检".repeat(256)).hits.is_empty());
    assert!(find(&mut fixture, &"检".repeat(256)).hits.is_empty());
    let long = request(&"检".repeat(257));
    assert_eq!(failure(&mut fixture, long), "protocol.limit_exceeded");
    let mut large = request("检索");
    large.page.limit = 1001;
    assert_eq!(failure(&mut fixture, large), "protocol.limit_exceeded");
    for prefix in ["../", "/etc", ".mdctrl/", "docs/../../a"] {
        let mut outside = request("检索");
        outside.path = Some(prefix.to_owned());
        let code = failure(&mut fixture, outside);
        assert!(code.starts_with("path.rejected"), "{prefix}: {code}");
    }
    let mut inside = request("检索");
    inside.path = Some("docs/".to_owned());
    let reply = fixture.ask::<SearchQueryPrimitive>(inside);
    assert_eq!(value::<SearchQueryPrimitive>(&reply).hits.len(), 1);
    let mut inside = find_request("a");
    inside.path = Some("docs/".to_owned());
    let reply = fixture.ask::<SearchFindPrimitive>(inside);
    assert_eq!(value::<SearchFindPrimitive>(&reply).hits.len(), 1);
    fixture.stop();
}

/// S-18.
#[test]
fn pinyin_is_refused_with_a_warning() {
    let mut directory = workspace(&[("a.md", "中文检索"), ("b.md", "zhongwen")]);
    let mut first = None;
    for (setting, count) in [("", 0), ("pinyin = true", 1), ("pinyin = false", 0)] {
        directory.write("mdctrl.toml", format!("[index]\n{setting}\n"));
        let mut fixture = Fixture::start_indexed(directory, Host::default());
        if first.is_none() {
            fixture.finish_index();
        }
        let warnings = |reply: &Reply<Value>| {
            let codes = reply
                .warnings()
                .iter()
                .map(|warning| warning.code.to_string());
            codes.collect::<Vec<_>>()
        };
        let expected = vec!["index.pinyin_unsupported".to_owned(); count];
        let mut replies = Vec::new();
        for query in ["中文", "zhongwen", ""] {
            let reply = fixture.ask::<SearchQueryPrimitive>(request(query));
            assert_eq!(warnings(&reply), expected, "{setting} {query}");
            replies.push(value::<SearchQueryPrimitive>(&reply));
        }
        let reply = fixture.ask::<SearchFindPrimitive>(find_request("md"));
        assert_eq!(warnings(&reply), expected, "{setting}");
        let paths = value::<SearchFindPrimitive>(&reply);
        assert_eq!(paths.hits.len(), 2);
        let reply = fixture.ask::<WorkspaceStatusPrimitive>(WorkspaceStatusRequest {});
        assert_eq!(warnings(&reply), expected, "{setting}");
        assert_eq!(replies[1].hits.len(), 1);
        // Matches, order and version are the same.
        let replies = (replies, paths);
        assert_eq!(*first.get_or_insert_with(|| replies.clone()), replies);
        directory = fixture.stop();
    }
}

// Positions.

/// View around a position, wide enough for every line in these tests.
fn view(fixture: &mut Fixture, name: &str, target: Option<SourceSpan>) -> View {
    let reply = fixture.ask::<DocumentViewPrimitive>(DocumentViewRequest {
        path: path(name),
        viewport: Viewport {
            start_line: 0,
            height: 50,
            width: 80,
        },
        version: None,
        theme_mode: None,
        source_position: None,
        source_span: target,
    });
    value::<DocumentViewPrimitive>(&reply)
}

#[derive(Debug, Eq, PartialEq)]
pub(super) enum Verdict {
    Match,
    Mismatch,
    Unknown,
}

/// Compares a view with a snippet, as far as these tests need the rules of the client.
pub(super) fn compare(view: &View, snippet: &SearchSnippet) -> Verdict {
    let original = |range: SourceSpan| -> String {
        let start = snippet.source_span.start();
        assert_eq!(start.line(), snippet.source_span.end().line());
        let characters = snippet
            .text
            .chars()
            .skip((range.start().column() - start.column()) as usize);
        let count = range.end().column() - range.start().column();
        characters.take(count as usize).collect()
    };
    let decode = |text: String| match text.as_str() {
        "&gt;" => ">".to_owned(),
        "&lt;" => "<".to_owned(),
        _ => text,
    };
    let mut is_complete = true;
    for highlight in &snippet.highlights {
        // A stacked table shows its header once for every row.
        let mut covered = BTreeSet::new();
        for span in view.lines.iter().flat_map(|line| &line.spans) {
            let Some(source) = span.source_span else {
                continue;
            };
            let start = source.start().max(highlight.start());
            let end = source.end().min(highlight.end());
            if start >= end || source.start().line() != source.end().line() {
                continue;
            }
            let columns = (source.end().column() - source.start().column()) as usize;
            let is_equal = if columns == span.text.chars().count() {
                let skipped = (start.column() - source.start().column()) as usize;
                let count = (end.column() - start.column()) as usize;
                let shown: String = span.text.chars().skip(skipped).take(count).collect();
                shown == original(SourceSpan::new(start, end).unwrap())
            } else {
                span.text == decode(original(source))
            };
            if !is_equal {
                return Verdict::Mismatch;
            }
            covered.extend(start.column()..end.column());
        }
        let columns = highlight.start().column()..highlight.end().column();
        is_complete &= covered.len() == columns.len();
    }
    if is_complete {
        Verdict::Match
    } else {
        Verdict::Unknown
    }
}

/// S-19 with hits.
#[test]
fn a_client_notices_that_a_position_is_out_of_date() {
    let cases = [
        (
            "same.md",
            "甲\n\n中文检索",
            "甲\n\n中文检索",
            "检索",
            Verdict::Match,
        ),
        (
            "strong.md",
            "**中文**检索",
            "**中文**检索",
            "中文检索",
            Verdict::Match,
        ),
        ("entity.md", "a &gt; b", "a &gt; b", "a>b", Verdict::Match),
        (
            "moved.md",
            "甲\n\n中文检索",
            "新的一行，再写长一点\n\n另外一行，也写长一点\n\n甲\n\n中文检索",
            "检索",
            Verdict::Mismatch,
        ),
        (
            "shorter.md",
            "甲\n\n中文检索",
            "甲\n\n中文",
            "中文检索",
            Verdict::Unknown,
        ),
        (
            "piece.md",
            "**中文**检索",
            "**中文**",
            "中文检索",
            Verdict::Unknown,
        ),
        ("other.md", "a &gt; b", "a &lt; b", "a>b", Verdict::Mismatch),
        (
            "plain.md",
            "a &gt; b",
            "a 四个文字 b",
            "a>b",
            Verdict::Mismatch,
        ),
    ];
    let files: Vec<_> = cases.iter().map(|case| (case.0, case.1)).collect();
    let pause = Pause::default();
    let mut fixture = pause.indexed(workspace(&files));
    let mut found = Vec::new();
    for (name, _, changed, query, _) in &cases {
        let hits = search(&mut fixture, query).hits;
        let hit = hits.into_iter().find(|hit| hit.path == path(name)).unwrap();
        fixture.directory.write(name, changed);
        found.push(hit.snippet);
    }
    fixture.reconcile();
    fixture.settle();
    for ((name, _, changed, _, expected), snippet) in cases.iter().zip(&found) {
        // The index has not changed, so neither have the snippets.
        let view = view(&mut fixture, name, snippet.highlights.first().copied());
        assert_eq!(compare(&view, snippet), *expected, "{name}: {changed}");
    }
    pause.release();
    fixture.stop();
}

/// S-21. Control characters are a matter of the client.
#[test]
fn control_characters_reach_the_client_unchanged() {
    const TEXT: &str = "\u{1b}[31m红\u{7}甲\u{7f}乙\u{9b}丙\u{202e}丁\u{2066}戊\u{2028}己&#27;庚";
    let source = format!(
        "---\ntitle: 名\u{202e}称\nowner: \"张\u{2066}三\"\n---\n# 节\u{9b}题\n\n{TEXT}\n\n    码\u{1b}[0m\n\n[链](x\u{202e}.md)"
    );
    let directory = workspace(&[("a.md", &source)]);
    // Windows does not allow this name.
    let name = if cfg!(unix) {
        "\u{1b}[2J\u{202e}.md"
    } else {
        "\u{202e}.md"
    };
    directory.write(name, "名字");
    let mut fixture = indexed(directory);
    let lines: Vec<Vec<char>> = source
        .split('\n')
        .map(|line| line.chars().collect())
        .collect();
    for (query, expected) in [
        ("红", "红"),
        ("己", "己"),
        ("庚", "庚"),
        ("码", "码"),
        ("张\u{2066}三", "张\u{2066}三"),
        ("节", "节"),
        ("名\u{202e}称", "名\u{202e}称"),
    ] {
        let reply = fixture.ask::<SearchQueryPrimitive>(request(query));
        let json = codec::encode_json(&reply).unwrap();
        assert_eq!(codec::decode_json::<Reply<Value>>(&json).unwrap(), reply);
        let hits = value::<SearchQueryPrimitive>(&reply).hits;
        assert_eq!(hits.len(), 1, "{query}");
        assert_eq!(hits[0].title.as_deref(), Some("名\u{202e}称"));
        let snippet = &hits[0].snippet;
        let cut = |range: SourceSpan| -> String {
            let line = &lines[range.start().line() as usize - 1];
            assert_eq!(range.start().line(), range.end().line());
            line[range.start().column() as usize - 1..range.end().column() as usize - 1]
                .iter()
                .collect()
        };
        assert_eq!(snippet.text, cut(snippet.source_span));
        assert_eq!(cut(snippet.highlights[0]), expected);
    }
    let hits = search(&mut fixture, "名字").hits;
    assert_eq!(hits[0].path.as_str(), name);
    assert!(fixture.names().iter().any(|listed| listed == name));

    let view = view(&mut fixture, "a.md", None);
    let is_unsafe = |found: char| found.is_control() || "\u{202e}\u{2066}\u{2028}".contains(found);
    for span in view.lines.iter().flat_map(|line| &line.spans) {
        assert!(!span.text.contains(is_unsafe), "{:?}", span.text);
    }
    let codes: Vec<_> = view
        .diagnostics
        .iter()
        .map(|found| found.code.to_string())
        .collect();
    assert!(codes.iter().any(|code| code == "layout.control_character"));
    fixture.stop();
}

// The fixed corpus.

/// Documents that the scan lists, with their sources.
fn sources(fixture: &mut Fixture) -> Vec<(String, String)> {
    let names = fixture.names();
    let read = |name: String| {
        let source = std::fs::read_to_string(fixture.path(&name)).unwrap();
        (name, source)
    };
    names.into_iter().map(read).collect()
}

/// S-01, S-02, and the position in the plan that the task asks for.
#[test]
#[ignore = "needs a clone that has the commit ef59ab8"]
fn the_fixed_queries_find_every_document() {
    let directory: TempDir = workspace(&[("a.md", ""), ("b.md", "")]);
    export_corpus(directory.path());
    let mut fixture = indexed(directory);
    let sources = sources(&mut fixture);
    let borrowed: Vec<_> = sources
        .iter()
        .map(|(name, source)| (name.as_str(), source.as_str()))
        .collect();
    let reference = Reference::new(&borrowed);
    let (mut times, mut missed) = (Vec::new(), Vec::new());
    for (group, queries) in QUERIES.iter().enumerate() {
        for query in *queries {
            let began = Instant::now();
            let hits = search(&mut fixture, query).hits;
            times.push(began.elapsed());
            let found: BTreeSet<_> = hits.iter().map(|hit| hit.path.to_string()).collect();
            let expected = reference.contain(query);
            // Only parts of English words may be missing.
            assert_eq!(found, reference.find(query), "{query}");
            assert!(found.is_subset(&expected), "{query}");
            for name in expected.difference(&found) {
                missed.push(format!("{query}: {name}"));
                assert!(group >= 2, "{query}: {name}");
            }
            assert_eq!(found.is_empty(), *query == "单一写入者", "{query}");
        }
    }
    times.sort();
    println!("missed after all: {missed:#?}");
    println!("median after {:?}, p95 after {:?}", times[34], times[65]);
    assert_eq!(missed.len(), 3, "{missed:?}");

    let hits = search(&mut fixture, "中文检索").hits;
    let plan = hits
        .iter()
        .find(|hit| hit.path.as_str() == "docs/devPlan.md");
    let snippet = &plan.unwrap().snippet;
    println!("snippet after {:?}: {}", snippet.source_span, snippet.text);
    assert_eq!(snippet.highlights, [span(85, 16, 20)]);
    let target = snippet.highlights[0];
    let view = view(&mut fixture, "docs/devPlan.md", Some(target));
    assert_eq!(compare(&view, snippet), Verdict::Match);
    fixture.stop();
}

/// The fifth step of the plan to validate searches: every hit of every query shows its words in the
/// source, and a terminal that opens it shows the same words.
#[test]
#[ignore = "needs a clone that has the commit ef59ab8"]
fn every_hit_leads_to_its_words() {
    std::thread::scope(|scope| {
        for width in [120, 80, 60, 40] {
            scope.spawn(move || open_every_hit(width));
        }
    });
}

fn open_every_hit(width: u32) {
    let directory: TempDir = workspace(&[("a.md", ""), ("b.md", "")]);
    export_corpus(directory.path());
    let mut fixture = indexed(directory);
    let sources = sources(&mut fixture);
    let normal = |text: &str| -> String {
        let characters = text.chars().filter(|found| !found.is_whitespace());
        characters.map(|found| found.to_ascii_lowercase()).collect()
    };
    let (mut hits, mut in_blocks, mut cut) = (0, 0, Vec::new());
    let mut plain = Vec::new();
    for query in QUERIES.iter().copied().flatten() {
        let words: Vec<_> = query.split(' ').map(normal).collect();
        for hit in search(&mut fixture, query).hits {
            let name = hit.path.as_str();
            let case = format!("{query}: {name} at {width}");
            let source = sources.iter().find(|(path, _)| path == name);
            let source = Lines::new(&source.unwrap().1);
            let snippet = &hit.snippet;
            assert_eq!(snippet.text, source.cut(snippet.source_span), "{case}");
            hits += 1;
            let Some(first) = snippet.highlights.first().copied() else {
                // Only the path has the words.
                assert!(
                    words.iter().all(|word| normal(name).contains(word)),
                    "{case}"
                );
                plain.push(case);
                continue;
            };
            // A word whose parts are formatted differently has one mark for each of them.
            let marks = snippet.highlights.iter();
            let marked: String = marks.map(|mark| normal(&source.cut(*mark))).collect();
            let is_found = words.iter().any(|word| marked.contains(word));
            assert!(is_found, "{case} marks {marked}");

            let mut target = view_request(name, viewport(0, 24, width));
            target.source_span = Some(first);
            let reply = fixture.ask::<DocumentViewPrimitive>(target);
            let view = value::<DocumentViewPrimitive>(&reply);
            let verdict = compare(&view, snippet);
            if verdict == Verdict::Match {
                continue;
            }
            assert_eq!(verdict, Verdict::Unknown, "{case}");
            let first_only = SearchSnippet {
                highlights: vec![first],
                ..snippet.clone()
            };
            if compare(&view, &first_only) == Verdict::Match {
                cut.push(case);
                continue;
            }
            // Render gives each text of a diagram the range of the whole diagram, so a client
            // cannot tell. The words have to be on the screen all the same.
            let spans = || view.lines.iter().flat_map(|line| &line.spans);
            let is_in_block = spans().filter_map(|span| span.source_span).any(|range| {
                let lines = range.start().line()..range.end().line();
                lines.len() > 1 && lines.contains(&first.start().line())
            });
            assert!(is_in_block, "{case}");
            let shown: String = spans().map(|span| normal(&span.text)).collect();
            assert!(words.iter().any(|word| shown.contains(word)), "{case}");
            in_blocks += 1;
        }
    }
    println!(
        "{width}: {hits} hits, {in_blocks} in diagrams, only the path: {plain:?}, \
         later marks below the screen: {cut:?}"
    );
    assert!(hits > 0);
    fixture.stop();
}
