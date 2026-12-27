//! Rows of the link graph and how they follow the documents, without the services.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use mdctrl_core::EffectiveConfig;
use mdctrl_protocol::CoverageReason::ReadFailed;
use mdctrl_protocol::domain::common::LinkKind;
use mdctrl_protocol::{AnchorId, DocumentPath, IndexVersion, PageRequest};
use rusqlite::Connection;

use super::batch::{Change, apply};
use super::extract::extract;
use super::job::Halt;
use super::links::Resolver;
use super::testing::{LINKED, Rng, content, model};
use super::{IndexSnapshot, PathTable, rows, schema};
use crate::dispatch::CancelToken;
use crate::util::testing::TempDir;
use crate::workspace::testing::{HookedFs, RealFs, workspace_of};

/// Database in memory next to a directory with the files that are no documents.
struct Graph {
    directory: TempDir,
    connection: Connection,
}

impl Graph {
    fn new() -> Self {
        let connection = Connection::open_in_memory().unwrap();
        connection
            .pragma_update(None, "foreign_keys", true)
            .unwrap();
        // The words do not matter here, and this tokenizer needs no extension.
        schema::create(&connection, mdctrl_core::workspace::Tokenizer::Trigram).unwrap();
        let directory = TempDir::new();
        // The root has to be a workspace.
        directory.write(".mdctrl/meta.toml", "");
        Self {
            directory,
            connection,
        }
    }

    /// F8, built like the first index.
    fn linked() -> Self {
        let graph = Self::new();
        graph.directory.write("img/p.png", "p");
        graph.build(LINKED);
        graph
    }

    fn build<'a>(&self, documents: impl IntoIterator<Item = (&'a str, &'a str)>) {
        for (name, source) in documents {
            let content = content(source);
            rows::insert_document(&self.connection, &path(name), Some(&content), 1).unwrap();
        }
        let halt = Halt::new(&CancelToken::default(), None);
        let resolver = self.resolver(&halt);
        resolver.resolve_all().unwrap();
    }

    fn resolver<'a>(&'a self, halt: &'a Halt) -> Resolver<'a> {
        let workspace = workspace_of(self.directory.path(), Arc::new(RealFs));
        Resolver::new(&self.connection, workspace, halt)
    }

    fn apply(&mut self, changes: Vec<(&str, Change)>, files: &[&str]) {
        let changes: Vec<_> = changes
            .into_iter()
            .map(|(name, change)| (path(name), change))
            .collect();
        let files: Vec<_> = files.iter().map(|name| path(name)).collect();
        let workspace = workspace_of(self.directory.path(), Arc::new(RealFs));
        let transaction = self.connection.transaction().unwrap();
        let halt = Halt::new(&CancelToken::default(), None);
        let resolver = Resolver::new(&transaction, workspace, &halt);
        apply(&transaction, &resolver, &changes, &files, 2).unwrap();
        drop(resolver);
        transaction.commit().unwrap();
        self.check();
    }

    /// What holds after every transaction.
    fn check(&self) {
        let one = |sql: &str| -> i64 {
            self.connection
                .query_row(sql, [], |row| row.get(0))
                .unwrap()
        };
        let documents = one("SELECT count(*) FROM documents WHERE indexed_at > 0");
        let texts = one("SELECT count(*) FROM fts");
        let same = "SELECT count(*) FROM documents AS d JOIN fts AS f ON f.rowid = d.doc_id
                    WHERE f.path = d.path";
        assert_eq!((texts, one(same)), (documents, documents));
        let mut broken = self.connection.prepare("PRAGMA foreign_key_check").unwrap();
        assert!(!broken.exists([]).unwrap());
    }

    fn rows(&self, sql: &str) -> Vec<String> {
        let mut statement = self.connection.prepare(sql).unwrap();
        let rows = statement.query_map([], |row| row.get(0)).unwrap();
        rows.map(Result::unwrap).collect()
    }

    /// Every link as `source number kind path anchor anchor_ok`.
    fn edges(&self) -> Vec<String> {
        self.rows(
            "SELECT d.path || ' ' || l.seq || ' ' || l.kind || ' ' ||
                    coalesce(l.target_path, '-') || ' ' || coalesce(l.target_anchor, '-') || ' ' ||
                    coalesce(l.anchor_ok, '-')
             FROM links AS l JOIN documents AS d ON d.doc_id = l.src_doc_id
             ORDER BY d.path, l.seq",
        )
    }

    /// Everything that does not depend on the order of the changes.
    fn contents(&self) -> Vec<String> {
        let mut found = self.edges();
        for sql in [
            "SELECT path || ' ' || coalesce(fingerprint, '-') || ' ' || coalesce(title, '-') || ' '
                    || coalesce(size, '-') || ' ' || coalesce(source, '-') || ' ' || stale
             FROM documents ORDER BY path",
            "SELECT path || '|' || title || '|' || headings || '|' || body || '|' || meta
             FROM fts ORDER BY path",
            "SELECT d.path || ' ' || s.field || ' ' || s.seq || ' ' || s.text_start || ' ' ||
                    s.text_end || ' ' || s.src_start_line || ' ' || s.src_start_col || ' ' ||
                    s.src_end_line || ' ' || s.src_end_col || ' ' || s.linear
             FROM text_segments AS s JOIN documents AS d ON d.doc_id = s.doc_id ORDER BY 1",
            "SELECT d.path || ' ' || a.anchor || ' ' || a.block_id || ' ' || a.line
             FROM anchors AS a JOIN documents AS d ON d.doc_id = a.doc_id ORDER BY 1",
            "SELECT d.path || ' ' || l.seq || ' ' || l.raw_target || ' ' || l.src_start_line || ':'
                    || l.src_start_col || '-' || l.src_end_line || ':' || l.src_end_col
             FROM links AS l JOIN documents AS d ON d.doc_id = l.src_doc_id ORDER BY 1",
        ] {
            found.extend(self.rows(sql));
        }
        found
    }

    fn snapshot(&mut self) -> IndexSnapshot<'_> {
        let version = IndexVersion(1);
        IndexSnapshot {
            transaction: self.connection.transaction().unwrap(),
            version,
            weights: EffectiveConfig::default().index.weights,
            paths: Arc::new(PathTable {
                version,
                entries: Vec::new(),
            }),
        }
    }
}

