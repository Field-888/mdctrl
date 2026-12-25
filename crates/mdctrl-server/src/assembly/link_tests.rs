//! Links between documents as clients see them.

use std::collections::BTreeMap;
use std::time::Duration;

use mdctrl_protocol::domain::common::LinkKind;
use mdctrl_protocol::domain::document::{
    Backlink, DocumentBacklinks, DocumentBacklinksPrimitive, DocumentBacklinksRequest,
    DocumentLinks, DocumentLinksPrimitive, DocumentLinksRequest, DocumentViewPrimitive,
    DocumentViewRequest,
};
use mdctrl_protocol::domain::index::{IndexState, topics};
use mdctrl_protocol::domain::view::{Span, View, ViewLink};
use mdctrl_protocol::{
    AnchorId, DocumentPath, PageRequest, Primitive, SourceSpan, Value, Viewport,
};

use super::index_tests::{Fault, Pause, indexed, status, workspace};
use super::session_tests::export_corpus;
use super::workspace_tests::{Fixture, path, result, value};
use crate::dispatch::testing::wire_request;
use crate::index::IndexStep;
use crate::index::testing::LINKED;
use crate::util::testing::TempDir;
use crate::workspace::Host;

/// F3: every way in which a target can be broken, and some that are not.
const TARGETS: &str = "# 目标\n\n\
    [1](gone.md) [2](a.md#没有) [3](../x.md) [4](docs/) [5](docs) [6](javascript:x) \
    [7](%2e%2e/x.md) [8](docs\\c.md) [9](a.md#) [10](.mdctrl/meta.toml) [11](docs/%2e%2e/a.md) \
    [12](/a.md) [13](a.md#%ff) [14](%ff.md) [15](C:/x.md) [16](A.md) [17](a.md?x) [18](notes.txt) \
    [19](https://example.org/#x) <me@example.org> [20](#目标) [21](#没有) [22](b.md#第一节) \
    [23](a.md&#35;甲) [24]() [25](gone.png) [26](hidden.md) [[docs/c.md]] [27](b.md \"题\")\n";

fn linked() -> TempDir {
    let directory = workspace(&LINKED);
    directory.write("img/p.png", "p");
    directory.write("notes.txt", "n");
    directory.write("hidden.md", "");
    directory.write(".gitignore", ".mdctrl/\nhidden.md\n");
    directory.write("targets.md", TARGETS);
    directory
}

fn page(offset: u32, limit: u32) -> PageRequest {
    PageRequest { offset, limit }
}

fn try_links(
    fixture: &mut Fixture,
    name: &str,
    page: PageRequest,
) -> Result<DocumentLinks, String> {
    let request = DocumentLinksRequest {
        path: path(name),
        page,
    };
    result::<DocumentLinksPrimitive>(&fixture.ask::<DocumentLinksPrimitive>(request))
}

fn try_backlinks(
    fixture: &mut Fixture,
    name: &str,
    page: PageRequest,
) -> Result<DocumentBacklinks, String> {
    let request = DocumentBacklinksRequest {
        path: path(name),
        page,
    };
    result::<DocumentBacklinksPrimitive>(&fixture.ask::<DocumentBacklinksPrimitive>(request))
}

fn links(fixture: &mut Fixture, name: &str) -> DocumentLinks {
    try_links(fixture, name, page(0, 200)).unwrap()
}

fn backlinks(fixture: &mut Fixture, name: &str) -> DocumentBacklinks {
    try_backlinks(fixture, name, page(0, 200)).unwrap()
}

/// Code of the error, which is the same for both questions.
fn failure(fixture: &mut Fixture, name: &str, page: PageRequest) -> String {
    let code = try_links(fixture, name, page).unwrap_err();
    assert_eq!(try_backlinks(fixture, name, page).unwrap_err(), code);
    code
}

/// Sends a request whose path no client could make with the types of the protocol.
fn refusal<P: Primitive>(fixture: &mut Fixture, payload: P::Request, name: &str) -> String {
    let mut request = wire_request::<P>("r-1", payload);
    let Value::Object(fields) = &mut request.payload else {
        panic!("{request:?}");
    };
    fields.insert("path".to_owned(), Value::String(name.to_owned()));
    let replies = fixture.send_wire(request, Duration::from_secs(30));
    let reply = fixture.wait_for(&replies);
    reply.error().unwrap().code.to_string()
}

