//! The only way from a finding about a document to what clients see.
//!
//! Runs on the dispatcher thread and connects reading, parsing, history and publication. The rules
//! for one document are in [`PathSlot`].

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use std::time::{Duration, Instant};

use mdctrl_core::workspace::HistorySeriesConfig;
use mdctrl_core::{BusEvent, DocumentState, ErrorReport, EventTopic, ObservationSource};
use mdctrl_protocol::domain::common::HistoryState;
use mdctrl_protocol::domain::document::{DocumentChangedReason, topics};
use mdctrl_protocol::{DocumentPath, Timestamp};
use mdctrl_render::DocModel;

use super::start::ServiceContext;
use super::subscriptions::PathSignals;
use super::threads::{Priority, parse_threads};
use crate::assembly::StartupMode;
use crate::dispatch::{Found, PathReady};
use crate::history::{
    HistoryAck, HistoryDatabase, HistoryHandle, HistoryInput, HistoryResult, InputSeq, KnownPath,
    Recorder, series_policy,
};
use crate::model::{
    Candidate, Change, Committing, ModelAnswer, ModelCache, ModelRequest, ParseDone, ParseJob,
    ParsePool, PathSlot, Seen, Step, model_key,
};
use crate::util::Clock;
use crate::workspace::{Catalog, PublishedDocument};

/// Background reads pause while this many contents wait for the parser.
const MAX_UNPARSED: usize = 64;
const MAX_UNPARSED_BYTES: u64 = 64 * 1024 * 1024;

/// How long a document waits for history before it is published without it.
const HISTORY_LIMIT: Duration = Duration::from_secs(1);

/// Bus event: a document was published with a change that subscribers have to know.
pub(crate) struct DocumentChanged {
    pub published: Arc<PublishedDocument>,
    pub reason: DocumentChangedReason,
    topic: EventTopic,
}

impl BusEvent for DocumentChanged {
    fn topic(&self) -> EventTopic {
        self.topic.clone()
    }
}

/// What the owner of the pipeline has to do after a call.
#[derive(Default)]
pub(crate) struct News {
    pub changed: Vec<DocumentChanged>,
    /// Documents whose entry in the catalog was replaced or removed, also without a change that
    /// clients have to know.
    pub published: BTreeSet<DocumentPath>,
    /// Documents that were published, or that turned out not to exist.
    pub settled: Vec<DocumentPath>,
    /// Documents that a request needs from the disk.
    pub needed: Vec<DocumentPath>,
}

pub(crate) struct Pipeline {
    pub catalog: Catalog,
    /// Documents with unfinished work.
    slots: BTreeMap<DocumentPath, PathSlot>,
    parsers: ParsePool,
    models: Arc<ModelCache>,
    /// `None` in inspection, which observes nothing.
    history: Option<Box<dyn Recorder>>,
    last_input: InputSeq,
    /// Documents that history knows from an earlier run and that this run has not found yet. They
    /// are not in the catalog, so only a scan can tell whether they were deleted.
    unresolved: BTreeSet<DocumentPath>,
    /// Observations that history works on, with the time at which their documents are published in
    /// any case. The numbers and the times grow together.
    deadlines: BTreeMap<InputSeq, (Instant, DocumentPath)>,
    /// Documents that were published before their last observation was recorded.
    unrecorded: BTreeMap<DocumentPath, InputSeq>,
    /// Published observations that were handed over again and are not answered yet. History may
    /// leave one out without an answer when a newer one of the same document follows, so only the
    /// newest counts.
    resubmitted: BTreeMap<DocumentPath, InputSeq>,
    /// History is not up to date, or it is not known whether it is.
    is_history_behind: bool,
    clock: Arc<dyn Clock>,
    signals: PathSignals,
    /// Topic of [`DocumentChanged`].
    topic: EventTopic,
    /// Last number of a read or a parser run.
    last_id: u64,
    unparsed: usize,
    unparsed_bytes: u64,
    news: News,
}