fn path(name: &str) -> DocumentPath {
    DocumentPath::new(name).unwrap()
}

fn write(source: &str) -> Change {
    Change::Write(Box::new(content(source)))
}

fn source_of(name: &str) -> &'static str {
    LINKED.iter().find(|(known, _)| *known == name).unwrap().1
}

fn page(offset: u32, limit: u32) -> PageRequest {
    PageRequest { offset, limit }
}

/// Lines of the first list that the second one does not have.
fn missing(first: &[String], second: &[String]) -> Vec<String> {
    let second: BTreeSet<_> = second.iter().collect();
    first
        .iter()
        .filter(|line| !second.contains(line))
        .cloned()
        .collect()
}

const EDGES: [&str; 13] = [
    "a.md 0 Document b.md - -",
    "a.md 1 Document b.md 第一节 1",
    "a.md 2 Document a.md 甲 1",
    "a.md 3 Resource img/p.png - -",
    "a.md 4 Resource img/p.png - -",
    "b.md 0 Document a.md 甲 1",
    "b.md 1 Document docs/c.md - -",
    "docs/c.md 0 Document a.md - -",
    "docs/c.md 1 Document docs/d.md 丁 1",
    "docs/c.md 2 Resource img/p.png - -",
    "docs/d.md 0 Document docs/c.md - -",
    "docs/d.md 1 Unresolved docs/c.md 没有 0",
    "docs/d.md 2 Document docs/c.md - -",
];

// Extraction.

