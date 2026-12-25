//! Search by path on tables without a database.

use std::time::Instant;

use mdctrl_protocol::domain::search::{SearchFindReply, SearchFindRequest};
use mdctrl_protocol::{DocumentPath, IndexVersion, PageRequest};

use super::find::find;
use super::testing::{Rng, long};
use super::{PathEntry, PathTable};
use crate::dispatch::QueryContext;
use crate::util::{Clock, SystemClock};

/// Paths of the documents in the commit ef59ab8.
const CORPUS: &str = include_str!("../../tests/fixtures/corpus-paths.txt");

fn table<'a>(paths: impl IntoIterator<Item = &'a str>) -> PathTable {
    let entry = |path: &str| PathEntry {
        path: DocumentPath::new(path).unwrap(),
        title: Some(format!("标题 {path}")),
    };
    let mut entries: Vec<_> = paths.into_iter().map(entry).collect();
    entries.sort_by(|first, second| first.path.as_str().cmp(second.path.as_str()));
    PathTable {
        version: IndexVersion(7),
        entries,
    }
}

fn request(pattern: &str, path: Option<&str>, offset: u32, limit: u32) -> SearchFindRequest {
    SearchFindRequest {
        pattern: pattern.to_owned(),
        path: path.map(str::to_owned),
        page: PageRequest { offset, limit },
    }
}

fn paths(reply: &SearchFindReply) -> Vec<&str> {
    reply.hits.iter().map(|hit| hit.path.as_str()).collect()
}

fn all(table: &PathTable, pattern: &str) -> Vec<String> {
    let reply = find(table, &request(pattern, None, 0, u32::MAX), &long()).unwrap();
    assert_eq!(reply.page.total, Some(reply.hits.len() as u64));
    paths(&reply).into_iter().map(str::to_owned).collect()
}

/// S-11.
#[test]
fn the_fixed_patterns_have_a_fixed_order() {
    let corpus = table(CORPUS.lines());
    assert_eq!(corpus.entries.len(), 69);
    let readmes = [
        "README.md",
        "docs/README.md",
        "docs/archive/sessions/README.md",
        "docs/crates/mdctrl-cli/README.md",
        "docs/crates/mdctrl-core/README.md",
        "docs/crates/mdctrl-protocol/README.md",
        "docs/crates/mdctrl-render/README.md",
        "docs/crates/mdctrl-server/README.md",
        "docs/crates/mdctrl-tui/README.md",
        "docs/crates/mdctrl-protocol/domain/document.md",
    ];
    let expected: [(&str, &[&str]); 9] = [
        ("devplan", &["docs/devPlan.md"]),
        ("srvidx", &["docs/crates/mdctrl-server/index.md"]),
        ("readme", &readmes),
        (
            "SEARCH",
            &[
                "docs/crates/mdctrl-protocol/domain/search.md",
                "docs/crates/mdctrl-tui/search-health.md",
            ],
        ),
        // The words can have any order.
        (
            "srv readme",
            &[
                "docs/crates/mdctrl-server/README.md",
                "docs/archive/sessions/README.md",
            ],
        ),
        (
            "index protocol",
            &["docs/crates/mdctrl-protocol/domain/index.md"],
        ),
        (
            "docs/arch",
            &[
                "docs/architecture.md",
                "docs/archive/sessions/README.md",
                "docs/crates/mdctrl-core/history.md",
                "docs/crates/mdctrl-tui/search-health.md",
                "docs/crates/mdctrl-protocol/domain/search.md",
                "docs/crates/mdctrl-protocol/domain/health.md",
                "docs/crates/mdctrl-protocol/domain/history.md",
            ],
        ),
        ("tui/lay", &["docs/crates/mdctrl-tui/layout.md"]),
        ("!a", &[]),
    ];
    for (pattern, expected) in expected {
        let found = all(&corpus, pattern);
        assert_eq!(found[..found.len().min(10)], *expected, "{pattern}");
    }
    for pattern in ["", " ", "\t\n", "\u{3000}"] {
        let reply = find(&corpus, &request(pattern, None, 0, 10), &long()).unwrap();
        assert!(reply.hits.is_empty());
        assert_eq!((reply.page.total, reply.page.truncated), (Some(0), false));
        assert_eq!(reply.index_version, IndexVersion(7));
    }
}