fn view(fixture: &mut Fixture, name: &str, start_line: u32, target: Option<SourceSpan>) -> View {
    let reply = fixture.ask::<DocumentViewPrimitive>(DocumentViewRequest {
        path: path(name),
        viewport: Viewport {
            start_line,
            height: 200,
            width: 80,
        },
        version: None,
        theme_mode: None,
        source_position: None,
        source_span: target,
    });
    value::<DocumentViewPrimitive>(&reply)
}

fn linked_spans(view: &View) -> impl Iterator<Item = (&Span, &ViewLink)> {
    let spans = view.lines.iter().flat_map(|line| &line.spans);
    spans.filter_map(|span| Some((span, span.link.as_ref()?)))
}

type Meaning = (LinkKind, Option<AnchorId>, Option<DocumentPath>);

/// Compares the links of the whole document while reading with the list. Returns their number.
fn compare(fixture: &mut Fixture, name: &str) -> usize {
    let mut listed: BTreeMap<String, Meaning> = BTreeMap::new();
    let mut offset = 0;
    loop {
        let reply = try_links(fixture, name, page(offset, 200)).unwrap();
        offset += u32::try_from(reply.links.len()).unwrap();
        for link in reply.links {
            let meaning = (link.kind, link.anchor, link.resolved_path);
            // The same target means the same everywhere in a document.
            let known = listed.entry(link.target).or_insert_with(|| meaning.clone());
            assert_eq!(*known, meaning, "{name}");
        }
        if !reply.page.truncated {
            break;
        }
    }
    let (mut start, mut count) = (0, 0);
    loop {
        let view = view(fixture, name, start, None);
        for (_, link) in linked_spans(&view) {
            let shown = (link.kind, link.anchor.clone(), link.resolved_path.clone());
            let expected = listed.get(&link.target);
            assert_eq!(Some(&shown), expected, "{name}: {}", link.target);
            count += 1;
        }
        start += 200;
        if start >= view.total_lines {
            return count;
        }
    }
}

/// S-12 and S-17 with F3.
#[test]
fn every_target_is_classified_as_expected() {
    let mut fixture = indexed(linked());
    let found: Vec<_> = links(&mut fixture, "targets.md")
        .links
        .into_iter()
        .map(|link| {
            let anchor = link
                .anchor
                .map_or(String::new(), |anchor| format!("#{anchor}"));
            let path = link
                .resolved_path
                .map_or(String::new(), |path| path.to_string());
            (link.target, link.kind, format!("{path}{anchor}"))
        })
        .collect();
    use LinkKind::{Document, External, Resource, Unresolved};
    let expected = [
        ("gone.md", Unresolved, ""),
        ("a.md#没有", Unresolved, ""),
        ("../x.md", Unresolved, ""),
        ("docs/", Unresolved, ""),
        ("docs", Unresolved, ""),
        ("javascript:x", Unresolved, ""),
        ("%2e%2e/x.md", Unresolved, ""),
        ("docs\\c.md", Unresolved, ""),
        ("a.md#", Document, "a.md"),
        (".mdctrl/meta.toml", Unresolved, ""),
        ("docs/%2e%2e/a.md", Document, "a.md"),
        ("/a.md", Unresolved, ""),
        ("a.md#%ff", Unresolved, ""),
        ("%ff.md", Unresolved, ""),
        ("C:/x.md", Unresolved, ""),
        ("A.md", Unresolved, ""),
        ("a.md?x", Unresolved, ""),
        ("notes.txt", Resource, "notes.txt"),
        ("https://example.org/#x", External, ""),
        ("me@example.org", External, ""),
        ("#目标", Document, "targets.md#目标"),
        ("#没有", Unresolved, ""),
        ("b.md#第一节", Document, "b.md#第一节"),
        ("a.md#甲", Document, "a.md#甲"),
        ("", Document, "targets.md"),
        ("gone.png", Unresolved, ""),
        ("hidden.md", Unresolved, ""),
        ("docs/c.md", Document, "docs/c.md"),
        ("b.md", Document, "b.md"),
    ]
    .map(|(target, kind, leads_to)| (target.to_owned(), kind, leads_to.to_owned()));
    assert_eq!(found, expected);
    fixture.stop();
}

