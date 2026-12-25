//! Failures of the history as readers and the index meet them, alone and with other failures.

use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use mdctrl_protocol::domain::common::{HistoryState, LinkKind};
use mdctrl_protocol::domain::document::{
    self as document_domain, DocumentChangedEvent, DocumentChangedReason, DocumentLinksPrimitive,
    DocumentLinksRequest, DocumentListPrimitive, DocumentListRequest, DocumentMetadataPrimitive,
    DocumentMetadataRequest, DocumentViewPrimitive,
};
use mdctrl_protocol::domain::history as history_domain;
use mdctrl_protocol::domain::index::{IndexState, IndexTaskKind};
use mdctrl_protocol::domain::view::View;
use mdctrl_protocol::domain::workspace::{WorkspaceStatusPrimitive, WorkspaceStatusRequest};
use mdctrl_protocol::{EventScope, PageRequest, Timestamp, WireEvent, codec};
use rusqlite::{Connection, ffi};

use super::history_tests::{DATABASE, Faults, changes, rows, wait_and_settle};
use super::index_tests::{Fault, Pause, indexed, shown, status, workspace};
use super::search_tests::{Verdict, compare};
use super::session_tests::{ask, index_status, search as query, start_indexed, wait_for_index};
use super::update_tests::{contents, contents_of_new, failure, search, version};
use super::view_tests::{request, viewport};
use super::workspace_tests::{Fixture, Prepared, TestJob, path, value, wait_until};
use crate::history::Step;
use crate::index::IndexStep;
use crate::transport::{EmbeddedClient, ServerMessage};
use crate::util::testing::TempDir;
use crate::workspace::Host;
use crate::workspace::testing::RealFs;

/// Host whose history and index fail as these say.
fn failing(history: &Faults, index: &Host) -> Host {
    Host {
        index_hook: Arc::clone(&index.index_hook),
        ..history.host()
    }
}

/// Text of a view, line by line.
fn text(view: &View) -> String {
    let lines = view.lines.iter().map(|line| {
        let spans = line.spans.iter().map(|span| span.text.as_str());
        spans.collect::<String>()
    });
    lines.collect::<Vec<_>>().join("\n")
}

fn read(fixture: &mut Fixture, name: &str) -> String {
    let request = request(name, viewport(0, 50, 80));
    let reply = fixture.ask::<DocumentViewPrimitive>(request);
    text(&value::<DocumentViewPrimitive>(&reply))
}

/// Recorded changes of one document.
fn changes_of(directory: &TempDir, name: &str) -> Vec<String> {
    let mut found = changes(directory);
    let start = format!("{name} ");
    found.retain(|change| change.starts_with(&start));
    found
}

// A complete server in which nothing is replaced.

/// Codes of the warnings about the workspace.
fn warnings(client: &mut EmbeddedClient) -> Vec<String> {
    let reply = ask::<WorkspaceStatusPrimitive>(client, WorkspaceStatusRequest {});
    let warnings = reply.warnings().iter();
    warnings.map(|found| found.code.to_string()).collect()
}

/// Replaces a file at once, so that nobody ever reads a part of it.
fn save(root: &Path, name: &str, text: &str) {
    let unfinished = root.join("unfinished.tmp");
    std::fs::write(&unfinished, text).unwrap();
    std::fs::rename(unfinished, root.join(name)).unwrap();
}

/// Events that have arrived.
fn arrived(client: &mut EmbeddedClient) -> Vec<WireEvent> {
    let mut events = Vec::new();
    while let Some(message) = client.poll(Duration::ZERO).unwrap() {
        match message {
            ServerMessage::Event(event) => events.push(event),
            other => panic!("expected an event, got {other:?}"),
        }
    }
    events
}

/// Adds the events that arrive until a document has changed, and returns this change.
fn next_change(client: &mut EmbeddedClient, events: &mut Vec<WireEvent>) -> DocumentChangedEvent {
    let limit = Instant::now() + Duration::from_secs(20);
    loop {
        assert!(Instant::now() < limit, "no change: {events:?}");
        let message = client.poll(Duration::from_secs(1)).unwrap();
        let Some(ServerMessage::Event(event)) = message else {
            assert!(message.is_none(), "{message:?}");
            continue;
        };
        events.push(event.clone());
        if event.topic == document_domain::topics::CHANGED {
            return codec::decode_value(&event.payload).unwrap();
        }
    }
}

fn count(events: &[WireEvent], topic: &str) -> usize {
    let events = events.iter();
    events.filter(|event| event.topic.as_ref() == topic).count()
}