#[test]
fn names_come_before_directories() {
    let found = |paths: &[&str], pattern| all(&table(paths.iter().copied()), pattern);
    // Letters next to each other in the directories, apart in the name.
    let paths = ["index/other.md", "x/in-dex.md"];
    assert_eq!(found(&paths, "index"), ["x/in-dex.md", "index/other.md"]);
    // One word in the name is not enough.
    let paths = ["guide/setup.md", "x/guide-setup.md"];
    let expected = ["x/guide-setup.md", "guide/setup.md"];
    assert_eq!(found(&paths, "guide setup"), expected);
    // Equal scores are in the order of the bytes.
    let paths = ["乙/a.md", "b/a.md", "B/a.md"];
    assert_eq!(found(&paths, "a.md"), ["B/a.md", "b/a.md", "乙/a.md"]);
}

/// S-11 with F9.
#[test]
fn every_character_of_a_pattern_is_plain_text() {
    let names = [
        "!a.md",
        "$^.md",
        "'quoted'.md",
        "100%/x_y.md",
        "ReadMe.md",
        "a b.md",
        "back\\slash.md",
        "cafe\u{301}.md",
        "café.md",
        "ÄRGER.md",
        "设计/中文 检索方案.md",
        "readme.md",
        "👩‍👩‍👧.md",
    ];
    // The backslash is not allowed in a path.
    let table = table(names.into_iter().filter(|name| !name.contains('\\')));
    for (pattern, expected) in [
        ("!a", vec!["!a.md"]),
        ("^", vec!["$^.md"]),
        ("$", vec!["$^.md"]),
        ("'q", vec!["'quoted'.md"]),
        ("%", vec!["100%/x_y.md"]),
        ("_", vec!["100%/x_y.md"]),
        ("a\\ b", vec![]),
        ("\\", vec![]),
        ("中\\", vec![]),
        ("检索", vec!["设计/中文 检索方案.md"]),
        ("中索案", vec!["设计/中文 检索方案.md"]),
        ("方案 设计", vec!["设计/中文 检索方案.md"]),
        ("检索\u{3000}中文", vec!["设计/中文 检索方案.md"]),
        ("索检", vec![]),
        ("ärger", vec!["ÄRGER.md"]),
        // Marks count, and the two spellings are different texts.
        ("é", vec!["café.md"]),
        ("e\u{301}", vec!["cafe\u{301}.md"]),
        ("cafe", vec!["cafe\u{301}.md"]),
        ("\u{200d}", vec!["👩‍👩‍👧.md"]),
        ("README", vec!["ReadMe.md", "readme.md"]),
    ] {
        let mut found = all(&table, pattern);
        found.sort();
        assert_eq!(found, expected, "{pattern:?}");
    }
}

#[test]
fn a_prefix_is_compared_literally_and_pages_are_complete() {
    let corpus = table(CORPUS.lines());
    let within = |prefix, offset, limit| {
        let request = request("md", prefix, offset, limit);
        find(&corpus, &request, &long()).unwrap()
    };
    for (prefix, expected) in [
        (None, 69),
        (Some(""), 69),
        (Some("docs/"), 64),
        (Some("docs/crates/mdctrl-t"), 8),
        (Some("docs/crates/mdctrl-tui/"), 8),
        (Some("Docs/"), 0),
        (Some("docs/devPlan.md"), 1),
        (Some("zz"), 0),
    ] {
        let reply = within(prefix, 0, 1000);
        assert_eq!(reply.hits.len(), expected, "{prefix:?}");
        let prefix = prefix.unwrap_or_default();
        assert!(paths(&reply).iter().all(|path| path.starts_with(prefix)));
    }
    let whole = within(None, 0, 1000).hits;
    assert_eq!(
        whole[0].title.as_deref(),
        Some("标题 .github/PULL_REQUEST_TEMPLATE.md")
    );
    for limit in [1, 10, 68, 69, 70] {
        let mut pages = Vec::new();
        loop {
            let reply = within(None, u32::try_from(pages.len()).unwrap(), limit);
            assert_eq!(reply.page.total, Some(69));
            pages.extend(reply.hits);
            assert_eq!(reply.page.truncated, pages.len() < 69);
            if !reply.page.truncated {
                break;
            }
        }
        assert_eq!(pages, whole, "{limit}");
    }
    let end = within(None, u32::MAX, u32::MAX);
    assert_eq!((end.hits.len(), end.page.truncated), (0, false));
    let nothing = within(None, 0, 0);
    assert_eq!((nothing.hits.len(), nothing.page.truncated), (0, true));
}

