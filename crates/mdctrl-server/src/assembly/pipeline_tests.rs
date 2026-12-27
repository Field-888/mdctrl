//! The time lines of section 8 of the document design, without threads.
//!
//! The parser pool has no threads. A test takes the jobs out of it and decides when a job ends, and
//! in the same way when history answers.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::rc::Rc;
use std::time::Duration;

use mdctrl_core::{HistoryNodeKind, ObservationSource, SeriesPolicy};
use mdctrl_protocol::{DocumentFingerprint, HistoryNodeId};

use super::*;
use crate::assembly::Threads;
use crate::dispatch::testing::TestCore;
use crate::history::Recorded;
use crate::logging::Log;
use crate::model::{Gap, Observed, Parse, ParseFailure, ParsedDocument, parse_document};
use crate::util::{Clock, ManualClock};
use crate::workspace::UnreadableReason;
use crate::workspace::testing::source;

/// Observations that history received.
type Received = Rc<RefCell<Vec<HistoryInput>>>;

struct TestHistory {
    received: Received,
    touched: Rc<RefCell<Vec<(DocumentPath, Timestamp)>>>,
    /// Answers at once, or leaves the answer to the test.
    is_quick: Rc<RefCell<bool>>,
    state: Rc<RefCell<HistoryState>>,
}

impl Recorder for TestHistory {
    fn observe(&mut self, input: HistoryInput) -> Option<HistoryResult> {
        let ack = ack(&input, *self.state.borrow());
        self.received.borrow_mut().push(input);
        self.is_quick.borrow().then_some(ack.result)
    }

    fn touch(&mut self, path: &DocumentPath, at: &Timestamp) {
        self.touched.borrow_mut().push((path.clone(), at.clone()));
    }

    fn replay(&mut self) {}

    fn reconciled(&mut self, _: u64) {}

    fn set_policy(&mut self, _: SeriesPolicy) {}
}

/// Answers like a history that was empty at the start.
fn ack(input: &HistoryInput, state: HistoryState) -> HistoryAck {
    let kind = match input.state {
        DocumentState::Present => Some(HistoryNodeKind::Created),
        DocumentState::Unreadable => Some(HistoryNodeKind::Unreadable),
        DocumentState::Deleted => Some(HistoryNodeKind::Deleted),
        DocumentState::Unknown => None,
    };
    let recorded = kind.map(|kind| Recorded {
        kind,
        node_id: HistoryNodeId::new("hn-1").unwrap(),
        is_new_node: true,
        observed_at: input.observed_at.clone(),
    });
    HistoryAck {
        seq: input.seq,
        path: input.path.clone(),
        result: match state {
            HistoryState::Synced => HistoryResult::Committed(recorded),
            HistoryState::Lagged => HistoryResult::Lagged,
        },
    }
}

struct Bench {
    pipeline: Pipeline,
    clock: Arc<ManualClock>,
    received: Received,
    is_quick: Rc<RefCell<bool>>,
    state: Rc<RefCell<HistoryState>>,
    touched: Rc<RefCell<Vec<(DocumentPath, Timestamp)>>>,
    /// Contents that were read, by their fingerprints.
    texts: BTreeMap<String, String>,
    signals: PathSignals,
    path: DocumentPath,
}

const NONE: [&str; 0] = [];

impl Bench {
    fn new() -> Self {
        Self::with_known(Vec::new())
    }

    fn with_known(known: Vec<KnownPath>) -> Self {
        let TestCore { core, .. } = TestCore::new(StartupMode::Full, 1);
        let parse: Parse = Arc::new(|_| panic!("the tests parse themselves"));
        let (threads, log) = (Threads::default(), Log::default());
        let parsers = ParsePool::start(&threads, 0, &core.worker_inbox(), &log, &parse);
        let clock = Arc::new(ManualClock::new(1_000));
        let received = Received::default();
        let is_quick = Rc::new(RefCell::new(true));
        let state = Rc::new(RefCell::new(HistoryState::Synced));
        let signals = PathSignals::default();
        let touched = Rc::default();
        let history = TestHistory {
            received: Rc::clone(&received),
            touched: Rc::clone(&touched),
            is_quick: Rc::clone(&is_quick),
            state: Rc::clone(&state),
        };
        let pipeline = Pipeline::new(
            Arc::<ManualClock>::clone(&clock),
            parsers.unwrap(),
            Some(Box::new(history)),
            known,
            signals.clone(),
        );
        Self {
            pipeline: pipeline.unwrap(),
            clock,
            received,
            is_quick,
            state,
            touched,
            texts: BTreeMap::new(),
            signals,
            path: DocumentPath::new("a.md").unwrap(),
        }
    }