/// S-17.
#[test]
fn a_link_has_the_same_kind_while_reading_and_in_the_list() {
    let mut fixture = indexed(linked());
    assert_eq!(status(&mut fixture).state, IndexState::Ready);
    let names = fixture.names();
    assert_eq!(names.len(), 5);
    for is_cached in [true, false] {
        let mut count = 0;
        for name in &names {
            if !is_cached {
                fixture.state.borrow().models().clear();
            }
            count += compare(&mut fixture, name);
        }
        // All but the image in `a.md`, whose text has no link.
        assert_eq!(count, 12 + 29);
    }
    fixture.stop();
}

/// S-15.
#[test]
fn backlinks_lead_to_the_places_that_refer_to_a_document() {
    let mut fixture = indexed(linked());
    let reply = backlinks(&mut fixture, "docs/c.md");
    let version = status(&mut fixture).index_version;
    assert_eq!((reply.index_version, reply.page.total), (version, Some(4)));
    let sources: Vec<_> = reply
        .backlinks
        .iter()
        .map(|link| link.source.as_str())
        .collect();
    // The one with a missing anchor is broken.
    assert_eq!(sources, ["b.md", "docs/d.md", "docs/d.md", "targets.md"]);
    for name in ["a.md", "b.md", "docs/c.md", "docs/d.md"] {
        let reply = backlinks(&mut fixture, name);
        assert!(!reply.backlinks.is_empty());
        for link in reply.backlinks {
            let view = view(
                &mut fixture,
                link.source.as_str(),
                0,
                Some(link.source_span),
            );
            assert!(leads_there(&view, link.source_span, name), "{link:?}");
        }
    }
    let own = backlinks(&mut fixture, "a.md").backlinks;
    assert!(own.iter().any(|link| link.source.as_str() == "a.md"));
    fixture.stop();
}

/// Whether a link to this document is shown at this place, as clients check it.
fn leads_there(view: &View, place: SourceSpan, name: &str) -> bool {
    let mut links = linked_spans(view).filter(|(span, _)| {
        let source = span.source_span;
        source.is_some_and(|span| span.start() < place.end() && place.start() < span.end())
    });
    links.any(|(_, link)| link.resolved_path.as_ref() == Some(&path(name)))
}

/// S-19 with backlinks.
#[test]
fn a_client_notices_that_a_backlink_is_out_of_date() {
    let source = "[乙](b.md) 甲\n\n[丙](c.md)\n";
    let files = [
        ("a.md", source),
        ("b.md", ""),
        ("c.md", ""),
        ("same.md", "[乙](b.md)"),
    ];
    let pause = Pause::default();
    let mut fixture = pause.indexed(workspace(&files));
    let old = backlinks(&mut fixture, "b.md").backlinks;
    assert_eq!(old.len(), 2);
    let changed = format!("两行之前没有的文字\n\n{source}");
    fixture.directory.write("a.md", &changed);
    fixture.reconcile();
    // The index has not noticed anything yet.
    assert_eq!(backlinks(&mut fixture, "b.md").backlinks, old);
    let verdicts = |fixture: &mut Fixture, links: &[Backlink]| {
        let check = |link: &Backlink| {
            let view = view(fixture, link.source.as_str(), 0, Some(link.source_span));
            leads_there(&view, link.source_span, "b.md")
        };
        links.iter().map(check).collect::<Vec<_>>()
    };
    assert_eq!(verdicts(&mut fixture, &old), [false, true]);
    pause.release();
    fixture.rest();
    let new = backlinks(&mut fixture, "b.md").backlinks;
    assert_eq!(new[0].source_span.start().line(), 3);
    assert_eq!(verdicts(&mut fixture, &new), [true, true]);
    fixture.stop();
}