impl Pipeline {
    pub(crate) fn start(context: &mut ServiceContext) -> Result<Self, ErrorReport> {
        let host = &context.host;
        // Inspection never reads a document.
        let count = match context.mode {
            StartupMode::Full => parse_threads(),
            StartupMode::Inspect => 0,
        };
        let parsers = ParsePool::start(
            &context.threads,
            count,
            &context.inbox,
            &host.log,
            &host.parse,
        )?;
        let clock = Arc::clone(&host.clock);
        let mut known = Vec::new();
        let mut is_history_behind = false;
        let history: Option<Box<dyn Recorder>> = match context.history.take() {
            Some((place, mut database)) => {
                match &mut database {
                    HistoryDatabase::Ready { known: found, .. } => known = std::mem::take(found),
                    HistoryDatabase::Unavailable => is_history_behind = true,
                }
                Some(Box::new(HistoryHandle::start(context, place, database)?))
            }
            None => None,
        };
        let signals = context.links.signals.clone();
        let mut pipeline = Self::new(clock, parsers, history, known, signals)?;
        pipeline.is_history_behind = is_history_behind;
        Ok(pipeline)
    }

    fn new(
        clock: Arc<dyn Clock>,
        parsers: ParsePool,
        history: Option<Box<dyn Recorder>>,
        known: Vec<KnownPath>,
        signals: PathSignals,
    ) -> Result<Self, ErrorReport> {
        let known = known.into_iter();
        let undeleted = known.filter(|known| known.state != DocumentState::Deleted);
        Ok(Self {
            last_input: InputSeq::default(),
            unresolved: undeleted.map(|known| known.path).collect(),
            deadlines: BTreeMap::new(),
            unrecorded: BTreeMap::new(),
            resubmitted: BTreeMap::new(),
            is_history_behind: false,
            catalog: Catalog::new(clock.as_ref()),
            clock,
            slots: BTreeMap::new(),
            parsers,
            models: Arc::default(),
            history,
            signals,
            topic: EventTopic::new(topics::CHANGED.as_ref()).map_err(ErrorReport::new)?,
            last_id: 0,
            unparsed: 0,
            unparsed_bytes: 0,
            news: News::default(),
        })
    }

    pub(crate) fn models(&self) -> &Arc<ModelCache> {
        &self.models
    }

    pub(crate) fn take_news(&mut self) -> News {
        std::mem::take(&mut self.news)
    }

    /// Returns whether the parser keeps up, so that more contents can be read in the background.
    pub(crate) fn has_space(&self) -> bool {
        self.unparsed < MAX_UNPARSED && self.unparsed_bytes < MAX_UNPARSED_BYTES
    }

    /// Returns whether the document was published, or will be.
    pub(crate) fn is_known(&self, path: &DocumentPath) -> bool {
        self.catalog.get(path).is_some() || self.is_coming(path)
    }

    /// Returns whether a finding about the document is accepted but not published.
    pub(crate) fn is_coming(&self, path: &DocumentPath) -> bool {
        self.slots.get(path).is_some_and(PathSlot::is_coming)
    }

    /// Documents that exist as far as is known, whether they are published already or not.
    pub(crate) fn existing(&self) -> Vec<DocumentPath> {
        let coming = self.slots.iter().filter(|(_, slot)| slot.is_coming());
        let coming = coming.map(|(path, _)| path);
        let coming = coming.filter(|path| !self.catalog.has(path));
        self.catalog.existing().chain(coming).cloned().collect()
    }

    /// Returns whether documents exist in a directory, as far as is known.
    pub(crate) fn has_below(&self, directory: &DocumentPath) -> bool {
        let is_below = |path: &DocumentPath| {
            let rest = path.as_str().strip_prefix(directory.as_str());
            rest.is_some_and(|rest| rest.starts_with('/'))
        };
        self.catalog.has_below(directory, is_below)
            || (self.slots.iter()).any(|(path, slot)| slot.is_coming() && is_below(path))
    }

    /// Documents of an earlier run about which nothing is known in this one.
    pub(crate) fn unresolved(&self) -> Vec<DocumentPath> {
        let unresolved = self.unresolved.iter();
        let unresolved = unresolved.filter(|path| !self.is_coming(path));
        unresolved.cloned().collect()
    }

    // Reads.

    /// Registers a read and returns its number. Results with an earlier number do not count.
    pub(crate) fn begin_read(&mut self, path: &DocumentPath) -> u64 {
        let generation = self.next_id();
        self.update(path, |slot, _, _| slot.begin_read(generation));
        generation
    }