    /// Bench where `text` is published and the news about it is gone.
    fn with(text: &str) -> Self {
        let mut bench = Self::new();
        bench.read(text);
        bench.parse(text);
        assert_eq!(bench.events(), ["created"]);
        bench.history();
        bench
    }

    fn now(&self) -> Timestamp {
        self.clock.advance(Duration::from_millis(1));
        self.clock.now()
    }

    fn begin(&mut self) -> u64 {
        let path = self.path.clone();
        self.pipeline.begin_read(&path)
    }

    /// Delivers the result of a read, as the owner of the pipeline does.
    fn deliver(&mut self, generation: u64, observed: Observed) {
        let path = self.path.clone();
        if !self.pipeline.is_current(&path, generation) {
            return;
        }
        self.pipeline.end_read(&path);
        if let Observed::Content(content) = &observed {
            let fingerprint = content.fingerprint.as_str().to_owned();
            self.texts.insert(fingerprint, content.text.to_string());
        }
        let at = self.now();
        let source = ObservationSource::Reconcile;
        self.pipeline.accept(
            &path,
            Seen {
                observed,
                at,
                source,
            },
        );
    }

    fn read(&mut self, text: &str) {
        let generation = self.begin();
        self.deliver(generation, Observed::Content(source(text)));
    }

    fn gap(&mut self, gap: Gap) {
        let generation = self.begin();
        self.deliver(generation, Observed::Gap(gap));
    }

    /// Takes the next job, which must be for this text.
    fn job(&self, text: &str) -> ParseJob {
        let job = self.pipeline.parsers.take().expect("a job");
        assert_eq!(&*job.source.text, text);
        job
    }

    fn assert_no_job(&self) {
        assert!(self.pipeline.parsers.take().is_none());
    }

    fn finish(&mut self, job: ParseJob) {
        let model = parse_document(job.source.text).map_err(|_| ParseFailure::Limit);
        self.finish_with(
            job.path,
            job.run_id,
            job.source.fingerprint,
            model.map(Arc::new),
        );
    }

    fn finish_with(
        &mut self,
        path: DocumentPath,
        run_id: u64,
        fingerprint: DocumentFingerprint,
        model: Result<Arc<DocModel>, ParseFailure>,
    ) {
        let parsed = ParsedDocument::new(fingerprint, model);
        self.pipeline.parse_finished(ParseDone {
            path,
            run_id,
            parsed,
        });
    }

    fn parse(&mut self, text: &str) {
        let job = self.job(text);
        self.finish(job);
    }

    /// Reasons of the changes since the last call.
    fn events(&mut self) -> Vec<String> {
        let news = self.pipeline.take_news();
        let changed = news.changed.iter();
        changed
            .map(|changed| {
                let reason = serde_json::to_value(changed.reason).unwrap();
                reason.as_str().unwrap().to_owned()
            })
            .collect()
    }

    /// Titles of the readable observations and states of the others since the last call.
    fn history(&self) -> Vec<String> {
        let received = self.received.borrow_mut().split_off(0);
        let inputs = received.iter();
        inputs
            .map(|input| match &input.version {
                Some(version) => self.texts[version.fingerprint.as_str()].replace("# ", ""),
                None => format!("{:?}", input.state),
            })
            .collect()
    }

    /// Lets history answer the oldest observation.
    fn answer(&mut self) {
        let input = self.received.borrow_mut().remove(0);
        let ack = ack(&input, *self.state.borrow());
        self.pipeline.history_finished(&ack);
    }

    fn published(&self) -> Arc<PublishedDocument> {
        Arc::clone(self.pipeline.catalog.get(&self.path).expect("a document"))
    }

    fn title(&self) -> String {
        let published = self.published();
        published.document.metadata().title.clone().unwrap()
    }

    fn revision(&self) -> u64 {
        self.published().document.version().unwrap().revision.0
    }

    fn demand(&mut self) {
        let path = self.path.clone();
        self.pipeline.demand(&path);
    }

    /// The only signal since the last call.
    fn signal(&self) -> PathReady {
        let mut signals = self.signals.take();
        assert_eq!(signals.len(), 1, "{signals:?}");
        signals.remove(0)
    }

    /// Nothing is left behind when the work is done.
    fn assert_done(&self) {
        self.assert_no_job();
        assert!(self.pipeline.slots.is_empty());
        assert_eq!(
            (self.pipeline.unparsed, self.pipeline.unparsed_bytes),
            (0, 0)
        );
        assert!(self.signals.take().is_empty());
    }
}

fn model(ready: &PathReady) -> Option<&Arc<DocModel>> {
    match &ready.found {
        Found::Document { model, .. } => model.as_ref(),
        found => panic!("expected a document, got {found:?}"),
    }
}

// 8.1 A, B, C.

