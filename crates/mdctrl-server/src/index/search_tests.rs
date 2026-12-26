//! Searches on a real database, without the services.

use std::collections::BTreeSet;
use std::sync::Arc;
use std::time::{Duration, Instant};

use mdctrl_core::workspace::{IndexConfig, IndexWeights, Tokenizer};
use mdctrl_protocol::domain::search::{SearchHit, SearchQueryReply, SearchQueryRequest};
use mdctrl_protocol::{IndexVersion, PageRequest, SourceSpan};
use rusqlite::Connection;

use super::gate::Gate;
use super::open::OpenedIndex;
use super::query::{build_match, describe, rank, search};
use super::snippet::Marked;
use super::testing::{Database, Lines, Reference, Rng, long};
use super::text::SEPARATOR;
use crate::model::parse_document;

/// Finished index with the sources it was made of.
struct Library {
    sources: Vec<(String, String)>,
    gate: Gate,
    writer: Connection,
    _database: Database,
}

impl Library {
    fn new(documents: &[(&str, &str)]) -> Self {
        Self::with(documents, IndexConfig::default())
    }

    fn with(documents: &[(&str, &str)], config: IndexConfig) -> Self {
        let database = Database::with(documents, config);
        let OpenedIndex {
            writer,
            readers,
            paths,
            ..
        } = database.open().unwrap();
        let gate = Gate::new(|| {});
        gate.open(readers, paths);
        let owned = |(path, source): &(&str, &str)| ((*path).to_owned(), (*source).to_owned());
        Self {
            sources: documents.iter().map(owned).collect(),
            gate,
            writer,
            _database: database,
        }
    }

    /// Searches and checks everything that holds for each reply.
    fn page(&self, query: &str, path: Option<&str>, page: PageRequest) -> SearchQueryReply {
        let request = SearchQueryRequest {
            query: query.to_owned(),
            path: path.map(str::to_owned),
            page,
        };
        let context = long();
        let found = self
            .gate
            .read(&context, |snapshot| search(snapshot, &request, &context));
        let reply = found.unwrap().unwrap();
        assert_eq!(reply.page.total, None);
        for hit in &reply.hits {
            assert!(hit.score.is_finite());
            let (_, source) = self
                .sources
                .iter()
                .find(|(path, _)| path == hit.path.as_str())
                .unwrap();
            check(source, hit);
        }
        reply
    }

    fn search(&self, query: &str) -> Vec<SearchHit> {
        let page = PageRequest {
            offset: 0,
            limit: 1000,
        };
        self.page(query, None, page).hits
    }

    fn paths(&self, query: &str) -> BTreeSet<String> {
        let hits = self.search(query);
        hits.iter().map(|hit| hit.path.to_string()).collect()
    }
}

/// A snippet repeats the source, and its three fields are enough to find the highlights in it.
fn check(source: &str, hit: &SearchHit) {
    let snippet = &hit.snippet;
    let lines = Lines::new(source);
    let bounds = snippet.source_span;
    assert_eq!(snippet.text, lines.cut(bounds), "{hit:?}");
    assert_eq!(snippet.text, snippet.text.trim_end(), "{hit:?}");
    assert!(snippet.text.chars().count() <= 120, "{hit:?}");
    let mut last = bounds.start();
    for highlight in &snippet.highlights {
        assert!(last <= highlight.start(), "{hit:?}");
        assert!(highlight.start() < highlight.end(), "{hit:?}");
        assert!(highlight.end() <= bounds.end(), "{hit:?}");
        assert_eq!(
            cut(&snippet.text, bounds, *highlight),
            lines.cut(*highlight)
        );
        last = highlight.end();
    }
}

/// Finds a range the way a client does.
fn cut(text: &str, bounds: SourceSpan, range: SourceSpan) -> String {
    let (mut line, mut column) = (bounds.start().line(), bounds.start().column());
    let mut found = String::new();
    for character in text.chars() {
        let here = (line, column);
        let at = |position: mdctrl_protocol::SourcePosition| (position.line(), position.column());
        if at(range.start()) <= here && here < at(range.end()) {
            found.push(character);
        }
        (line, column) = match character {
            '\n' => (line + 1, 1),
            _ => (line, column + 1),
        };
    }
    found
}