    /// How urgent work on a document is.
    pub(crate) fn priority(&self, path: &DocumentPath) -> Priority {
        self.slots
            .get(path)
            .map_or(Priority::Background, PathSlot::priority)
    }

    /// Returns whether the result of a read still counts.
    pub(crate) fn is_current(&self, path: &DocumentPath, generation: u64) -> bool {
        let slot = self.slots.get(path);
        slot.is_some_and(|slot| slot.is_current(generation))
    }

    /// Ends the current read of a document. Its result can be accepted afterwards.
    pub(crate) fn end_read(&mut self, path: &DocumentPath) {
        self.update(path, |slot, _, _| slot.end_read());
    }

    // Findings.

    /// Accepts what was found out about a document.
    pub(crate) fn accept(&mut self, path: &DocumentPath, seen: Seen) {
        let is_recorded = self.unresolved.contains(path);
        let step = self.update(path, |slot, published, models| {
            slot.accept(seen, published, is_recorded, |fingerprint| {
                models.get(&model_key(fingerprint))
            })
        });
        self.follow(path, step);
    }

    pub(crate) fn parse_finished(&mut self, done: ParseDone) {
        let ParseDone {
            path,
            run_id,
            parsed,
        } = done;
        let step = self.update(&path, |slot, published, _| {
            slot.parse_finished(run_id, parsed, published)
        });
        self.follow(&path, step);
    }

    /// Accepts the late answer of history. A document that is published already only gets the new
    /// state of its history, because nothing else changed.
    pub(crate) fn history_finished(&mut self, ack: &HistoryAck) {
        if self.resubmitted.get(&ack.path) == Some(&ack.seq) {
            self.resubmitted.remove(&ack.path);
        }
        if self.unrecorded.get(&ack.path) == Some(&ack.seq) {
            match ack.result {
                HistoryResult::Committed(_) => self.set_recorded(&ack.path),
                HistoryResult::Refused => drop(self.unrecorded.remove(&ack.path)),
                HistoryResult::Lagged => {}
            }
        }
        let step = self.publish(&ack.path, ack.seq, &ack.result);
        self.follow(&ack.path, step);
    }

    fn set_recorded(&mut self, path: &DocumentPath) {
        self.unrecorded.remove(path);
        self.catalog.set_history(path, HistoryState::Synced);
    }

    /// When the next document is published without the answer of history.
    pub(crate) fn next_deadline(&self) -> Option<Instant> {
        let first = self.deadlines.values().next();
        first.map(|(at, _)| *at)
    }

    /// Publishes the documents that have waited long enough. Their observations are still recorded.
    pub(crate) fn publish_late(&mut self) {
        let now = self.clock.instant();
        while let Some(entry) = self.deadlines.first_entry()
            && entry.get().0 <= now
        {
            let (seq, (_, path)) = entry.remove_entry();
            let step = self.publish(&path, seq, &HistoryResult::Lagged);
            self.follow(&path, step);
        }
    }

    // History after a failure.

    pub(crate) fn set_history_behind(&mut self, is_behind: bool) {
        self.is_history_behind = is_behind;
    }

    /// Returns whether observations are missing in the history, or may be.
    pub(crate) fn is_history_behind(&self) -> bool {
        self.is_history_behind || !self.unrecorded.is_empty()
    }

    pub(crate) fn replay_history(&mut self) {
        if let Some(history) = &mut self.history {
            history.replay();
        }
    }

    /// Uses other limits for the next observations.
    pub(crate) fn set_series(&mut self, series: &HistorySeriesConfig) {
        if let Some(history) = &mut self.history {
            history.set_policy(series_policy(series));
        }
    }

    pub(crate) fn finish_round(&mut self, round: u64) {
        if let Some(history) = &mut self.history {
            history.reconciled(round);
        }
    }

    /// Number of observations that were handed over again and are not answered yet.
    pub(crate) fn resubmitted(&self) -> usize {
        self.resubmitted.len()
    }