/// D-01.
#[test]
fn a_content_that_was_replaced_while_it_was_parsed_leaves_no_trace() {
    let mut bench = Bench::with("# A");
    bench.read("# B");
    let b = bench.job("# B");
    bench.read("# C");
    // The run for B goes on, and there is never a second one.
    bench.assert_no_job();
    assert_eq!((bench.title().as_str(), bench.revision()), ("A", 1));
    bench.finish(b);
    assert_eq!((bench.title().as_str(), bench.events()), ("A", vec![]));
    bench.parse("# C");
    assert_eq!((bench.title().as_str(), bench.revision()), ("C", 2));
    assert_eq!(bench.events(), ["modified"]);
    assert_eq!(bench.history(), ["C"]);
    let fingerprint = source("# B").fingerprint;
    assert!(
        bench
            .pipeline
            .models
            .get(&model_key(&fingerprint))
            .is_none()
    );
    bench.assert_done();
}

/// A job that no thread has started yet is taken back.
#[test]
fn a_content_that_was_replaced_before_it_was_parsed_costs_nothing() {
    let mut bench = Bench::with("# A");
    for text in ["# B", "# C", "# D"] {
        bench.read(text);
    }
    bench.parse("# D");
    assert_eq!(bench.history(), ["D"]);
    bench.assert_done();
}

/// D-02. The third content arrives before or after the second one is published.
#[test]
fn an_observation_that_history_received_is_always_published() {
    let mut bench = Bench::with("# A");
    *bench.is_quick.borrow_mut() = false;
    bench.read("# B");
    bench.parse("# B");
    assert_eq!((bench.title().as_str(), bench.events()), ("A", vec![]));
    bench.read("# C");
    // Parsed meanwhile, but history does not get it before B is published.
    bench.parse("# C");
    assert_eq!(bench.received.borrow().len(), 1);
    bench.answer();
    assert_eq!((bench.title().as_str(), bench.revision()), ("B", 2));
    assert_eq!(bench.events(), ["modified"]);
    bench.answer();
    assert_eq!((bench.title().as_str(), bench.revision()), ("C", 3));
    assert_eq!(bench.events(), ["modified"]);
    bench.assert_done();
}

#[test]
fn an_answer_with_another_number_changes_nothing() {
    let mut bench = Bench::with("# A");
    *bench.is_quick.borrow_mut() = false;
    bench.read("# B");
    bench.parse("# B");
    let answer = ack(&bench.received.borrow()[0], HistoryState::Synced);
    let other = HistoryAck {
        seq: InputSeq(answer.seq.0 + 1),
        ..answer.clone()
    };
    bench.pipeline.history_finished(&other);
    assert_eq!(bench.title(), "A");
    bench.pipeline.history_finished(&answer);
    bench.pipeline.history_finished(&answer);
    assert_eq!(bench.title(), "B");
    assert_eq!(bench.events(), ["modified"]);
}

// 8.2 A, B, A.

/// D-03.
#[test]
fn a_content_that_returns_before_the_next_observation_is_not_news() {
    let mut bench = Bench::with("# A");
    let before = bench.published().observed_at.clone();
    bench.read("# B");
    let b = bench.job("# B");
    bench.read("# A");
    assert!(bench.published().observed_at > before);
    bench.finish(b);
    assert_eq!((bench.title().as_str(), bench.revision()), ("A", 1));
    assert_eq!(bench.events(), NONE);
    assert_eq!(bench.history(), NONE);
    bench.assert_done();
}

/// D-04. The model of A is still there, so A is not parsed again.
#[test]
fn a_content_that_returns_after_the_next_observation_is_new_again() {
    for is_published in [false, true] {
        let mut bench = Bench::with("# A");
        *bench.is_quick.borrow_mut() = false;
        bench.read("# B");
        bench.parse("# B");
        if is_published {
            bench.answer();
        }
        bench.read("# A");
        bench.assert_no_job();
        if !is_published {
            bench.answer();
        }
        assert_eq!((bench.title().as_str(), bench.revision()), ("B", 2));
        bench.answer();
        assert_eq!((bench.title().as_str(), bench.revision()), ("A", 3));
        assert_eq!(bench.events(), ["modified", "modified"]);
        bench.assert_done();
    }
}

// 8.3 Other cases.

/// D-05.
#[test]
fn the_same_content_is_parsed_and_published_once() {
    let mut bench = Bench::with("# A");
    let mut last = bench.published().observed_at.clone();
    for _ in 0..100 {
        bench.read("# A");
        bench.assert_no_job();
        let now = bench.published().observed_at.clone();
        assert!(now > last);
        last = now;
    }
    assert_eq!(bench.revision(), 1);
    assert_eq!(bench.events(), NONE);
    assert_eq!(bench.history(), NONE);

    // The same while B is being parsed, and while history works on it.
    *bench.is_quick.borrow_mut() = false;
    bench.read("# B");
    let b = bench.job("# B");
    bench.read("# B");
    bench.assert_no_job();
    bench.finish(b);
    bench.read("# B");
    let now = bench.clock.now();
    bench.answer();
    assert_eq!(bench.published().observed_at, now);
    assert_eq!(bench.events(), ["modified"]);
    bench.assert_done();
}