/// S-16, without hints: every scan looks at the files again.
#[test]
fn links_to_images_follow_their_files() {
    let mut fixture = indexed(linked());
    let kinds = |fixture: &mut Fixture| {
        let links = links(fixture, "a.md").links.into_iter();
        let images = links.filter(|link| link.target == "img/p.png");
        images
            .map(|link| (link.kind, link.resolved_path))
            .collect::<Vec<_>>()
    };
    let resource = (LinkKind::Resource, Some(path("img/p.png")));
    assert_eq!(kinds(&mut fixture), [resource.clone(), resource.clone()]);
    std::fs::remove_file(fixture.path("img/p.png")).unwrap();
    let broken = (LinkKind::Unresolved, None);
    fixture.reconcile();
    fixture.update(None);
    assert_eq!(kinds(&mut fixture), [broken.clone(), broken]);
    fixture.directory.write("img/p.png", "p");
    fixture.reconcile();
    fixture.update(None);
    assert_eq!(kinds(&mut fixture), [resource.clone(), resource]);
    // Nothing is written as long as nothing changes.
    let version = status(&mut fixture).index_version;
    for _ in 0..3 {
        fixture.reconcile();
        fixture.update(None);
    }
    assert_eq!(status(&mut fixture).index_version, version);
    fixture.stop();
}

/// W-22 for the index: another name of an internal file is neither a document nor another file.
#[test]
fn files_with_several_names_are_not_indexed_as_targets() {
    let text = "[one](one.png) [alias](alias.png) [doc](alias.md)";
    let directory = workspace(&[("a.md", text), ("one.png", "1"), (".mdctrl/secret", "s")]);
    let secret = directory.path().join(".mdctrl/secret");
    for alias in ["alias.png", "alias.md"] {
        std::fs::hard_link(&secret, directory.path().join(alias)).unwrap();
    }
    let mut fixture = indexed(directory);
    let kinds: Vec<_> = links(&mut fixture, "a.md")
        .links
        .iter()
        .map(|link| link.kind)
        .collect();
    let expected = [
        LinkKind::Resource,
        LinkKind::Unresolved,
        LinkKind::Unresolved,
    ];
    assert_eq!(kinds, expected);
    assert_eq!(status(&mut fixture).documents, 1);
    assert_eq!(compare(&mut fixture, "a.md"), 3);
    fixture.stop();
}

/// Images inside of their targets can be larger than any reply.
#[test]
fn very_long_targets_are_cut_and_keep_their_meaning() {
    let image = format!("data:image/png;base64,{}", "A".repeat(3 << 20));
    let address = format!("https://example.org/{}", "a".repeat(5000));
    let long = format!("a.md#{}", "甲".repeat(1000));
    let text = format!(
        "# {}\n\n[1](b.md) [2]({image}) [3]({image}) [4]({address}) [5]({long})\n",
        "甲".repeat(1000)
    );
    let mut fixture = indexed(workspace(&[("a.md", &text), ("b.md", "")]));
    let found = links(&mut fixture, "a.md").links;
    let kinds: Vec<_> = found.iter().map(|link| link.kind).collect();
    use LinkKind::{Document, External, Unresolved};
    assert_eq!(
        kinds,
        [Document, Unresolved, Unresolved, External, Document]
    );
    assert_eq!(found[1].target, format!("{}…", &image[..1024]));
    assert_eq!(found[3].target, address);
    assert!(found[4].target.len() < long.len() && found[4].target.ends_with('…'));
    // What clients follow is complete.
    assert_eq!(found[4].resolved_path, Some(path("a.md")));
    let anchor = found[4].anchor.as_ref().unwrap();
    assert_eq!(anchor.to_string(), "甲".repeat(1000));
    assert_eq!(backlinks(&mut fixture, "a.md").page.total, Some(1));
    assert!(compare(&mut fixture, "a.md") >= 4);
    fixture.stop();
}