/// Snippet with brackets around its highlights and the place where it starts.
fn shown(hit: &SearchHit) -> String {
    let snippet = &hit.snippet;
    let start = snippet.source_span.start();
    let mut text = String::new();
    let mut last = start;
    for highlight in &snippet.highlights {
        let before = SourceSpan::new(last, highlight.start()).unwrap();
        text += &cut(&snippet.text, snippet.source_span, before);
        text += &format!("[{}]", cut(&snippet.text, snippet.source_span, *highlight));
        last = highlight.end();
    }
    let rest = SourceSpan::new(last, snippet.source_span.end()).unwrap();
    text += &cut(&snippet.text, snippet.source_span, rest);
    format!("{}:{} {text}", start.line(), start.column())
}

fn only(source: &str, query: &str) -> String {
    let library = Library::new(&[("only.md", source)]);
    let hits = library.search(query);
    assert_eq!(hits.len(), 1, "{query:?} in {source:?}");
    shown(&hits[0])
}

// Expressions.

#[test]
fn queries_become_phrases() {
    let expression = |query: &str, tokenizer| {
        let found = build_match(query, tokenizer);
        found.map(|found| found.as_str().to_owned())
    };
    for (query, expected) in [
        ("检索", "\"检索\""),
        ("索引 重建", "\"索引\" AND \"重建\""),
        ("FTS5 分词", "\"FTS5\"* AND \"分词\""),
        ("DocModel缓存", "\"DocModel缓存\""),
        ("a\" OR b*", "\"a\"\"\" AND \"OR\"* AND \"b*\""),
        ("\u{3000}中\u{a0}文\t\n", "\"中\" AND \"文\""),
        ("a\u{0}b\u{9b}c", "\"a\"* AND \"b\"* AND \"c\"*"),
        ("\"", "\"\"\"\""),
    ] {
        let found = expression(query, Tokenizer::Simple);
        assert_eq!(found.as_deref(), Some(expected), "{query:?}");
    }
    let separator = SEPARATOR.to_string();
    for query in ["", " \t\r\n\u{3000}", "\u{0}\u{7f}", &separator] {
        assert_eq!(expression(query, Tokenizer::Simple), None, "{query:?}");
    }
    // Shorter words have no trigram.
    assert_eq!(expression("中文检索 索引", Tokenizer::Trigram), None);
    let found = expression("中文检索", Tokenizer::Trigram);
    assert_eq!(found.as_deref(), Some("\"中文检索\""));
}

#[test]
fn marks_are_taken_out_of_the_text() {
    let marked = Marked::parse("一\u{1}中文\u{2}二\u{1}a\u{2}\u{1}b\u{2}").unwrap();
    assert_eq!(marked.text, "一中文二ab");
    assert_eq!(marked.hits, [3..9, 12..13, 13..14]);
    assert!(Marked::parse("没有").is_none());
}

/// S-04. No input is a syntax error, and none has a meaning beyond its text.
#[test]
fn every_query_is_plain_text() {
    let text = "OR NEAR( a:b -x 100% \"quoted\" a* ^x {y} title:中 _z";
    let library = Library::new(&[("a.md", text), ("b.md", "a b x y z 中 near or")]);
    for query in [
        "NEAR(",
        "a:b",
        "-x",
        "%",
        "\"",
        "*",
        "a*",
        "^x",
        "{y}",
        "title:中",
        "_z",
        "\"quoted\"",
    ] {
        assert_eq!(
            library.paths(query),
            BTreeSet::from(["a.md".into()]),
            "{query}"
        );
    }
    // An operator is a word like any other.
    assert_eq!(library.paths("OR").len(), 2);
    assert_eq!(library.paths("a OR 没有").len(), 0);
    assert_eq!(library.paths("NOT").len(), 0);
    for query in ["", "  ", "\u{3000}\n", "\u{0}"] {
        assert!(library.search(query).is_empty());
    }
    let mut random = Rng::default();
    for _ in 0..3_000 {
        let count = 1 + random.below(12);
        let query: String = (0..count).map(|_| random.character()).collect();
        library.search(&query);
    }
}

// Which documents are found.

/// S-03 and S-05.
#[test]
fn words_are_found_inside_of_texts_but_not_across_blocks() {
    assert_eq!(only("先谈文档化。", "文档"), "1:1 先谈[文档]化。");
    let library = Library::new(&[
        ("blocks.md", "以中\n\n文开头"),
        ("lines.md", "以中\n文开头"),
        ("cells.md", "| 中 | 文 |\n| - | - |\n| 中 | 文 |"),
        ("items.md", "- 中\n- 文"),
        ("word.md", "frontmatter"),
        ("both.md", "中间隔开文字"),
    ]);
    assert_eq!(library.paths("中文"), BTreeSet::from(["lines.md".into()]));
    assert_eq!(library.paths("中 文").len(), 5);
    // Letters are found from the start of a word.
    assert_eq!(library.paths("front").len(), 1);
    assert_eq!(library.paths("FRONTmatter").len(), 1);
    assert!(library.paths("matter").is_empty());
}