/// D-21.
#[test]
fn only_the_last_planned_read_counts() {
    // The old result arrives while C is parsed, or after C was published.
    for is_published in [false, true] {
        for late in [
            Observed::Content(source("# B")),
            Observed::Gap(Gap::Deleted),
            Observed::Gap(Gap::Unknown),
        ] {
            let mut bench = Bench::new();
            let first = bench.begin();
            let second = bench.begin();
            bench.deliver(second, Observed::Content(source("# C")));
            if is_published {
                bench.parse("# C");
                let settled = bench.pipeline.take_news().settled;
                assert_eq!(settled, [bench.path.clone()]);
                assert!(bench.pipeline.slots.is_empty());
                let before = bench.published();
                bench.deliver(first, late);
                assert!(Arc::ptr_eq(&before, &bench.published()));
                assert!(bench.pipeline.take_news().settled.is_empty());
            } else {
                bench.deliver(first, late);
                bench.parse("# C");
                assert_eq!(bench.events(), ["created"]);
            }
            assert_eq!((bench.title().as_str(), bench.revision()), ("C", 1));
            assert_eq!(bench.history(), ["C"]);
            bench.assert_done();
        }
    }
}

/// The model is gone. Nothing is observed, whether the parser succeeds or not.
#[test]
fn a_missing_model_is_loaded_again_without_an_observation() {
    let mut bench = Bench::with("# A");
    bench.demand();
    assert!(model(&bench.signal()).is_some());
    bench.assert_done();

    bench.pipeline.models.clear();
    bench.demand();
    let needed = bench.pipeline.take_news().needed;
    assert_eq!(needed, [bench.path.clone()]);
    bench.read("# A");
    bench.parse("# A");
    let ready = bench.signal();
    assert!(model(&ready).is_some() && ready.is_model_settled);
    assert_eq!((bench.revision(), bench.events()), (1, vec![]));
    assert_eq!(bench.history(), NONE);
    bench.assert_done();

    // Another content is there by now.
    drop(ready);
    bench.pipeline.models.clear();
    bench.demand();
    bench.pipeline.take_news();
    bench.read("# B");
    bench.parse("# B");
    let ready = bench.signal();
    let title = model(&ready).unwrap().metadata.title.clone();
    assert_eq!((title.unwrap().as_str(), bench.revision()), ("B", 2));
    assert_eq!(bench.events(), ["modified"]);
    bench.assert_done();
}

#[test]
fn a_document_that_is_readable_again_keeps_its_version() {
    let unreadable = Gap::Unreadable(UnreadableReason::InvalidUtf8);
    for (gap, reason) in [(unreadable, "unreadable"), (Gap::Deleted, "deleted")] {
        let mut bench = Bench::with("# A");
        for _ in 0..3 {
            bench.gap(gap);
        }
        assert_eq!(bench.published().document.state(), gap.state());
        assert_eq!((bench.title().as_str(), bench.revision()), ("A", 1));
        assert_eq!(bench.events(), [reason]);
        // Its model was dropped meanwhile, but nobody asks for it.
        bench.pipeline.models.clear();
        bench.read("# A");
        bench.assert_no_job();
        assert_eq!(bench.published().document.state(), DocumentState::Present);
        assert_eq!((bench.title().as_str(), bench.revision()), ("A", 1));
        assert_eq!(bench.events(), ["restored"]);
        assert_eq!(bench.history().len(), 2);

        // Back with another content.
        bench.gap(gap);
        bench.read("# B");
        bench.parse("# B");
        assert_eq!((bench.title().as_str(), bench.revision()), ("B", 2));
        assert_eq!(bench.events(), [reason, "restored"]);
        bench.assert_done();
    }
}

#[test]
fn an_unknown_state_is_no_news_for_subscribers() {
    let mut bench = Bench::with("# A");
    let unreadable = Gap::Unreadable(UnreadableReason::SizeLimit);
    bench.gap(Gap::Unknown);
    bench.read("# A");
    assert_eq!(bench.events(), NONE);
    bench.gap(Gap::Unknown);
    bench.read("# B");
    bench.parse("# B");
    assert_eq!(bench.events(), ["modified"]);
    bench.gap(unreadable);
    bench.gap(Gap::Unknown);
    bench.gap(unreadable);
    assert_eq!(bench.events(), ["unreadable"]);
    bench.gap(Gap::Unknown);
    bench.read("# B");
    assert_eq!(bench.events(), ["restored"]);
    bench.assert_done();
}