#[test]
fn links_are_in_the_order_of_the_source() {
    let source = "[^1] [![图](i.png)](outer.md) # 不是\n\n[^1]: 脚注[一](one.md)\n\n\
                  | 甲 |\n| --- |\n| [表](table.md) |\n\n## [标题](head.md)\n\n\
                  - [ ] [项](item.md)\n\n> [引](quote.md)\n\n<https://example.org>\n\n\
                  `[码](code.md)`\n";
    let texts = extract(&model(source)).unwrap();
    let targets: Vec<_> = texts
        .links
        .iter()
        .map(|link| link.raw_target.as_str())
        .collect();
    let expected = [
        "outer.md",
        "i.png",
        "one.md",
        "table.md",
        "head.md",
        "item.md",
        "quote.md",
        "https://example.org",
    ];
    assert_eq!(targets, expected);
    let starts: Vec<_> = texts
        .links
        .iter()
        .map(|link| link.source_span.start())
        .collect();
    assert!(starts.is_sorted());
    assert_eq!(texts.defects, [""; 0]);
}

/// F7.
#[test]
fn every_heading_has_its_own_anchor() {
    let source = "\u{feff}# 标题\r\n\r\n## 标题\r\n\r\n> ### *强调* 与 `码`\r\n\r\n标题\r\n---\r\n";
    let model = model(source);
    let texts = extract(&model).unwrap();
    let found: Vec<_> = texts
        .anchors
        .iter()
        .map(|found| (found.anchor.to_string(), found.line))
        .collect();
    let outline: Vec<_> = model
        .outline
        .iter()
        .map(|node| node.anchor.to_string())
        .collect();
    let names: Vec<_> = found.iter().map(|(name, _)| name.clone()).collect();
    assert_eq!(names, outline);
    assert_eq!(names.iter().collect::<BTreeSet<_>>().len(), 4);
    let lines: Vec<_> = found.iter().map(|(_, line)| *line).collect();
    assert_eq!(lines, [1, 3, 5, 7]);
    let graph = Graph::new();
    graph.build([("a.md", source)]);
    let sql = "SELECT anchor FROM anchors ORDER BY line";
    assert_eq!(graph.rows(sql), names);
}

/// The other part of S-20.
#[test]
fn a_link_with_a_defect_is_left_out() {
    let mut model = Arc::unwrap_or_clone(model("[a](a.md) [b](b.md)"));
    let outside = mdctrl_render::ByteSpan::new(900, 901).unwrap();
    model.links[0].target = outside;
    let texts = extract(&model).unwrap();
    assert_eq!(texts.links.len(), 1);
    assert_eq!(texts.links[0].raw_target, "b.md");
    assert_eq!(texts.defects.len(), 1);
}

// Resolution.

#[test]
fn documents_that_refer_to_each_other_are_resolved() {
    assert_eq!(Graph::linked().edges(), EDGES);
}

/// S-13.
#[test]
fn links_follow_the_documents_that_appear_and_disappear() {
    for (name, _) in LINKED {
        let mut graph = Graph::linked();
        let before = graph.contents();
        graph.apply(vec![(name, Change::Remove)], &[]);
        let expected: Vec<_> = EDGES
            .iter()
            .filter(|edge| !edge.starts_with(name))
            .map(|edge| {
                let mut parts: Vec<_> = edge.split(' ').collect();
                if parts[3] == name {
                    (parts[2], parts[4], parts[5]) = ("Unresolved", "-", "-");
                }
                parts.join(" ")
            })
            .collect();
        assert_eq!(graph.edges(), expected, "{name}");
        graph.apply(vec![(name, write(source_of(name)))], &[]);
        assert_eq!(graph.contents(), before, "{name}");
        // Nothing is left of a document that comes and goes.
        graph.apply(
            vec![(name, Change::Remove), ("other.md", Change::Remove)],
            &[],
        );
        assert_eq!(graph.edges(), expected, "{name}");
    }

    // A new name is a document that disappears and another one that appears.
    let mut graph = Graph::linked();
    let source = source_of("docs/c.md");
    let changes = vec![("docs/c.md", Change::Remove), ("docs/e.md", write(source))];
    graph.apply(changes, &[]);
    let edges = graph.edges();
    let before: Vec<_> = EDGES.iter().map(|edge| (*edge).to_owned()).collect();
    let expected = [
        "b.md 1 Unresolved docs/c.md - -",
        "docs/d.md 0 Unresolved docs/c.md - -",
        "docs/d.md 1 Unresolved docs/c.md - -",
        "docs/d.md 2 Unresolved docs/c.md - -",
        "docs/e.md 0 Document a.md - -",
        "docs/e.md 1 Document docs/d.md 丁 1",
        "docs/e.md 2 Resource img/p.png - -",
    ];
    assert_eq!(missing(&edges, &before), expected);
}

