//! Resolution, extraction and classification of links without files.

use std::collections::{BTreeMap, BTreeSet};

use mdctrl_core::{LinkKind, ResolvedTarget};
use mdctrl_protocol::{AnchorId, DocumentPath, SourcePosition, SourceSpan};
use mdctrl_render::{ByteSpan, DocModel, LinkSyntax};

use super::{
    LinkSource, TargetEvidence, TargetPath, classify_link, materialize_link, resolve_target,
    shown_target,
};
use crate::model::parse_document;
use crate::util::Positions;

fn path(text: &str) -> DocumentPath {
    DocumentPath::new(text).unwrap()
}

fn link_of(target: &str, syntax: LinkSyntax) -> LinkSource {
    let start = SourcePosition::new(1, 1).unwrap();
    let anchor = target.split_once('#').map(|(_, anchor)| anchor.to_owned());
    LinkSource {
        raw_target: target.to_owned(),
        anchor: anchor.filter(|anchor| !anchor.is_empty()),
        syntax,
        source_span: SourceSpan::new(start, start).unwrap(),
    }
}

fn link(target: &str) -> LinkSource {
    link_of(target, LinkSyntax::Inline)
}

fn model(text: &str) -> DocModel {
    parse_document(text.into()).unwrap()
}

/// Documents with their anchors, and other files.
#[derive(Default)]
struct Known {
    documents: BTreeMap<&'static str, Option<BTreeSet<&'static str>>>,
    resources: BTreeSet<&'static str>,
}

impl TargetEvidence for Known {
    fn has_document(&self, path: &DocumentPath) -> bool {
        self.documents.contains_key(path.as_str())
    }
    fn has_resource(&self, path: &DocumentPath) -> bool {
        self.resources.contains(path.as_str())
    }
    fn has_anchor(&self, path: &DocumentPath, anchor: &AnchorId) -> Option<bool> {
        let anchors = self.documents[path.as_str()].as_ref()?;
        Some(anchors.contains(anchor.as_ref() as &str))
    }
}