    /// Makes up for a difference between the published state of a document and its history.
    ///
    /// Returns whether a scan has to find out what became of the document.
    pub(crate) fn reconcile(&mut self, path: &DocumentPath, known: Option<&KnownPath>) -> bool {
        if self.slots.get(path).is_some_and(PathSlot::is_committing) {
            // Its newest state is on the way.
            return false;
        }
        let Some(published) = self.catalog.get(path).cloned() else {
            let is_missing = known.is_some_and(|known| known.state != DocumentState::Deleted);
            if is_missing {
                self.unresolved.insert(path.clone());
            }
            return is_missing;
        };
        if published.document.state() == DocumentState::Unknown {
            // Nothing is recorded, and nothing is missing if the content before was recorded.
            let version = published.document.version();
            let last = version.map(|version| &version.fingerprint);
            if known.is_some_and(|known| known.fingerprint.as_ref() == last) {
                self.set_recorded(path);
            }
            self.unrecorded.remove(path);
        } else if known.is_some_and(|known| published.is_recorded(known)) {
            self.set_recorded(path);
        } else {
            self.resubmit(path, &published);
        }
        false
    }

    /// Hands the published observation over once more, with its original time.
    fn resubmit(&mut self, path: &DocumentPath, published: &PublishedDocument) {
        let document = &published.document;
        let is_present = document.state() == DocumentState::Present;
        let seq = self.next_input();
        let input = HistoryInput {
            seq,
            path: path.clone(),
            state: document.state(),
            version: document.version().filter(|_| is_present).cloned(),
            size: document.size().filter(|_| is_present),
            observed_at: published.changed_at.clone(),
            source: ObservationSource::Reconcile,
        };
        self.catalog.set_history(path, HistoryState::Lagged);
        self.unrecorded.insert(path.clone(), seq);
        if let Some(history) = &mut self.history {
            if history.observe(input).is_none() {
                self.resubmitted.insert(path.clone(), seq);
            }
            if published.observed_at != published.changed_at {
                history.touch(path, &published.observed_at);
            }
        }
    }

    fn next_input(&mut self) -> InputSeq {
        self.last_input.0 += 1;
        self.last_input
    }

    /// Notes that somebody has looked at a document.
    pub(crate) fn observe_view(&mut self, path: &DocumentPath, at: &Timestamp) {
        if let Some(history) = &mut self.history {
            history.touch(path, at);
        }
    }

    /// Removes a document that exists but does not belong to the workspace.
    pub(crate) fn forget(&mut self, path: &DocumentPath, found: Found) {
        self.unresolved.remove(path);
        self.unrecorded.remove(path);
        self.update(path, |slot, _, _| slot.abandon(true));
        self.catalog.remove(path);
        self.news.published.insert(path.clone());
        self.settle_without_document(path, found);
    }

    /// Answers the requests for a path without a document.
    pub(crate) fn settle_without_document(&mut self, path: &DocumentPath, found: Found) {
        self.news.settled.push(path.clone());
        self.give_up_request(path);
        if self.update(path, |slot, _, _| slot.take_wish()) {
            self.signals.send(PathReady {
                path: path.clone(),
                found,
                is_model_settled: true,
            });
        }
    }

    /// Gives up every read and every content that is not an observation yet.
    pub(crate) fn abandon_all(&mut self) {
        let paths: Vec<_> = self.slots.keys().cloned().collect();
        for path in paths {
            let is_stable = self.update(&path, |slot, _, _| {
                slot.abandon(false);
                slot.is_stable()
            });
            // The owner reports the state of the documents that exist, and history answers for the
            // observations that it works on. Nobody else would answer for the others.
            if is_stable && !self.catalog.has(&path) {
                self.settle_without_document(&path, Found::Unknown);
            }
        }
    }

    /// Loads a document for a request that waits for it.
    pub(crate) fn demand(&mut self, path: &DocumentPath) {
        let is_stable = self.update(path, |slot, _, _| {
            slot.want();
            slot.is_stable()
        });
        self.parsers.promote(path);
        if !is_stable {
            return;
        }
        // A document that is not in the list may exist by now.
        if self.catalog.has(path) {
            self.answer(path, None);
        } else {
            self.need(path);
        }
    }

    /// Finds the model of a published content for the index. Never delays a request of a client.
    pub(crate) fn request_model(&mut self, request: ModelRequest) {
        let path = request.path.clone();
        self.update(&path, |slot, _, _| slot.request(request));
        self.answer_request(&path, None);
    }