/// A gap needs no parser, so it overtakes a content that is not an observation yet.
#[test]
fn a_gap_replaces_a_content_that_is_being_parsed() {
    let mut bench = Bench::with("# A");
    bench.read("# B");
    let b = bench.job("# B");
    bench.gap(Gap::Deleted);
    assert_eq!(bench.events(), ["deleted"]);
    bench.finish(b);
    assert_eq!(bench.title(), "A");
    assert_eq!(bench.history(), ["Deleted"]);
    bench.assert_done();

    // The same for a document that nobody has seen.
    let mut bench = Bench::new();
    bench.read("# B");
    let b = bench.job("# B");
    bench.gap(Gap::Deleted);
    bench.finish(b);
    assert!(bench.pipeline.catalog.get(&bench.path).is_none());
    assert_eq!(bench.history(), NONE);
    assert_eq!(bench.pipeline.take_news().settled.len(), 1);
    bench.assert_done();
}

#[test]
fn a_history_that_records_nothing_does_not_hold_up_readers() {
    let mut bench = Bench::with("# A");
    *bench.state.borrow_mut() = HistoryState::Lagged;
    bench.read("# B");
    bench.parse("# B");
    assert_eq!(bench.title(), "B");
    assert_eq!(bench.published().history, HistoryState::Lagged);
    assert_eq!(bench.events(), ["modified"]);

    // It cannot tell whether a document is new, so nothing is said about it.
    let mut bench = Bench::new();
    *bench.state.borrow_mut() = HistoryState::Lagged;
    bench.read("# A");
    bench.parse("# A");
    assert_eq!((bench.title().as_str(), bench.events()), ("A", vec![]));
}

// Requests.

#[test]
fn requests_wait_until_the_last_content_is_published() {
    let mut bench = Bench::with("# A");
    *bench.is_quick.borrow_mut() = false;
    bench.read("# B");
    bench.parse("# B");
    bench.read("# C");
    let c = bench.job("# C");
    bench.demand();
    assert!(bench.signals.take().is_empty());
    bench.answer();
    // B is enough for metadata, but its model may be gone soon.
    assert!(!bench.signal().is_model_settled);
    bench.finish(c);
    assert!(bench.signals.take().is_empty());
    bench.answer();
    let ready = bench.signal();
    assert!(ready.is_model_settled);
    let title = model(&ready).unwrap().metadata.title.clone();
    assert_eq!(title.as_deref(), Some("C"));
    bench.assert_done();
}

#[test]
fn requests_go_on_when_the_published_content_returns() {
    let mut bench = Bench::with("# A");
    bench.read("# B");
    let b = bench.job("# B");
    bench.demand();
    bench.read("# A");
    assert_eq!(
        model(&bench.signal()).unwrap().metadata.title.as_deref(),
        Some("A")
    );
    bench.finish(b);
    bench.assert_done();
}

#[test]
fn requests_learn_that_there_is_no_model() {
    let mut bench = Bench::new();
    bench.demand();
    assert_eq!(bench.pipeline.take_news().needed, [bench.path.clone()]);
    bench.gap(Gap::Deleted);
    let ready = bench.signal();
    assert!(matches!(ready.found, Found::Missing) && ready.is_model_settled);
    assert_eq!(bench.history(), NONE);
    bench.assert_done();

    // D-14 and D-15: the content is published without metadata.
    for failure in [ParseFailure::Limit, ParseFailure::Internal] {
        let mut bench = Bench::with("# A");
        bench.demand();
        bench.signal();
        bench.demand();
        bench.signal();
        bench.read("# B");
        bench.demand();
        let job = bench.job("# B");
        bench.finish_with(job.path, job.run_id, job.source.fingerprint, Err(failure));
        let ready = bench.signal();
        assert!(model(&ready).is_none() && ready.is_model_settled);
        let published = bench.published();
        assert_eq!(published.parse, Err(failure));
        assert_eq!(published.document.state(), DocumentState::Present);
        assert_eq!(published.document.metadata(), &Default::default());
        assert_eq!(
            (bench.revision(), bench.events()),
            (2, vec!["modified".to_owned()])
        );
        // The same content is not tried again.
        bench.read("# B");
        bench.demand();
        assert!(model(&bench.signal()).is_none());
        bench.assert_done();
    }

    // Not stable any more, but gone.
    let mut bench = Bench::with("# A");
    bench.gap(Gap::Unknown);
    bench.demand();
    let ready = bench.signal();
    assert!(model(&ready).is_none() && ready.is_model_settled);
    bench.assert_done();
}