/// S-14.
#[test]
fn links_follow_the_titles_of_their_targets() {
    let mut graph = Graph::linked();
    let renamed = source_of("b.md").replace("第一节", "第二节");
    graph.apply(vec![("b.md", write(&renamed))], &[]);
    let before: Vec<_> = EDGES.iter().map(|edge| (*edge).to_owned()).collect();
    let changed = missing(&graph.edges(), &before);
    assert_eq!(changed, ["a.md 1 Unresolved b.md 第一节 0"]);
    let added = source_of("docs/c.md").to_owned() + "\n## 没有\n";
    graph.apply(
        vec![
            ("docs/c.md", write(&added)),
            ("b.md", write(source_of("b.md"))),
        ],
        &[],
    );
    let changed = missing(&graph.edges(), &before);
    assert_eq!(changed, ["docs/d.md 1 Document docs/c.md 没有 1"]);
    // The document contains the link and the anchor.
    let other = source_of("a.md").replace("# 甲", "# 别的");
    graph.apply(vec![("a.md", write(&other))], &[]);
    let changed = missing(&graph.edges(), &before);
    let expected = [
        "a.md 2 Unresolved a.md 甲 0",
        "b.md 0 Unresolved a.md 甲 0",
        "docs/d.md 1 Document docs/c.md 没有 1",
    ];
    assert_eq!(changed, expected);
}

/// I-21.
#[test]
fn new_documents_of_one_batch_can_refer_to_each_other() {
    let mut graph = Graph::new();
    let changes = vec![
        ("a.md", write("[b](b.md#乙) [坏](bad.md#任意)")),
        ("bad.md", Change::Keep(ReadFailed)),
        ("b.md", write("# 乙\n\n[a](a.md)")),
    ];
    graph.apply(changes, &[]);
    let with_gap = [
        "a.md 0 Document b.md 乙 1",
        // Nobody knows its anchors.
        "a.md 1 Document bad.md 任意 -",
        "b.md 0 Document a.md - -",
    ];
    assert_eq!(graph.edges(), with_gap);
    let sql = "SELECT path || '|' || title || headings || body || meta FROM fts
               WHERE path = 'bad.md'";
    assert_eq!(graph.rows(sql), ["bad.md|"]);
    assert_eq!(
        graph.rows("SELECT path FROM documents WHERE stale = 1 ORDER BY path"),
        ["bad.md"]
    );
    let numbers = "SELECT group_concat(doc_id || path) FROM documents";
    let before = graph.rows(numbers);

    graph.apply(vec![("bad.md", write("# 别的"))], &[]);
    let expected = ["a.md 1 Unresolved bad.md 任意 0"];
    let with_gap = with_gap.map(str::to_owned);
    assert_eq!(missing(&graph.edges(), &with_gap), expected);
    assert_eq!(graph.rows(numbers), before);
    let stale = "SELECT path FROM documents WHERE stale = 1 ORDER BY path";
    assert_eq!(graph.rows(stale), [""; 0]);

    // The old content stays with its links and anchors.
    let edges = graph.edges();
    graph.apply(
        vec![
            ("bad.md", Change::Keep(ReadFailed)),
            ("b.md", Change::Keep(ReadFailed)),
        ],
        &[],
    );
    assert_eq!(graph.edges(), edges);
    assert_eq!(graph.rows(stale), ["b.md", "bad.md"]);
    graph.apply(vec![("bad.md", Change::Remove)], &[]);
    let expected = ["a.md 1 Unresolved bad.md - -"];
    assert_eq!(missing(&graph.edges(), &with_gap), expected);
}