    /// Answers the index that the content cannot be read now.
    pub(crate) fn give_up_request(&mut self, path: &DocumentPath) {
        if self.slots.contains_key(path) {
            drop(self.update(path, |slot, _, _| slot.take_request()));
        }
    }

    /// Answers the index if the published document allows it, or asks for a read.
    fn answer_request(&mut self, path: &DocumentPath, model: Option<&Arc<DocModel>>) {
        let slot = self.slots.get(path);
        let Some((slot, fingerprint)) = slot.and_then(|slot| Some((slot, slot.requested()?)))
        else {
            return;
        };
        let published = self.catalog.get(path);
        let published = published.filter(|published| {
            published.document.state() == DocumentState::Present
                && published.has_content(fingerprint)
        });
        let answer = match published.map(|published| published.parse) {
            None => ModelAnswer::Superseded,
            Some(Err(_)) => ModelAnswer::Failed,
            Some(Ok(())) => {
                let found = model.cloned();
                match found.or_else(|| self.models.get(&model_key(fingerprint))) {
                    Some(model) => ModelAnswer::Ready(model),
                    // Something newer is about to be published.
                    None if !slot.is_stable() => return,
                    None => return self.need(path),
                }
            }
        };
        if let Some(request) = self.update(path, |slot, _, _| slot.take_request()) {
            request.answer(answer);
        }
    }

    // Steps.

    fn follow(&mut self, path: &DocumentPath, mut step: Step) {
        loop {
            step = match step {
                Step::None => return,
                Step::Touch(seen) => {
                    self.touch(path, &seen);
                    return self.settle(path, None);
                }
                Step::Loaded(seen, parsed) => {
                    self.touch(path, &seen);
                    self.catalog.set_parse(
                        path,
                        parsed.model.as_ref().map(|_| ()).map_err(|error| *error),
                    );
                    let model = parsed.model.ok();
                    if let Some(model) = &model {
                        self.models.insert(model_key(&parsed.fingerprint), model);
                    }
                    return self.settle(path, model);
                }
                Step::Absent => return self.settle_without_document(path, Found::Missing),
                Step::Parse(source) => {
                    let run_id = self.next_id();
                    let fingerprint = source.fingerprint.clone();
                    let priority = self.update(path, |slot, _, _| {
                        slot.parse_started(run_id, fingerprint);
                        slot.priority()
                    });
                    let job = ParseJob {
                        path: path.clone(),
                        run_id,
                        source,
                    };
                    return self.parsers.submit(job, priority);
                }
                Step::Supersede { run_id } => {
                    if !self.parsers.cancel_queued(path, run_id) {
                        return;
                    }
                    self.update(path, |slot, _, _| slot.parse_cancelled())
                }
                Step::Commit(candidate) => match self.commit(path, candidate) {
                    Some((seq, result)) => self.publish(path, seq, &result),
                    None => return,
                },
            }
        }
    }

    /// The published state was seen again.
    fn touch(&mut self, path: &DocumentPath, seen: &Seen) {
        self.catalog.touch(path, seen);
        if let Some(history) = &mut self.history {
            history.touch(path, &seen.at);
        }
    }

    /// Makes an observation and hands it to history.
    fn commit(
        &mut self,
        path: &DocumentPath,
        candidate: Candidate,
    ) -> Option<(InputSeq, HistoryResult)> {
        let (content, model) = match &candidate.change {
            Change::Content(content, parsed) => {
                (Some(content), parsed.model.as_ref().ok().cloned())
            }
            Change::Restored(content, model) => (Some(content), model.clone()),
            Change::Gap(_) => (None, None),
        };
        if let (Some(content), Some(model)) = (content, &model) {
            self.models.insert(model_key(&content.fingerprint), model);
        }
        let (observation, document) = self.catalog.prepare(path, candidate);
        self.unresolved.remove(path);
        self.resubmitted.remove(path);
        let seq = self.next_input();
        let result = match &mut self.history {
            Some(history) => history.observe(HistoryInput::new(seq, &observation)),
            None => Some(HistoryResult::Lagged),
        };
        let committing = Committing {
            seq,
            document,
            model,
        };
        self.update(path, |slot, _, _| slot.commit(committing));
        if result.is_none() {
            let at = self.clock.instant() + HISTORY_LIMIT;
            self.deadlines.insert(seq, (at, path.clone()));
        }
        result.map(|result| (seq, result))
    }