/// A deleted document is not in the list, so it is looked up once more.
#[test]
fn requests_for_a_deleted_document_look_for_it() {
    let mut bench = Bench::with("# A");
    bench.gap(Gap::Deleted);
    bench.events();
    bench.demand();
    assert_eq!(bench.pipeline.take_news().needed, [bench.path.clone()]);
    bench.gap(Gap::Deleted);
    assert!(bench.signal().is_model_settled);
    assert_eq!(bench.events(), NONE);
    bench.assert_done();

    // It is back, but its model is gone. The new one is kept for the next request.
    bench.pipeline.models.clear();
    bench.demand();
    bench.read("# A");
    bench.parse("# A");
    assert!(model(&bench.signal()).is_some());
    assert_eq!(
        (bench.revision(), bench.events()),
        (1, vec!["restored".to_owned()])
    );
    let key = model_key(&source("# A").fingerprint);
    assert!(bench.pipeline.models.get(&key).is_some());
    bench.assert_done();
}

// Leaving the workspace.

#[test]
fn a_document_that_leaves_the_workspace_takes_its_work_along() {
    let mut bench = Bench::with("# A");
    bench.read("# B");
    let b = bench.job("# B");
    bench.demand();
    let path = bench.path.clone();
    bench.pipeline.forget(&path, Found::Rejected);
    assert!(matches!(bench.signal().found, Found::Rejected));
    bench.finish(b);
    assert!(bench.pipeline.catalog.get(&path).is_none());
    assert_eq!((bench.events(), bench.history()), (vec![], vec![]));
    bench.assert_done();

    // History works on an observation. It is recorded, but does not bring the document back.
    let mut bench = Bench::with("# A");
    *bench.is_quick.borrow_mut() = false;
    bench.read("# B");
    bench.parse("# B");
    bench.pipeline.forget(&path, Found::Missing);
    bench.answer();
    assert!(bench.pipeline.catalog.get(&path).is_none());
    assert_eq!(bench.events(), NONE);
    bench.assert_done();
}

#[test]
fn contents_of_a_lost_directory_are_given_up() {
    let mut bench = Bench::new();
    bench.read("# A");
    bench.demand();
    let late = bench.begin();
    bench.pipeline.abandon_all();
    assert!(matches!(bench.signal().found, Found::Unknown));
    bench.deliver(late, Observed::Content(source("# A")));
    bench.parse("# A");
    assert!(bench.pipeline.catalog.get(&bench.path).is_none());
    bench.assert_done();
}

#[test]
fn a_request_for_a_deleted_document_does_not_outlive_the_directory() {
    let mut bench = Bench::with("# A");
    bench.gap(Gap::Deleted);
    bench.demand();
    bench.begin();
    bench.pipeline.abandon_all();
    let ready = bench.signal();
    assert!(matches!(ready.found, Found::Unknown) && ready.is_model_settled);
    bench.assert_done();
}

/// Documents that are not published yet belong to those that a scan has to account for.
#[test]
fn coming_documents_count_as_existing() {
    let mut bench = Bench::new();
    let path = bench.path.clone();
    bench.begin();
    assert!(bench.pipeline.existing().is_empty() && !bench.pipeline.is_known(&path));
    bench.read("# A");
    assert_eq!(bench.pipeline.existing(), std::slice::from_ref(&path));
    *bench.is_quick.borrow_mut() = false;
    bench.parse("# A");
    bench.pipeline.abandon_all();
    // History has it already, so it will be published.
    assert_eq!(bench.pipeline.existing(), std::slice::from_ref(&path));
    bench.pipeline.forget(&path, Found::Missing);
    assert!(bench.pipeline.existing().is_empty() && !bench.pipeline.is_known(&path));
    bench.answer();
    bench.assert_done();

    *bench.is_quick.borrow_mut() = true;
    bench.read("# C");
    bench.parse("# C");
    bench.read("# B");
    assert_eq!(bench.pipeline.existing(), std::slice::from_ref(&path));
    bench.parse("# B");
    bench.gap(Gap::Deleted);
    assert!(bench.pipeline.existing().is_empty());
}

/// Contents that wait for the parser stop further background reads.
#[test]
fn unparsed_contents_are_counted() {
    let mut bench = Bench::new();
    let mut jobs = BTreeMap::new();
    for number in 0..MAX_UNPARSED {
        assert!(bench.pipeline.has_space());
        bench.path = DocumentPath::new(format!("{number}.md")).unwrap();
        bench.read("# A");
        jobs.insert(number, bench.job("# A"));
    }
    assert!(!bench.pipeline.has_space());
    for (_, job) in jobs {
        bench.finish(job);
        assert!(bench.pipeline.has_space());
    }
    bench.assert_done();
}

// Documents of an earlier run.

