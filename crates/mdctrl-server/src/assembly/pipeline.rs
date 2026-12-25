//! The only way from a finding about a document to what clients see.
//!
//! Runs on the dispatcher thread and connects reading, parsing, history and publication. The rules
//! for one document are in [`PathSlot`].

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use mdctrl_core::{BusEvent, DocumentState, ErrorReport, EventTopic};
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
    Recorder,
};
use crate::model::{
    Candidate, Change, Committing, ModelCache, ParseDone, ParseJob, ParsePool, PathSlot, Seen,
    Step, model_key,
};
use crate::workspace::{Catalog, PublishedDocument};

/// Background reads pause while this many contents wait for the parser.
const MAX_UNPARSED: usize = 64;
const MAX_UNPARSED_BYTES: u64 = 64 * 1024 * 1024;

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
        let catalog = Catalog::new(host.clock.as_ref());
        let mut known = Vec::new();
        let history: Option<Box<dyn Recorder>> = match context.history.take() {
            Some((place, mut database)) => {
                if let HistoryDatabase::Ready { known: found, .. } = &mut database {
                    known = std::mem::take(found);
                }
                Some(Box::new(HistoryHandle::start(context, place, database)?))
            }
            None => None,
        };
        let signals = context.links.signals.clone();
        Self::new(catalog, parsers, history, known, signals)
    }

    fn new(
        catalog: Catalog,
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
            catalog,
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

    /// Accepts the late answer of history.
    pub(crate) fn history_finished(&mut self, ack: &HistoryAck) {
        let step = self.publish(&ack.path, ack.seq, &ack.result);
        self.follow(&ack.path, step);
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
        self.update(path, |slot, _, _| slot.abandon(true));
        self.catalog.remove(path);
        self.settle_without_document(path, found);
    }

    /// Answers the requests for a path without a document.
    pub(crate) fn settle_without_document(&mut self, path: &DocumentPath, found: Found) {
        self.news.settled.push(path.clone());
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
        self.last_input.0 += 1;
        let seq = self.last_input;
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
        result.map(|result| (seq, result))
    }

    /// Shows an observation to clients. All of them see version, metadata and model at once.
    fn publish(&mut self, path: &DocumentPath, seq: InputSeq, result: &HistoryResult) -> Step {
        let committed = self.update(path, |slot, _, _| slot.take_committed(seq));
        let Some((committing, is_member)) = committed else {
            return Step::None;
        };
        if is_member {
            let mut document = committing.document;
            let mut recorded = None;
            if let HistoryResult::Committed(change) = result {
                document.history = HistoryState::Synced;
                recorded = change.as_ref().map(|change| change.kind);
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
        self.slots.values().all(PathSlot::is_idle)
    }
}

#[cfg(test)]
#[path = "pipeline_tests.rs"]
mod tests;