#[test]
fn questions_about_links_have_the_documented_errors() {
    let pause = Pause::default();
    let mut fixture = pause.indexed(linked());
    let limit = super::start::LIMITS.max_results;
    assert_eq!(
        failure(&mut fixture, "a.md", page(0, limit + 1)),
        "protocol.limit_exceeded"
    );
    assert_eq!(links(&mut fixture, "a.md").page.total, Some(5));
    let reply = try_links(&mut fixture, "a.md", page(1, 2)).unwrap();
    assert_eq!((reply.links.len(), reply.page.truncated), (2, true));
    for name in ["gone.md", "hidden.md", "img/p.png"] {
        assert_eq!(
            failure(&mut fixture, name, page(0, 10)),
            "document.not_found"
        );
    }
    for name in [".mdctrl/meta.toml", "../a.md"] {
        let code = refusal::<DocumentLinksPrimitive>(
            &mut fixture,
            DocumentLinksRequest {
                path: path("a.md"),
                page: page(0, 10),
            },
            name,
        );
        assert_eq!(code, "protocol.invalid_message", "{name}");
        let code = refusal::<DocumentBacklinksPrimitive>(
            &mut fixture,
            DocumentBacklinksRequest {
                path: path("a.md"),
                page: page(0, 10),
            },
            name,
        );
        assert_eq!(code, "protocol.invalid_message", "{name}");
    }

    // A document that is not indexed yet has no links, and one that is gone has no answer.
    fixture.directory.write("new.md", "[a](a.md)");
    std::fs::remove_file(fixture.path("b.md")).unwrap();
    fixture.reconcile();
    let reply = links(&mut fixture, "new.md");
    assert_eq!((reply.links.len(), reply.page.total), (0, Some(0)));
    assert_eq!(backlinks(&mut fixture, "new.md").backlinks, []);
    assert_eq!(
        failure(&mut fixture, "b.md", page(0, 10)),
        "document.not_found"
    );
    pause.release();
    fixture.rest();
    assert_eq!(links(&mut fixture, "new.md").links.len(), 1);
    fixture.stop();
}

/// The index is there before the first scan has met any document.
#[test]
fn a_document_that_the_scan_has_not_met_is_answered_from_the_index() {
    let directory = indexed(linked()).stop();
    let mut fixture = Fixture::start_indexed(directory, Host::default());
    // Handles no result of the scan.
    let reply = links(&mut fixture, "a.md");
    assert_eq!(reply.links.len(), 5);
    assert_eq!(backlinks(&mut fixture, "a.md").backlinks.len(), 6);
    assert_eq!(
        failure(&mut fixture, "gone.md", page(0, 10)),
        "document.not_found"
    );
    fixture.settle();
    assert_eq!(links(&mut fixture, "a.md"), reply);
    fixture.stop();
}

#[test]
fn without_an_index_there_is_no_answer_about_links() {
    let fault = Fault::at(IndexStep::Create);
    let mut fixture = Fixture::start_indexed(linked(), fault.host());
    assert_eq!(fixture.finish_index().topic, topics::FAILED);
    assert_eq!(
        failure(&mut fixture, "a.md", page(0, 10)),
        "index.unavailable"
    );
    assert_eq!(
        failure(&mut fixture, "gone.md", page(0, 10)),
        "document.not_found"
    );
    // Reading goes on, and nothing proves that an anchor is missing.
    fixture.state.borrow().models().clear();
    let view = view(&mut fixture, "targets.md", 0, None);
    let (_, link) = linked_spans(&view)
        .find(|(_, link)| link.target == "a.md#没有")
        .unwrap();
    assert_eq!(link.kind, LinkKind::Document);
    fixture.stop();
}

/// S-17 and the backlink that the acceptance test follows.
#[test]
#[ignore = "needs a clone that has the commit ef59ab8"]
fn the_links_of_the_fixed_corpus_are_the_same_while_reading() {
    let directory = workspace(&[("a.md", ""), ("b.md", "")]);
    export_corpus(directory.path());
    let mut fixture = indexed(directory);
    let names = fixture.names();
    assert_eq!(names.len(), 69);
    let mut count = 0;
    for name in &names {
        fixture.state.borrow().models().clear();
        count += compare(&mut fixture, name);
    }
    println!("{count} parts of links");
    assert!(count > 500, "{count}");
    let found = backlinks(&mut fixture, "docs/devMode.md").backlinks;
    let plan = found.iter().find(|link| {
        let start = link.source_span.start();
        link.source.as_str() == "docs/devPlan.md" && start.line() == 7
    });
    let place = plan.unwrap().source_span;
    assert_eq!((place.start().column(), place.end().column()), (77, 95));
    let view = view(&mut fixture, "docs/devPlan.md", 0, Some(place));
    assert!(leads_there(&view, place, "docs/devMode.md"));
    fixture.stop();
}