fn known(state: DocumentState) -> Vec<KnownPath> {
    vec![KnownPath {
        path: DocumentPath::new("a.md").unwrap(),
        state,
        fingerprint: Some(source("# A").fingerprint),
    }]
}

/// A deletion is an observation only if there was something to delete.
#[test]
fn an_absent_document_is_deleted_if_history_knows_it() {
    let mut bench = Bench::with_known(known(DocumentState::Present));
    assert_eq!(bench.pipeline.unresolved(), [bench.path.clone()]);
    bench.gap(Gap::Deleted);
    assert_eq!(bench.history(), ["Deleted"]);
    assert_eq!(bench.events(), ["deleted"]);
    assert!(bench.pipeline.unresolved().is_empty());
    bench.gap(Gap::Deleted);
    assert_eq!(bench.history(), NONE);
    bench.assert_done();

    for known in [Vec::new(), known(DocumentState::Deleted)] {
        let mut bench = Bench::with_known(known);
        assert!(bench.pipeline.unresolved().is_empty());
        bench.gap(Gap::Deleted);
        assert_eq!(bench.history(), NONE);
        assert_eq!(bench.events(), NONE);
        assert!(bench.pipeline.catalog.get(&bench.path).is_none());
    }
}

/// It exists, but the rules leave it out. History keeps its state.
#[test]
fn an_excluded_document_is_not_looked_for_again() {
    let mut bench = Bench::with_known(known(DocumentState::Present));
    let path = bench.path.clone();
    bench.pipeline.forget(&path, Found::Missing);
    assert!(bench.pipeline.unresolved().is_empty());
    assert_eq!(bench.history(), NONE);
}

/// History learns when a document was seen the last time, also if that was during a transaction.
#[test]
fn repeated_observations_only_touch_the_history() {
    let mut bench = Bench::with("# A");
    bench.read("# A");
    let seen = bench.published().observed_at.clone();
    assert_eq!(bench.touched.take(), [(bench.path.clone(), seen)]);
    *bench.is_quick.borrow_mut() = false;
    bench.read("# B");
    bench.parse("# B");
    bench.read("# B");
    assert!(bench.touched.borrow().is_empty());
    bench.answer();
    let published = bench.published();
    assert!(published.observed_at > published.changed_at);
    let seen = published.observed_at.clone();
    assert_eq!(bench.touched.take(), [(bench.path.clone(), seen)]);
}

// Late answers.

/// D-07.
#[test]
fn a_late_answer_only_changes_the_state_of_the_history() {
    let mut bench = Bench::with("# A");
    *bench.is_quick.borrow_mut() = false;
    bench.read("# B");
    bench.parse("# B");
    let late = bench.pipeline.next_deadline().unwrap();
    bench
        .clock
        .advance(HISTORY_LIMIT - Duration::from_millis(1));
    bench.pipeline.publish_late();
    assert_eq!(bench.title(), "A");
    bench.clock.advance(Duration::from_millis(1));
    assert_eq!(bench.clock.instant(), late);
    bench.pipeline.publish_late();
    assert_eq!(bench.title(), "B");
    assert_eq!(bench.published().history, HistoryState::Lagged);
    assert_eq!(bench.events(), ["modified"]);
    assert!(bench.pipeline.is_history_behind());
    assert_eq!(bench.pipeline.next_deadline(), None);
    // Two seconds after the observation.
    bench.clock.advance(Duration::from_secs(1));
    bench.answer();
    assert_eq!(bench.published().history, HistoryState::Synced);
    assert_eq!(bench.events(), NONE);
    assert!(!bench.pipeline.is_history_behind());
    bench.assert_done();
}

/// Only the answer to the last observation tells whether the document is recorded.
#[test]
fn answers_to_earlier_observations_do_not_count() {
    let mut bench = Bench::with("# A");
    *bench.is_quick.borrow_mut() = false;
    for text in ["# B", "# C"] {
        bench.read(text);
        bench.parse(text);
        bench.clock.advance(HISTORY_LIMIT);
        bench.pipeline.publish_late();
    }
    bench.answer();
    assert_eq!(bench.title(), "C");
    assert_eq!(bench.published().history, HistoryState::Lagged);
    bench.answer();
    assert_eq!(bench.published().history, HistoryState::Synced);
    assert!(!bench.pipeline.is_history_behind());
}

/// The document stays behind for good, so nobody is told to wait for it.
#[test]
fn a_refused_observation_is_not_waited_for() {
    let mut bench = Bench::with("# A");
    *bench.is_quick.borrow_mut() = false;
    bench.read("# B");
    bench.parse("# B");
    let input = bench.received.borrow_mut().remove(0);
    bench.pipeline.history_finished(&HistoryAck {
        seq: input.seq,
        path: input.path,
        result: HistoryResult::Refused,
    });
    assert_eq!(bench.title(), "B");
    assert_eq!(bench.published().history, HistoryState::Lagged);
    assert!(!bench.pipeline.is_history_behind());
}