/// Other rules can lead to other anchors, so the old ones prove nothing until the document is read
/// again.
#[test]
fn anchors_of_other_rules_are_no_evidence() {
    let mut graph = Graph::linked();
    let sql = "UPDATE documents SET fingerprint = NULL, stale = 1 WHERE path = 'b.md'";
    graph.connection.execute(sql, []).unwrap();
    let text = "[1](b.md#第一节) [2](b.md#没有)";
    graph.apply(vec![("new.md", write(text))], &[]);
    let found = |graph: &Graph| {
        let edges = graph.edges().into_iter();
        let edges = edges.filter(|edge| edge.starts_with("new.md"));
        edges.collect::<Vec<_>>()
    };
    let expected = [
        "new.md 0 Document b.md 第一节 -",
        "new.md 1 Document b.md 没有 -",
    ];
    assert_eq!(found(&graph), expected);
    graph.apply(vec![("b.md", write(source_of("b.md")))], &[]);
    let expected = [
        "new.md 0 Document b.md 第一节 1",
        "new.md 1 Unresolved b.md 没有 0",
    ];
    assert_eq!(found(&graph), expected);
}

/// S-16.
#[test]
fn links_to_other_files_follow_the_hints() {
    let mut graph = Graph::linked();
    let image = graph.directory.path().join("img/p.png");
    std::fs::remove_file(&image).unwrap();
    // Without a hint nobody looks.
    graph.apply(vec![], &["img/other.png"]);
    assert_eq!(graph.edges(), EDGES);
    graph.apply(vec![], &["img/p.png"]);
    let expected = EDGES.map(|edge| edge.replace("Resource", "Unresolved"));
    assert_eq!(graph.edges(), expected);
    std::fs::write(&image, "p").unwrap();
    graph.apply(vec![], &["img/p.png"]);
    assert_eq!(graph.edges(), EDGES);
}

#[test]
fn each_file_is_looked_up_once_and_a_cancelled_resolution_fails() {
    let graph = Graph::linked();
    let count = Arc::new(AtomicUsize::new(0));
    let shared = Arc::clone(&count);
    let fs = HookedFs::shared(move |_, path| {
        if path.ends_with("p.png") {
            shared.fetch_add(1, Ordering::SeqCst);
        }
        Ok(())
    });
    let workspace = workspace_of(graph.directory.path(), fs);
    assert!(workspace.has_file(&path("img/p.png")));
    let once = count.swap(0, Ordering::SeqCst);
    let cancel = CancelToken::default();
    let halt = Halt::new(&cancel, None);
    let resolver = Resolver::new(&graph.connection, workspace, &halt);
    resolver.resolve_all().unwrap();
    assert_eq!(count.load(Ordering::SeqCst), once);
    assert_eq!(graph.edges(), EDGES);
    cancel.cancel();
    assert!(resolver.resolve_all().is_err());
}