/// S-12.
#[test]
fn targets_are_resolved_by_their_text_alone() {
    use ResolvedTarget::{Directory, Internal, Invalid, OutsideWorkspace};
    let source = path("docs/guide/a.md");
    let expected = [
        ("https://example.org/a.md", TargetPath::External),
        ("HTTP://example.org", TargetPath::External),
        ("mailto:me@example.org", TargetPath::External),
        ("//example.org/a", TargetPath::External),
        ("javascript:alert(1)", TargetPath::Rejected(Invalid)),
        ("JavaScript:alert(1)", TargetPath::Rejected(Invalid)),
        ("file:///etc/passwd", TargetPath::Rejected(Invalid)),
        ("data:text/html,x", TargetPath::Rejected(Invalid)),
        ("C:/a.md", TargetPath::Rejected(Invalid)),
        ("%43%3A/a.md", TargetPath::Rejected(Invalid)),
        ("/a.md", TargetPath::Rejected(Invalid)),
        ("%2Fa.md", TargetPath::Rejected(Invalid)),
        ("..\\a.md", TargetPath::Rejected(Invalid)),
        ("..%5Ca.md", TargetPath::Rejected(Invalid)),
        ("a%00.md", TargetPath::Rejected(Invalid)),
        ("a%FF.md", TargetPath::Rejected(Invalid)),
        ("#part", TargetPath::SameDocument),
        ("#", TargetPath::SameDocument),
        ("b.md", TargetPath::Workspace(path("docs/guide/b.md"))),
        ("b.md#part", TargetPath::Workspace(path("docs/guide/b.md"))),
        ("./b.md", TargetPath::Workspace(path("docs/guide/b.md"))),
        ("../b.md", TargetPath::Workspace(path("docs/b.md"))),
        ("../../b.md", TargetPath::Workspace(path("b.md"))),
        ("%2e%2e/b.md", TargetPath::Workspace(path("docs/b.md"))),
        ("../../../b.md", TargetPath::Rejected(OutsideWorkspace)),
        (
            "%2e%2e/%2e%2e%2f%2e%2e/b.md",
            TargetPath::Rejected(OutsideWorkspace),
        ),
        // Leaving and entering again needs the name of the root, which no link may depend on.
        ("../../../root/b.md", TargetPath::Rejected(OutsideWorkspace)),
        ("../../.git/x.md", TargetPath::Rejected(Internal)),
        ("../../.mdctrl/x.md", TargetPath::Rejected(Internal)),
        ("../../%2Emdctrl/x.md", TargetPath::Rejected(Internal)),
        ("../../.mdctrl/../b.md", TargetPath::Workspace(path("b.md"))),
        ("sub/", TargetPath::Rejected(Directory)),
        ("..", TargetPath::Rejected(Directory)),
        (".", TargetPath::Rejected(Directory)),
        // Decoded once, and only where two digits follow.
        (
            "a%2520b.md",
            TargetPath::Workspace(path("docs/guide/a%20b.md")),
        ),
        ("100%.md", TargetPath::Workspace(path("docs/guide/100%.md"))),
        ("a%+1.md", TargetPath::Workspace(path("docs/guide/a%+1.md"))),
        ("a%20b.md", TargetPath::Workspace(path("docs/guide/a b.md"))),
        ("a%23b.md", TargetPath::Workspace(path("docs/guide/a#b.md"))),
        (
            "b.md?x=1",
            TargetPath::Workspace(path("docs/guide/b.md?x=1")),
        ),
        (
            "%E8%AF%B4%E6%98%8E.md",
            TargetPath::Workspace(path("docs/guide/说明.md")),
        ),
        ("说明.md", TargetPath::Workspace(path("docs/guide/说明.md"))),
        // Not a scheme, because it does not start with a letter.
        ("1:2.md", TargetPath::Workspace(path("docs/guide/1:2.md"))),
    ];
    for (target, expected) in expected {
        assert_eq!(resolve_target(&source, &link(target)), expected, "{target}");
    }
    let wiki = resolve_target(&source, &link_of("b", LinkSyntax::Wiki));
    assert_eq!(wiki, TargetPath::Workspace(path("docs/guide/b")));
    for address in [
        "www.example.org",
        "www.example.org:8080/x",
        "me@example.org",
    ] {
        let found = resolve_target(&source, &link_of(address, LinkSyntax::Autolink));
        assert_eq!(found, TargetPath::External, "{address}");
    }
    let script = resolve_target(&source, &link_of("javascript:x", LinkSyntax::Autolink));
    assert_eq!(script, TargetPath::Rejected(Invalid));
}

#[test]
fn links_are_classified_by_what_exists() {
    let evidence = Known {
        documents: BTreeMap::from([
            ("a.md", Some(BTreeSet::from(["部分", "a%b"]))),
            ("b.md", Some(BTreeSet::from(["part"]))),
            ("unknown.md", None),
        ]),
        resources: BTreeSet::from(["image.png"]),
    };
    let classify = |target: &str| {
        let found = classify_link(&path("a.md"), &link(target), &evidence);
        assert_eq!(found.target, target);
        let resolved = found.resolved_path.map(|path| path.to_string());
        let anchor = found.anchor.map(|anchor| anchor.to_string());
        (found.kind, resolved, anchor)
    };
    let document = |path: &str, anchor: Option<&str>| {
        let anchor = anchor.map(str::to_owned);
        (LinkKind::Document, Some(path.to_owned()), anchor)
    };
    let unresolved = (LinkKind::Unresolved, None, None);
    assert_eq!(classify("b.md"), document("b.md", None));
    assert_eq!(classify("b.md#part"), document("b.md", Some("part")));
    assert_eq!(classify("b.md#"), document("b.md", None));
    assert_eq!(classify("b.md#Part"), unresolved);
    assert_eq!(classify("#部分"), document("a.md", Some("部分")));
    assert_eq!(
        classify("#%E9%83%A8%E5%88%86"),
        document("a.md", Some("部分"))
    );
    assert_eq!(classify("#a%25b"), document("a.md", Some("a%b")));
    assert_eq!(classify("#none"), unresolved);
    assert_eq!(classify("#%FF"), unresolved);
    assert_eq!(classify("#a%1Bb"), unresolved);
    assert_eq!(classify("#"), document("a.md", None));
    assert_eq!(
        classify("unknown.md#any"),
        document("unknown.md", Some("any"))
    );
    let resource = (LinkKind::Resource, Some("image.png".to_owned()), None);
    assert_eq!(classify("image.png"), resource);
    assert_eq!(classify("image.png#x"), resource);
    assert_eq!(classify("missing.md"), unresolved);
    assert_eq!(classify("../b.md"), unresolved);
    assert_eq!(classify("javascript:x"), unresolved);
    let external = (LinkKind::External, None, None);
    assert_eq!(classify("https://example.org/#x"), external);
}