/// Whether something is found is a simple rule, which the library must not change.
#[test]
fn random_patterns_find_what_the_rule_says() {
    let alphabet: Vec<char> = "aAbB1/-._ !^$'%中文检索éÉ\u{301}".chars().collect();
    let mut random = Rng::default();
    let mut text = |limit: usize| -> String {
        let count = 1 + random.below(limit);
        (0..count)
            .map(|_| alphabet[random.below(alphabet.len())])
            .collect()
    };
    let names: Vec<_> = std::iter::repeat_with(|| text(14))
        .filter(|name| DocumentPath::new(name.as_str()).is_ok())
        .take(300)
        .collect();
    let table = table(names.iter().map(String::as_str));
    let fold = |text: &str| -> Vec<char> { text.to_lowercase().chars().collect() };
    let mut count = 0;
    for _ in 0..2_000 {
        let pattern = text(5);
        let words: Vec<_> = pattern.split_whitespace().map(fold).collect();
        let is_match = |entry: &&PathEntry| {
            let path = fold(entry.path.as_str());
            words.iter().all(|word| {
                let mut rest = path.iter();
                word.iter().all(|wanted| rest.any(|found| found == wanted))
            })
        };
        let mut expected: Vec<_> = table.entries.iter().filter(is_match).collect();
        if words.is_empty() {
            expected.clear();
        }
        let mut found = all(&table, &pattern);
        found.sort();
        let expected: Vec<_> = expected.iter().map(|entry| entry.path.as_str()).collect();
        assert_eq!(found, expected, "{pattern:?}");
        count += found.len();
    }
    assert!(count > 10_000, "{count}");
}

/// Longest pattern and longest paths, where the library changes to a simpler method.
#[test]
fn long_texts_are_matched() {
    let path = format!("{}.md", "ab/".repeat(1_300));
    let table = table([path.as_str(), "a.md"]);
    assert_eq!(all(&table, &"ab".repeat(128)), [path]);
}

#[test]
fn nobody_waits_for_a_search_that_is_not_wanted_any_more() {
    let corpus = table(CORPUS.lines());
    let code = |context: &QueryContext| {
        let result = find(&corpus, &request("md", None, 0, 10), context);
        result.unwrap_err().primary().code().to_string()
    };
    let late = QueryContext {
        deadline: SystemClock.instant(),
        ..long()
    };
    assert_eq!(code(&late), "runtime.timeout");
    let cancelled = long();
    cancelled.cancel.cancel();
    assert_eq!(code(&cancelled), "runtime.cancelled");
}

/// Number for the design, measured in a release build.
#[test]
#[ignore = "measures the time"]
fn ten_thousand_paths_are_searched_quickly() {
    let words = [
        "design", "索引", "server", "guide", "note", "检索", "plan", "api",
    ];
    let mut random = Rng::default();
    let mut word = || words[random.below(words.len())];
    let names: Vec<_> = (0..10_000)
        .map(|number| format!("docs/{}/{}/{}-{number}.md", word(), word(), word()))
        .collect();
    let table = table(names.iter().map(String::as_str));
    let mut times = Vec::new();
    for _ in 0..50 {
        for pattern in [
            "d",
            "plan",
            "srvgd",
            "索引",
            "server 99",
            "docs/design/api-12",
            "zzz",
        ] {
            let began = Instant::now();
            find(&table, &request(pattern, None, 0, 50), &long()).unwrap();
            times.push(began.elapsed());
        }
    }
    times.sort();
    println!(
        "median {:?}, p95 {:?}",
        times[times.len() / 2],
        times[times.len() * 95 / 100]
    );
}