/// The reference is a database that is built from the same files at once.
#[test]
fn random_changes_lead_to_the_same_result_as_a_new_index() {
    const NAMES: [&str; 6] = [
        "a.md",
        "b.md",
        "docs/a.md",
        "docs/c.md",
        "x.txt",
        "docs/x.txt",
    ];
    let mut random = Rng::default();
    let text = |random: &mut Rng| {
        let mut text = String::new();
        for _ in 0..random.below(3) {
            text += &format!("# {}\n\n", ["甲", "乙", "甲 乙"][random.below(3)]);
        }
        for _ in 0..random.below(7) {
            let up = ["", "", "../", "docs/", "./"][random.below(5)];
            let anchor = ["", "", "#甲", "#乙", "#甲-1", "#%ff", "#"][random.below(7)];
            let name = ["a.md", "b.md", "c.md", "x.txt", "", "https://x.org"][random.below(6)];
            text += &format!("字[文]({up}{name}{anchor})\n");
        }
        text
    };
    let (mut kinds, mut graph) = (BTreeSet::new(), Graph::new());
    let mut documents: BTreeMap<&str, Option<String>> = BTreeMap::new();
    for step in 0..150 {
        let (mut changes, mut files) = (Vec::new(), Vec::new());
        for name in NAMES {
            if random.below(3) > 0 {
                continue;
            }
            let file = graph.directory.path().join(name);
            if name.ends_with(".txt") {
                if !file.exists() {
                    graph.directory.write(name, "x");
                } else {
                    std::fs::remove_file(file).unwrap();
                }
                files.push(name);
                continue;
            }
            match random.below(6) {
                0 | 1 => {
                    documents.remove(name);
                    changes.push((name, Change::Remove));
                }
                // An old content that stays would make a difference.
                2 if documents.get(name).is_none_or(Option::is_none) => {
                    documents.insert(name, None);
                    changes.push((name, Change::Keep(ReadFailed)));
                }
                _ => {
                    let text = text(&mut random);
                    changes.push((name, write(&text)));
                    documents.insert(name, Some(text));
                }
            }
        }
        if random.below(2) == 0 {
            changes.reverse();
        }
        graph.apply(changes, &files);

        let mut fresh = Graph::new();
        std::mem::swap(&mut fresh.directory, &mut graph.directory);
        for (name, _) in documents.iter().filter(|(_, text)| text.is_none()) {
            rows::insert_document(&fresh.connection, &path(name), None, 1).unwrap();
        }
        let known = documents.iter();
        fresh.build(known.filter_map(|(name, text)| Some((*name, text.as_deref()?))));
        assert_eq!(graph.contents(), fresh.contents(), "step {step}");
        std::mem::swap(&mut fresh.directory, &mut graph.directory);
        let sql = "SELECT DISTINCT kind || coalesce(anchor_ok, '-') FROM links";
        kinds.extend(graph.rows(sql));
    }
    let expected = [
        "Document-",
        "Document1",
        "External-",
        "Resource-",
        "Unresolved-",
        "Unresolved0",
    ];
    assert_eq!(
        kinds.iter().collect::<Vec<_>>(),
        expected.iter().collect::<Vec<_>>()
    );
}

/// The anchor is taken out of the stored target again.
#[test]
fn stored_links_mean_the_same_as_those_of_the_model() {
    let source = "# 甲 b\n\n[1](a.md#甲-b) [2](a.md&#35;甲-b) [3](<a.md#甲-b> \"t\") [4](a.md#%E7%94%B2-b) \
                  [5](a.md%23甲-b) [6](a.md\\#甲-b) [7](#甲&#45;b) [8](a.md#) [9](a.md#甲-b#) [10]()";
    let graph = Graph::new();
    graph.build([("a.md", source)]);
    let found: Vec<_> = graph
        .edges()
        .iter()
        .map(|edge| edge.splitn(3, ' ').last().unwrap().to_owned())
        .collect();
    let (exact, plain) = ("Document a.md 甲-b 1", "Document a.md - -");
    let expected = [
        exact,
        exact,
        exact,
        exact,
        "Unresolved a.md#甲-b - -",
        exact,
        exact,
        plain,
        "Unresolved a.md 甲-b# 0",
        plain,
    ];
    assert_eq!(found, expected);
}

// Questions.

#[test]
fn outgoing_links_show_what_is_known_about_them() {
    let mut graph = Graph::linked();
    let snapshot = graph.snapshot();
    let reply = snapshot.links(&path("docs/d.md"), page(0, 10)).unwrap();
    assert_eq!((reply.page.total, reply.page.truncated), (Some(3), false));
    assert_eq!(reply.index_version, IndexVersion(1));
    let [first, broken, last] = &reply.links[..] else {
        panic!("{reply:?}");
    };
    assert_eq!(
        (first.target.as_str(), first.kind),
        ("c.md", LinkKind::Document)
    );
    assert_eq!(first.resolved_path, Some(path("docs/c.md")));
    assert_eq!(
        (last.target.as_str(), last.kind),
        ("./c.md", LinkKind::Document)
    );
    assert_eq!(
        (broken.target.as_str(), broken.kind),
        ("c.md#没有", LinkKind::Unresolved)
    );
    assert_eq!((&broken.resolved_path, &broken.anchor), (&None, &None));

    let links = snapshot.links(&path("a.md"), page(0, 10)).unwrap().links;
    let anchor = |index: usize| links[index].anchor.as_ref().map(ToString::to_string);
    assert_eq!(anchor(1).as_deref(), Some("第一节"));
    assert_eq!((links[3].kind, anchor(3)), (LinkKind::Resource, None));
    assert_eq!(links[3].resolved_path, Some(path("img/p.png")));

    let unknown = snapshot.links(&path("none.md"), page(0, 10)).unwrap();
    assert_eq!((unknown.links.len(), unknown.page.total), (0, Some(0)));
}