/// H-06, H-07 and I-05. Another program holds the database, so SQLite itself refuses to write.
#[test]
fn a_locked_history_disturbs_no_client() {
    let prepared = Prepared::new(Arc::new(RealFs));
    let root = prepared.directory.path().to_path_buf();
    let (handle, mut client, _) = start_indexed(&prepared);
    wait_for_index(&mut client);
    wait_until(|| warnings(&mut client).is_empty());
    let scopes = vec![EventScope::Workspace, EventScope::Document(path("a.md"))];
    client.subscribe(scopes, None).unwrap();
    let locker = Connection::open(root.join(DATABASE)).unwrap();
    locker.execute_batch("BEGIN IMMEDIATE").unwrap();

    let mut events = Vec::new();
    let mut times: Vec<Timestamp> = Vec::new();
    let mut previous = None;
    for title in ["第一版", "第二版", "第三版"] {
        let words = format!("{title}的正文");
        let source = format!("# {title}\n\n这里是{words}，见 [乙](b.md)。\n");
        save(&root, "a.md", &source);
        let change = next_change(&mut client, &mut events);
        assert_eq!(change.reason, DocumentChangedReason::Modified);
        assert_eq!(change.history_state, HistoryState::Lagged);
        times.push(change.changed_at);
        assert_eq!(warnings(&mut client), ["history.lagged"]);

        let metadata = DocumentMetadataRequest { path: path("a.md") };
        let metadata = ask::<DocumentMetadataPrimitive>(&mut client, metadata);
        let summary = metadata.into_data().unwrap().summary;
        assert_eq!(summary.title.as_deref(), Some(title));
        assert_eq!(summary.version, change.version);
        // The list follows a moment later.
        let first = PageRequest {
            offset: 0,
            limit: 10,
        };
        wait_until(|| {
            let list = DocumentListRequest {
                prefix: None,
                page: first,
            };
            let list = ask::<DocumentListPrimitive>(&mut client, list);
            list.into_data().unwrap().documents[0] == summary
        });

        // The hit leads to the same words in the document.
        wait_until(|| query(&mut client, &words).hits.len() == 1);
        let status = wait_for_index(&mut client);
        assert!(status.coverage.complete && status.last_error.is_none());
        let found = query(&mut client, &words);
        assert_eq!(found.index_version, status.index_version);
        let snippet = &found.hits[0].snippet;
        for width in [120, 40] {
            let mut target = request("a.md", viewport(0, 10, width));
            target.version.clone_from(&change.version);
            target.source_span = Some(snippet.highlights[0]);
            let view = ask::<DocumentViewPrimitive>(&mut client, target);
            let view = view.into_data().unwrap();
            assert_eq!(compare(&view, snippet), Verdict::Match, "{title} {width}");
        }
        if let Some(previous) = previous.replace(words) {
            assert!(query(&mut client, &previous).hits.is_empty());
        }
        let links = DocumentLinksRequest {
            path: path("a.md"),
            page: first,
        };
        let links = ask::<DocumentLinksPrimitive>(&mut client, links);
        let links = links.into_data().unwrap().links;
        assert_eq!((links.len(), links[0].kind), (1, LinkKind::Document));
    }
    let before = index_status(&mut client);
    events.extend(arrived(&mut client));
    assert_eq!(count(&events, "document.changed"), 3);
    assert_eq!(count(&events, "history.changed"), 0);

    // The next attempt can be up to 30 s away.
    locker.execute_batch("ROLLBACK").unwrap();
    let limit = Instant::now() + Duration::from_secs(60);
    while !warnings(&mut client).is_empty() {
        assert!(Instant::now() < limit, "the history stays behind");
        std::thread::sleep(Duration::from_millis(20));
    }
    let events = arrived(&mut client);
    assert_eq!(count(&events, "document.changed"), 0);
    assert_eq!(count(&events, "history.changed"), 3);
    assert_eq!(index_status(&mut client), before);
    client.close().unwrap();
    handle.shutdown().unwrap();

    let recorded = || {
        let sql = "SELECT kind, observed_at FROM changes WHERE path = 'a.md' ORDER BY seq";
        rows(&prepared.directory, sql).split_off(1)
    };
    let expected: Vec<_> = times
        .iter()
        .map(|at| format!("Modified {}", at.unix_millis().unwrap()))
        .collect();
    assert_eq!(recorded(), expected);

    // Nothing is left for the next run.
    let (handle, mut client, _) = start_indexed(&prepared);
    let after = wait_for_index(&mut client);
    assert_eq!(after.index_version, before.index_version);
    assert!(warnings(&mut client).is_empty());
    client.close().unwrap();
    handle.shutdown().unwrap();
    assert_eq!(recorded(), expected);
}

// Together with other failures.