    /// Shows an observation to clients. All of them see version, metadata and model at once.
    fn publish(&mut self, path: &DocumentPath, seq: InputSeq, result: &HistoryResult) -> Step {
        self.deadlines.remove(&seq);
        let committed = self.update(path, |slot, _, _| slot.take_committed(seq));
        let Some((committing, is_member)) = committed else {
            return Step::None;
        };
        if is_member {
            let mut document = committing.document;
            let mut recorded = None;
            // An earlier observation does not matter any more.
            self.unrecorded.remove(path);
            match result {
                HistoryResult::Committed(change) => {
                    document.history = HistoryState::Synced;
                    recorded = change.as_ref().map(|change| change.kind);
                }
                HistoryResult::Lagged => {
                    self.unrecorded.insert(path.clone(), seq);
                }
                HistoryResult::Refused => {}
            }
            if document.observed_at != document.changed_at
                && let Some(history) = &mut self.history
            {
                // Seen again while history was working on it.
                history.touch(path, &document.observed_at);
            }
            let base = self.catalog.get(path).map(Arc::as_ref);
            let reason = document.reason(base, recorded);
            let published = self.catalog.publish(document);
            self.news.published.insert(path.clone());
            if let Some(reason) = reason {
                self.news.changed.push(DocumentChanged {
                    published,
                    reason,
                    topic: self.topic.clone(),
                });
            }
            self.settle(path, committing.model);
        }
        self.update(path, |slot, _, _| slot.next())
    }

    /// The published state of the document is new, or was confirmed.
    fn settle(&mut self, path: &DocumentPath, model: Option<Arc<DocModel>>) {
        self.news.settled.push(path.clone());
        self.answer_request(path, model.as_ref());
        self.answer(path, model);
    }

    /// Tells waiting requests about the published document.
    fn answer(&mut self, path: &DocumentPath, model: Option<Arc<DocModel>>) {
        let Some(slot) = self.slots.get(path).filter(|slot| slot.is_wanted()) else {
            return;
        };
        let Some(document) = self.catalog.get(path).cloned() else {
            return;
        };
        let is_stable = slot.is_stable();
        let mut found = model;
        if is_stable
            && document.document.state() == DocumentState::Present
            && document.parse.is_ok()
        {
            let version = document.document.version();
            found = found.or_else(|| self.models.get(&model_key(&version?.fingerprint)));
            if found.is_none() {
                return self.need(path);
            }
        }
        if is_stable {
            self.update(path, |slot, _, _| slot.take_wish());
        }
        self.signals.send(PathReady {
            path: path.clone(),
            found: Found::Document {
                document,
                model: found,
            },
            is_model_settled: is_stable,
        });
    }

    /// Asks for a read, unless one is planned already.
    fn need(&mut self, path: &DocumentPath) {
        if !self.slots.get(path).is_some_and(PathSlot::is_reading) {
            self.news.needed.push(path.clone());
        }
    }

    fn next_id(&mut self) -> u64 {
        self.last_id += 1;
        self.last_id
    }

    /// Changes the state of a document. Every access that changes a slot goes through here, so that
    /// finished slots disappear and the contents that wait for the parser are counted.
    fn update<R>(
        &mut self,
        path: &DocumentPath,
        change: impl FnOnce(&mut PathSlot, Option<&PublishedDocument>, &ModelCache) -> R,
    ) -> R {
        let slot = self.slots.entry(path.clone()).or_default();
        if let Some(bytes) = slot.unparsed() {
            self.unparsed -= 1;
            self.unparsed_bytes -= bytes;
        }
        let published = self.catalog.get(path).map(Arc::as_ref);
        let result = change(slot, published, &self.models);
        if let Some(bytes) = slot.unparsed() {
            self.unparsed += 1;
            self.unparsed_bytes += bytes;
        }
        if slot.is_empty() {
            self.slots.remove(path);
        }
        result
    }

    /// Returns whether nothing is being parsed or recorded.
    #[cfg(test)]
    pub(crate) fn is_idle(&self) -> bool {
        self.slots.values().all(PathSlot::is_idle) && self.resubmitted.is_empty()
    }
}

#[cfg(test)]
#[path = "pipeline_tests.rs"]
mod tests;