/// S-20.
#[test]
fn the_texts_of_a_link_do_not_need_the_model() {
    let text = "[a](b\\_c.md#x&amp;y) [b](<d e.md>) [c][ref] [[wiki.md#节|Wiki]] ![d](p.png)\n\n\
                第二 <https://example.org/>\n\n[ref]: other.md#z 'Title'\n";
    let sources: Vec<_> = {
        let model = model(text);
        let links = model.links.iter();
        links
            .map(|link| materialize_link(&mut Positions::new(&model.source_map), link).unwrap())
            .collect()
    };
    let lines: Vec<_> = text.lines().collect();
    let found: Vec<_> = sources
        .iter()
        .map(|link| {
            let (start, end) = (link.source_span.start(), link.source_span.end());
            assert_eq!(start.line(), end.line());
            let line = lines[start.line() as usize - 1].chars();
            let count = (end.column() - start.column()) as usize;
            let shown: String = line.skip(start.column() as usize - 1).take(count).collect();
            (
                link.syntax,
                link.raw_target.as_str(),
                link.anchor.as_deref(),
                shown,
            )
        })
        .collect();
    let expected = [
        (
            LinkSyntax::Inline,
            "b_c.md#x&y",
            Some("x&y"),
            "[a](b\\_c.md#x&amp;y)",
        ),
        (LinkSyntax::Inline, "d e.md", None, "[b](<d e.md>)"),
        (LinkSyntax::Reference, "other.md#z", Some("z"), "[c][ref]"),
        (
            LinkSyntax::Wiki,
            "wiki.md#节",
            Some("节"),
            "[[wiki.md#节|Wiki]]",
        ),
        (LinkSyntax::Image, "p.png", None, "![d](p.png)"),
        (
            LinkSyntax::Autolink,
            "https://example.org/",
            None,
            "<https://example.org/>",
        ),
    ];
    let expected =
        expected.map(|(syntax, target, anchor, shown)| (syntax, target, anchor, shown.to_owned()));
    assert_eq!(found, expected);
    let evidence = Known {
        resources: BTreeSet::from(["p.png"]),
        ..Known::default()
    };
    let kinds = sources
        .iter()
        .map(|link| classify_link(&path("a.md"), link, &evidence).kind);
    use LinkKind::{External, Resource, Unresolved};
    let expected = [Unresolved; 4].into_iter().chain([Resource, External]);
    assert!(kinds.eq(expected));
}

/// S-20. A backslash belongs to the address there, unlike in other links.
#[test]
fn addresses_keep_their_backslashes() {
    let text = "<https://example.org/a\\_b?x&amp;y\\> https://example.org/c\\_d [e](f\\_g.md)\n";
    let model = model(text);
    let targets = model.links.iter().map(|link| {
        let link = materialize_link(&mut Positions::new(&model.source_map), link).unwrap();
        link.raw_target
    });
    let expected = [
        "https://example.org/a\\_b?x&y\\",
        "https://example.org/c\\_d",
        "f_g.md",
    ];
    assert_eq!(targets.collect::<Vec<_>>(), expected);
}

/// S-20, a link of a defective model.
#[test]
fn a_link_outside_of_its_source_is_an_error() {
    let mut model = model("[a](b.md)");
    model.links[0].target = ByteSpan::new(4, 400).unwrap();
    assert!(materialize_link(&mut Positions::new(&model.source_map), &model.links[0]).is_err());
}

#[test]
fn only_very_long_targets_are_cut() {
    for (is_external, limit) in [(false, 1024), (true, 8 * 1024)] {
        let exact = "a".repeat(limit);
        assert_eq!(shown_target(exact.clone(), is_external), exact);
        let longer = shown_target(format!("{exact}b"), is_external);
        assert_eq!(longer, format!("{exact}…"));
        // Never inside of a character.
        let wide = shown_target("文".repeat(limit), is_external);
        assert_eq!(wide, format!("{}…", "文".repeat(limit / 3)));
    }
}