/// The rule of the design, applied to the texts themselves, finds the same documents.
#[test]
fn random_queries_find_what_the_rule_says() {
    let pieces = [
        "中文",
        "检索",
        "文档",
        "a",
        "Ab",
        "b1",
        "12",
        " ",
        " ",
        "\n",
        "\n\n",
        "**",
        "`",
        "，",
        "&amp;",
        "\\*",
        "# ",
        "- ",
        "> ",
        "|",
        "\u{3000}",
        "é",
        "e\u{301}",
        "👩‍👩‍👧",
        "\u{1b}",
        "[x](中)",
        "title: 中\n",
        "---\n",
        "\t",
        "\r",
        "\r\n",
        "_",
        "\u{202e}",
    ];
    let mut random = Rng::default();
    let mut documents = Vec::new();
    while documents.len() < 400 {
        let count = 1 + random.below(30);
        let source: String = (0..count)
            .map(|_| pieces[random.below(pieces.len())])
            .collect();
        if parse_document(source.as_str().into()).is_ok() {
            documents.push((format!("{}.md", documents.len()), source));
        }
    }
    let borrowed: Vec<_> = documents
        .iter()
        .map(|(path, source)| (path.as_str(), source.as_str()))
        .collect();
    let library = Library::new(&borrowed);
    let reference = Reference::new(&borrowed);
    let mut found = 0;
    for _ in 0..1_500 {
        // A piece of a document, or of several.
        let count = 1 + random.below(2);
        let query: Vec<String> = (0..count)
            .map(|_| {
                let (_, source) = &documents[random.below(documents.len())];
                let characters: Vec<char> = source.chars().collect();
                let start = random.below(characters.len());
                let length = 1 + random.below(5);
                characters[start..].iter().take(length).collect()
            })
            .collect();
        let query = query.join(" ");
        let hits = library.search(&query);
        let paths: BTreeSet<_> = hits.iter().map(|hit| hit.path.to_string()).collect();
        assert_eq!(paths.len(), hits.len());
        assert_eq!(paths, reference.find(&query), "{query:?}");
        found += hits.len();
    }
    assert!(found > 10_000, "{found}");
}

// Snippets.

/// S-06 and S-07.
#[test]
fn snippets_repeat_the_source_around_the_hit() {
    for (source, query, expected) in [
        // Marks and entities stay as they are written.
        (
            "见 **中文**检索 &amp; 排序",
            "中文检索",
            "1:1 见 **[中文]**[检索] &amp; 排序",
        ),
        ("a &amp; b", "&", "1:1 a [&amp;] b"),
        ("甲&amp;乙", "甲&乙", "1:1 [甲&amp;乙]"),
        ("a\\*b", "*", "1:1 a[\\*]b"),
        (
            "预 cafe\u{301} 组合",
            "cafe\u{301}",
            "1:1 预 [cafe\u{301}] 组合",
        ),
        ("👩‍👩‍👧 家庭 🇨🇳", "家庭", "1:1 👩‍👩‍👧 [家庭] 🇨🇳"),
        ("\u{feff}一\r\n\r\n二 三\r\n", "三", "3:1 二 [三]"),
        // The start of the line belongs to the syntax.
        ("- [ ] 任务一", "任务", "1:7 [任务]一"),
        ("## 二级 `码` 标题 ##", "标题", "1:4 二级 `码` [标题] ##"),
        ("> - 引用中", "引用", "1:5 [引用]中"),
        (
            "| 甲 | 乙 |\n| - | - |\n| 丙 | 丁 |",
            "丁",
            "3:3 丙 | [丁] |",
        ),
        // Several hits, where neighbours are one range, and one hit that goes on in the next line.
        ("检索与检索检索", "检索", "1:1 [检索]与[检索检索]"),
        ("以中\n  文开头\n后", "中文", "1:1 以[中]\n  [文]开头"),
        ("> 以中\n> 文开头", "中文", "1:3 以[中]\n> [文]开头"),
        ("a b\nc", "b c", "1:1 a [b]"),
        // A prefix marks the whole word.
        ("用 devPlan 说明", "devPl", "1:1 用 [devPlan] 说明"),
        // The body comes first, then headings, title and values.
        ("# 标题\n\n正文提到标题", "标题", "3:1 正文提到[标题]"),
        ("# 标题\n\n正文", "标题", "1:3 [标题]"),
        ("---\ntitle: 中文名\n---\n# 标题", "文名", "2:8 中[文名]"),
        ("---\nowner: 张三\n---\n正文", "张三", "2:1 owner: [张三]"),
        (
            "+++\nowner = \"张三\"\n+++\n正文",
            "张三",
            "2:1 owner = \"[张三]\"",
        ),
        (
            "---\ntags:\n  - 甲\n  - 乙 二\n---\n",
            "乙",
            "4:3 - [乙] 二",
        ),
        (
            "---\nnote: >\n  折叠\n  文字\n---\n正文",
            "折叠文字",
            "2:1 [note: >\n  折叠\n  文字]",
        ),
        // Only the path.
        ("---\nk: v\n---\n\n- 首项\n- 次项", "only", "5:3 首项"),
        ("# 标题 **强调**\n\n正文", "only.md", "1:3 标题 **强调**"),
        ("", "only", "1:1 "),
        ("---\nk: v\n---\n", "only", "1:1 "),
        ("<!-- 注释 -->\n\n---\n", "only", "1:1 "),
    ] {
        assert_eq!(only(source, query), expected, "{query:?} in {source:?}");
    }
}