/// Neither of them waits for the other one, whichever comes back first.
#[test]
fn history_and_index_recover_on_their_own() {
    for is_history_first in [true, false] {
        let directory = workspace(&[("a.md", "# 从前"), ("b.md", "[文](a.md)")]);
        let directory = indexed(directory).stop();
        let (history, index) = (Faults::default(), Fault::default());
        let mut fixture = Fixture::start_indexed(directory, failing(&history, &index.host()));
        fixture.rest();
        fixture.events.take();
        history.set(Step::Begin, ffi::SQLITE_IOERR);
        index.set(IndexStep::Commit, ffi::SQLITE_FULL);
        fixture.directory.write("a.md", "# 现在");
        fixture.reconcile();
        failure(&mut fixture);
        assert!(fixture.is_history_behind());
        assert_eq!(status(&mut fixture).state, IndexState::Stale);
        assert_eq!(read(&mut fixture, "a.md"), "现在");
        assert_eq!(read(&mut fixture, "b.md"), "文");
        assert_eq!(fixture.find("a.md").title.as_deref(), Some("现在"));
        // The last index still answers.
        assert_eq!(search(&mut fixture, "从前"), ["a.md"]);
        assert_eq!(version(&fixture), 1);

        if is_history_first {
            history.repair();
            wait_and_settle(&mut fixture);
            assert!(!fixture.is_history_behind());
            assert_eq!(search(&mut fixture, "从前"), ["a.md"]);
            index.repair();
            fixture.clock.advance(Duration::from_secs(30));
            fixture.advance();
            fixture.rest();
        } else {
            index.repair();
            fixture.clock.advance(Duration::from_secs(30));
            fixture.advance();
            fixture.rest();
            assert!(fixture.is_history_behind());
            assert_eq!(search(&mut fixture, "现在"), ["a.md"]);
            history.repair();
            wait_and_settle(&mut fixture);
            assert!(!fixture.is_history_behind());
        }
        assert_eq!(status(&mut fixture).last_error, None);
        assert_eq!(version(&fixture), 2);
        assert_eq!(contents(&fixture), contents_of_new(&fixture));
        assert_eq!(
            changes_of(&fixture.directory, "a.md"),
            ["a.md Created", "a.md Modified"]
        );
        fixture.stop();
    }
}

/// Without a history nobody can say that a document was deleted between two runs. The index knows
/// it too, and must not go on finding it.
#[test]
fn the_index_forgets_a_document_whose_deletion_is_not_recorded_yet() {
    let directory = workspace(&[("a.md", "检索 [丙](c.md)"), ("c.md", "检索")]);
    let directory = indexed(directory).stop();
    std::fs::remove_file(directory.path().join("c.md")).unwrap();
    let faults = Faults::new(Step::Open, ffi::SQLITE_CANTOPEN);
    let mut fixture = Fixture::start_indexed(directory, faults.host());
    fixture.rest();
    assert!(fixture.is_history_behind());
    assert_eq!(search(&mut fixture, "检索"), ["a.md"]);
    assert_eq!(contents(&fixture), contents_of_new(&fixture));
    assert_eq!(fixture.changes(), [""; 0]);
    let before = version(&fixture);

    faults.repair();
    wait_and_settle(&mut fixture);
    assert!(!fixture.is_history_behind());
    assert_eq!(fixture.changes(), ["c.md Deleted"]);
    assert_eq!(
        changes_of(&fixture.directory, "c.md"),
        ["c.md Created", "c.md Deleted"]
    );
    fixture.rest();
    assert_eq!(search(&mut fixture, "检索"), ["a.md"]);
    assert_eq!(version(&fixture), before);
    fixture.stop();
}

/// A damaged history is replaced and compared with every document while the index is built again.
#[test]
fn a_history_is_replaced_during_a_rebuild() {
    let directory = indexed(workspace(&[
        ("a.md", "# 甲\n\n[乙](b.md)"),
        ("b.md", "# 乙"),
        ("c.md", "# 丙"),
    ]))
    .stop();
    let (faults, pause) = (Faults::default(), Pause::default());
    let host = failing(&faults, &pause.host());
    pause.release();
    let mut fixture = Fixture::start_indexed(directory, host);
    fixture.rest();
    let before = version(&fixture);
    pause.hold();
    let job = fixture.begin_rebuild();
    pause.wait(&mut fixture);

    faults.set(Step::Committed, ffi::SQLITE_CORRUPT);
    fixture.directory.write("a.md", "# 丁\n\n[乙](b.md)");
    std::fs::remove_file(fixture.path("c.md")).unwrap();
    fixture.reconcile();
    assert!(fixture.is_history_behind());
    faults.repair();
    wait_and_settle(&mut fixture);
    assert!(!fixture.is_history_behind());
    let task = shown(&fixture).task.unwrap();
    assert_eq!(
        (task.kind, &task.job_id),
        (IndexTaskKind::Rebuilding, &job.job_id)
    );
    assert_eq!(read(&mut fixture, "a.md"), "丁\n\n乙");
    assert_eq!(search(&mut fixture, "丙"), ["c.md"]);
    // Another database knows the last state of every document.
    let mut known = rows(&fixture.directory, "SELECT path, current_state FROM paths");
    known.sort();
    assert_eq!(known, ["a.md Present", "b.md Present", "c.md Deleted"]);

    pause.release();
    TestJob::result(fixture.finish_job(&job).0);
    fixture.rest();
    assert!(version(&fixture) > before);
    assert_eq!(search(&mut fixture, "丙"), [""; 0]);
    assert_eq!(search(&mut fixture, "丁"), ["a.md"]);
    assert_eq!(contents(&fixture), contents_of_new(&fixture));
    assert!(!fixture.is_history_behind());
    let topic = history_domain::topics::CHANGED;
    let events = fixture.events.take().into_iter();
    assert!(
        events
            .filter(|event| event.topic == topic)
            .all(|event| event.scope == EventScope::Workspace)
    );
    fixture.stop();
}