// Comparison with the history.

fn known_as(state: DocumentState, text: Option<&str>) -> KnownPath {
    KnownPath {
        path: DocumentPath::new("a.md").unwrap(),
        state,
        fingerprint: text.map(|text| source(text).fingerprint),
    }
}

/// The table of section 5.1 of the history design, for documents that are in the list.
#[test]
fn differences_to_the_history_are_handed_over_again() {
    let equal = [
        (None, known_as(DocumentState::Present, Some("# A"))),
        (
            Some(Gap::Deleted),
            known_as(DocumentState::Deleted, Some("# X")),
        ),
        (
            Some(Gap::Unknown),
            known_as(DocumentState::Present, Some("# A")),
        ),
        // Nobody knows whether something is missing.
        (
            Some(Gap::Unknown),
            known_as(DocumentState::Present, Some("# X")),
        ),
    ];
    for (gap, known) in equal {
        let mut bench = Bench::with("# A");
        *bench.state.borrow_mut() = HistoryState::Lagged;
        if let Some(gap) = gap {
            bench.gap(gap);
        }
        bench.history();
        let path = bench.path.clone();
        assert!(!bench.pipeline.reconcile(&path, Some(&known)));
        assert_eq!(bench.history(), NONE);
        assert!(!bench.pipeline.is_history_behind());
        let is_synced = bench.published().history == HistoryState::Synced;
        let is_different = known.state == DocumentState::Present
            && known.fingerprint == known_as(known.state, Some("# X")).fingerprint;
        assert_eq!(is_synced, !is_different);
    }
    let different = [
        None,
        Some(known_as(DocumentState::Present, Some("# X"))),
        Some(known_as(DocumentState::Deleted, Some("# A"))),
        Some(known_as(DocumentState::Unknown, Some("# A"))),
    ];
    for known in different {
        let mut bench = Bench::with("# A");
        bench.read("# A");
        *bench.is_quick.borrow_mut() = false;
        let path = bench.path.clone();
        let published = bench.published();
        assert!(!bench.pipeline.reconcile(&path, known.as_ref()));
        assert_eq!(bench.published().history, HistoryState::Lagged);
        let input = bench.received.borrow()[0].clone();
        assert_eq!(input.observed_at, published.changed_at);
        assert_eq!(input.version.as_ref(), published.document.version());
        assert_eq!(input.size, published.document.size());
        assert_eq!(bench.pipeline.resubmitted(), 1);
        bench.answer();
        assert_eq!(bench.published().history, HistoryState::Synced);
        assert_eq!(bench.pipeline.resubmitted(), 0);
        assert_eq!(bench.events(), NONE);
    }
}

/// H-19, first part. The old content is never handed over after the new one.
#[test]
fn a_document_with_an_observation_in_progress_is_not_compared() {
    let mut bench = Bench::with("# A");
    *bench.is_quick.borrow_mut() = false;
    bench.read("# B");
    bench.parse("# B");
    let path = bench.path.clone();
    assert!(!bench.pipeline.reconcile(&path, None));
    assert_eq!(bench.history(), ["B"]);
}

#[test]
fn only_a_scan_tells_what_became_of_a_missing_document() {
    let mut bench = Bench::new();
    let path = bench.path.clone();
    let deleted = known_as(DocumentState::Deleted, Some("# A"));
    assert!(!bench.pipeline.reconcile(&path, Some(&deleted)));
    assert!(bench.pipeline.unresolved().is_empty());
    let present = known_as(DocumentState::Present, Some("# A"));
    assert!(bench.pipeline.reconcile(&path, Some(&present)));
    assert_eq!(bench.pipeline.unresolved(), [path]);
    assert_eq!(bench.history(), NONE);
    bench.gap(Gap::Deleted);
    assert_eq!(bench.history(), ["Deleted"]);
}

/// The queue leaves out an observation that a newer one of the same document replaces, so there is
/// no answer to it.
#[test]
fn a_replaced_observation_does_not_hold_up_the_comparison() {
    let mut bench = Bench::with("# A");
    *bench.is_quick.borrow_mut() = false;
    let path = bench.path.clone();
    bench.pipeline.reconcile(&path, None);
    assert_eq!(bench.pipeline.resubmitted(), 1);
    bench.read("# B");
    bench.parse("# B");
    let newest = bench.received.borrow().last().cloned().unwrap();
    bench
        .pipeline
        .history_finished(&ack(&newest, HistoryState::Synced));
    assert_eq!(bench.pipeline.resubmitted(), 0);
}