/// S-15 without the services.
#[test]
fn backlinks_are_ordered_by_their_sources() {
    let mut graph = Graph::linked();
    let snapshot = graph.snapshot();
    let found = |name: &str, page| {
        let reply = snapshot.backlinks(&path(name), page).unwrap();
        let shown = reply.backlinks.iter().map(|link| {
            let (start, end) = (link.source_span.start(), link.source_span.end());
            assert_eq!(start.line(), end.line());
            let line = source_of(link.source.as_str())
                .lines()
                .nth(start.line() as usize - 1);
            let count = (end.column() - start.column()) as usize;
            let text = line.unwrap().chars().skip(start.column() as usize - 1);
            let text: String = text.take(count).collect();
            let anchor = link.anchor.as_ref().map_or("-", AsRef::as_ref);
            format!("{} {text} {anchor}", link.source)
        });
        (
            shown.collect::<Vec<_>>(),
            reply.page.truncated,
            reply.page.total,
        )
    };
    let (links, _, total) = found("a.md", page(0, 10));
    let expected = [
        "a.md [自己](#甲) 甲",
        "b.md [甲](a.md#%E7%94%B2) 甲",
        "docs/c.md [甲](../a.md) -",
    ];
    assert_eq!(
        (links, total),
        (expected.map(str::to_owned).to_vec(), Some(3))
    );
    // The broken one is missing.
    let all = found("docs/c.md", page(0, 10)).0;
    let expected = [
        "b.md [丙](docs/c.md) -",
        "docs/d.md [[c.md]] -",
        "docs/d.md [丙](./c.md) -",
    ];
    assert_eq!(all, expected);
    for (offset, limit, count, truncated) in [
        (0, 2, 2, true),
        (1, 2, 2, false),
        (2, 5, 1, false),
        (3, 5, 0, false),
        (0, 0, 0, true),
        (u32::MAX, u32::MAX, 0, false),
    ] {
        let (links, is_truncated, total) = found("docs/c.md", page(offset, limit));
        let start = (offset as usize).min(all.len());
        assert_eq!(links, all[start..start + count]);
        assert_eq!(
            (is_truncated, total),
            (truncated, Some(3)),
            "{offset} {limit}"
        );
    }
    // An image is no document, so nothing leads to it.
    assert_eq!(found("img/p.png", page(0, 10)).2, Some(0));
}

#[test]
fn anchors_count_only_for_the_content_they_come_from() {
    let mut graph = Graph::linked();
    let fingerprint = content(source_of("b.md")).fingerprint;
    let other = content("其他").fingerprint;
    let snapshot = graph.snapshot();
    let ask = |name: &str, fingerprint, anchor: &str| {
        let anchor = AnchorId::new(anchor).unwrap();
        snapshot
            .has_anchor(&path(name), fingerprint, &anchor)
            .unwrap()
    };
    assert_eq!(ask("b.md", &fingerprint, "第一节"), Some(true));
    assert_eq!(ask("b.md", &fingerprint, "没有"), Some(false));
    assert_eq!(ask("b.md", &other, "第一节"), None);
    assert_eq!(ask("none.md", &fingerprint, "第一节"), None);
    assert!(snapshot.has_document(&path("b.md")).unwrap());
    assert!(!snapshot.has_document(&path("img/p.png")).unwrap());
}