#[test]
fn long_lines_are_cut_near_the_hit() {
    let source = format!("{}中文{}中文", "前".repeat(50), "后".repeat(200));
    let library = Library::new(&[("a.md", &source)]);
    let hits = library.search("中文");
    let snippet = &hits[0].snippet;
    assert_eq!(snippet.source_span.start().column(), 21);
    assert_eq!(snippet.text.chars().count(), 120);
    assert_eq!(snippet.highlights.len(), 1);

    // A hit that is longer than the snippet keeps its start.
    let words = "字".repeat(150);
    let library = Library::new(&[("a.md", &words)]);
    let hits = library.search(&words);
    let snippet = &hits[0].snippet;
    assert_eq!(snippet.highlights, [snippet.source_span]);
    assert_eq!(snippet.text.chars().count(), 120);
}

/// Counting every hit from the start of its line would take minutes here.
#[test]
fn many_hits_in_a_line_take_linear_time() {
    let began = Instant::now();
    let library = Library::new(&[("a.md", &"中文".repeat(200_000))]);
    assert_eq!(library.search("中")[0].snippet.highlights.len(), 60);
    assert!(began.elapsed() < Duration::from_secs(20));
}

// Order and pages.

/// S-08.
#[test]
fn pages_are_ranked_and_complete() {
    let names: Vec<_> = (0..25).map(|index| format!("同分/{index}.md")).collect();
    let mut documents: Vec<_> = names.iter().map(|name| (name.as_str(), "检索")).collect();
    documents.push(("z.md", "# 检索\n\n检索检索"));
    let library = Library::new(&documents);
    let all = library.search("检索");
    assert_eq!(all.len(), 26);
    assert_eq!(all[0].path.as_str(), "z.md");
    assert!(all[0].score > all[1].score);
    let mut sorted = names.clone();
    sorted.sort();
    let rest: Vec<_> = all[1..].iter().map(|hit| hit.path.to_string()).collect();
    assert_eq!(rest, sorted);

    for limit in [1, 7, 13, 26, 30] {
        let mut pages = Vec::new();
        loop {
            let offset = u32::try_from(pages.len()).unwrap();
            let reply = library.page("检索", None, PageRequest { offset, limit });
            pages.extend(reply.hits);
            assert_eq!(reply.page.truncated, pages.len() < 26, "{limit}");
            if !reply.page.truncated {
                break;
            }
        }
        assert_eq!(pages, all, "{limit}");
    }
    let page = |offset, limit| {
        let reply = library.page("检索", None, PageRequest { offset, limit });
        (reply.hits.len(), reply.page.truncated)
    };
    assert_eq!(page(26, 5), (0, false));
    assert_eq!(page(u32::MAX, u32::MAX), (0, false));
    assert_eq!(page(3, 0), (0, true));
}

#[test]
fn weights_decide_about_the_order() {
    let documents = [("heading.md", "# 检索\n\n甲"), ("text.md", "# 甲\n\n检索")];
    let first = |title, body| {
        let weights = IndexWeights {
            title,
            body,
            ..IndexWeights::default()
        };
        let config = IndexConfig {
            weights,
            ..IndexConfig::default()
        };
        let hits = Library::with(&documents, config).search("检索");
        assert_eq!(hits.len(), 2);
        hits[0].path.to_string()
    };
    assert_eq!(first(3.0, 1.0), "heading.md");
    assert_eq!(first(1.0, 3.0), "text.md");
    // Such numbers are allowed, but their sums are not finite.
    first(f64::MAX, f64::MAX);
    first(0.0, 0.0);
}

/// S-09.
#[test]
fn a_path_is_compared_literally() {
    let names = [
        "docs/a.md",
        "docs2/b.md",
        "100%/c.md",
        "1000/d.md",
        "x_y/e.md",
        "xzy/f.md",
    ];
    let documents: Vec<_> = names.iter().map(|name| (*name, "检索")).collect();
    let library = Library::new(&documents);
    let page = PageRequest {
        offset: 0,
        limit: 10,
    };
    for (prefix, expected) in [
        (None, 6),
        (Some(""), 6),
        (Some("docs/"), 1),
        (Some("docs"), 2),
        (Some("100%"), 1),
        (Some("x_"), 1),
        (Some("Docs"), 0),
        (Some("docs/a.md"), 1),
    ] {
        let found = library.page("检索", prefix, page).hits.len();
        assert_eq!(found, expected, "{prefix:?}");
    }
}

#[test]
fn a_trigram_index_finds_words_of_three_characters() {
    let config = IndexConfig {
        tokenizer: Tokenizer::Trigram,
        ..IndexConfig::default()
    };
    let documents = [("a.md", "见 **中文**检索 frontmatter"), ("b.md", "中文")];
    let library = Library::with(&documents, config);
    let hits = library.search("中文检索");
    assert_eq!(hits.len(), 1);
    assert_eq!(shown(&hits[0]), "1:1 见 **[中文]**[检索] frontmatter");
    assert_eq!(library.search("matter").len(), 1);
    assert!(library.search("中文").is_empty());
}

// Versions.

/// I-12, and the server part of E-17.
#[test]
fn a_reply_comes_from_one_version() {
    let mut library = Library::new(&[("a.md", "旧的检索"), ("b.md", "检索")]);
    let page = PageRequest {
        offset: 0,
        limit: 10,
    };
    let context = long();
    let expression = build_match("检索", Tokenizer::Simple).unwrap();
    let Library { gate, writer, .. } = &mut library;
    let (hits, version) = gate
        .read(&context, |snapshot| {
            let (ranked, _) = rank(snapshot, &expression, "", page)?;
            // The next version is committed and published in between.
            let batch = writer.transaction().unwrap();
            batch
                .execute_batch(
                    "UPDATE documents SET source = '新的', title = '新的';
                     DELETE FROM text_segments; DELETE FROM fts;
                     UPDATE index_meta SET value = '2' WHERE key = 'index_version';",
                )
                .unwrap();
            batch.commit().unwrap();
            let paths = super::rows::path_table(writer, IndexVersion(2)).unwrap();
            gate.publish(Arc::new(paths));
            let hits = describe(&snapshot.transaction, &expression, ranked, &context)?;
            Ok((hits, snapshot.version))
        })
        .unwrap()
        .unwrap();
    assert_eq!(version, IndexVersion(1));
    let texts: BTreeSet<_> = hits.iter().map(shown).collect();
    assert_eq!(
        texts,
        BTreeSet::from(["1:1 旧的[检索]".to_owned(), "1:1 [检索]".to_owned()])
    );
    let reply = library.page("检索", None, page);
    assert_eq!(
        (reply.index_version, reply.hits.len()),
        (IndexVersion(2), 0)
    );
}

/// The reference itself.
#[test]
fn the_rule_finds_words_of_letters_and_digits_from_their_start() {
    for (text, word, expected) in [
        ("frontmatter", "front", true),
        ("frontmatter", "matter", false),
        ("a1b2", "1b", true),
        ("12", "2", false),
        ("a b", "ab", false),
        ("中 文", "中文", true),
    ] {
        let reference = Reference::new(&[("x.md", text)]);
        assert_eq!(
            reference.find(word).len(),
            usize::from(expected),
            "{text} {word}"
        );
        assert_eq!(reference.contain(word).len(), 1, "{text} {word}");
    }
}
