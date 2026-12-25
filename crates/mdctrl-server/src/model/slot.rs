//! Unfinished work on one document.
//!
//! A new content passes three steps. It is accepted as the target, it is parsed and becomes an
//! observation, and the observation is published when history has answered. Until the second step a
//! newer content replaces it without a trace. Afterwards it is always published, and what was read
//! since waits for its turn.

use std::sync::Arc;

use mdctrl_core::{DocumentState, ObservationSource};
use mdctrl_protocol::{DocumentFingerprint, Timestamp};
use mdctrl_render::DocModel;

use super::pool::ParsedDocument;
use super::request::ModelRequest;
use crate::assembly::Priority;
use crate::history::InputSeq;
use crate::workspace::{PublishedDocument, SourceBytes, UnreadableReason};

/// A document without a content that can be shown.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Gap {
    Unreadable(UnreadableReason),
    /// The state cannot be determined. Earlier content stays known.
    Unknown,
    Deleted,
}

impl Gap {
    pub(crate) fn state(self) -> DocumentState {
        match self {
            Self::Unreadable(_) => DocumentState::Unreadable,
            Self::Unknown => DocumentState::Unknown,
            Self::Deleted => DocumentState::Deleted,
        }
    }
}

/// What a read or a scan found out about a document.
#[derive(Clone, Debug)]
pub(crate) enum Observed {
    Content(SourceBytes),
    Gap(Gap),
}

/// Finding with its circumstances.
#[derive(Clone, Debug)]
pub(crate) struct Seen {
    pub observed: Observed,
    pub at: Timestamp,
    pub source: ObservationSource,
}

/// Difference to the observation before.
#[derive(Clone, Debug)]
pub(crate) enum Change {
    /// Another content, which gets a new revision.
    Content(SourceBytes, ParsedDocument),
    /// The last readable content is back. It keeps its revision and its metadata.
    Restored(SourceBytes, Option<Arc<DocModel>>),
    Gap(Gap),
}

/// Observation that is about to be made.
#[derive(Clone, Debug)]
pub(crate) struct Candidate {
    pub change: Change,
    pub at: Timestamp,
    pub source: ObservationSource,
}

/// Observation that history works on. It is never withdrawn.
pub(crate) struct Committing {
    pub seq: InputSeq,
    /// Document as it will be published.
    pub document: PublishedDocument,
    pub model: Option<Arc<DocModel>>,
}

enum Target {
    /// Content without a model.
    Unparsed {
        content: SourceBytes,
        at: Timestamp,
        source: ObservationSource,
    },
    /// Complete, but the observation before is not published yet.
    Ready(Candidate),
}

struct ParseRun {
    id: u64,
    fingerprint: DocumentFingerprint,
}

/// What has to be done next.
pub(crate) enum Step {
    /// Nothing, or wait for the work in progress.
    None,
    /// The published state was seen again.
    Touch(Seen),
    /// Start parsing under a new number and tell the slot with [`PathSlot::parse_started`].
    Parse(SourceBytes),
    /// Another content is being parsed. If the job can be taken back, call
    /// [`PathSlot::parse_cancelled`].
    Supersede { run_id: u64 },
    /// Make the observation and hand it back with [`PathSlot::commit`].
    Commit(Candidate),
    /// The published content was seen again, and its missing model is here.
    Loaded(Seen, ParsedDocument),
    /// There is no such document, and there was none before.
    Absent,
}

/// State of one document while something about it is unfinished.
#[derive(Default)]
pub(crate) struct PathSlot {
    /// Number of the last read that was planned. No other result counts.
    pending_read: Option<u64>,
    /// Last accepted finding, unless it equals the observation before.
    target: Option<Target>,
    running: Option<ParseRun>,
    committing: Option<Committing>,
    /// A request waits for the document.
    is_wanted: bool,
    /// The index waits for the model of the published content.
    request: Option<ModelRequest>,
    /// The document left the workspace while history was working on it.
    is_forgotten: bool,
}

impl PathSlot {
    /// Registers a read. The results of earlier ones do not count any more.
    pub(crate) fn begin_read(&mut self, generation: u64) {
        self.pending_read = Some(generation);
    }

    pub(crate) fn is_current(&self, generation: u64) -> bool {
        self.pending_read == Some(generation)
    }

    pub(crate) fn is_reading(&self) -> bool {
        self.pending_read.is_some()
    }

    /// Ends the read, whatever its result was, or gives it up.
    pub(crate) fn end_read(&mut self) {
        self.pending_read = None;
    }

    pub(crate) fn want(&mut self) {
        self.is_wanted = true;
    }

    /// Ends the wish of the requests. Returns whether there was one.
    pub(crate) fn take_wish(&mut self) -> bool {
        std::mem::take(&mut self.is_wanted)
    }

    pub(crate) fn is_wanted(&self) -> bool {
        self.is_wanted
    }

    /// Notes that the index waits for the model. An earlier request is given up.
    pub(crate) fn request(&mut self, request: ModelRequest) {
        self.request = Some(request);
    }

    pub(crate) fn requested(&self) -> Option<&DocumentFingerprint> {
        self.request.as_ref().map(|request| &request.fingerprint)
    }

    pub(crate) fn take_request(&mut self) -> Option<ModelRequest> {
        self.request.take()
    }

    /// Returns whether somebody needs the model of the document.
    fn needs_model(&self) -> bool {
        self.is_wanted || self.request.is_some()
    }

    pub(crate) fn priority(&self) -> Priority {
        if self.is_wanted {
            Priority::Interactive
        } else {
            Priority::Background
        }
    }

    /// Returns whether the published state is the last accepted one.
    pub(crate) fn is_stable(&self) -> bool {
        self.target.is_none() && self.committing.is_none()
    }

    /// Returns whether something will be published, unless it is replaced before.
    pub(crate) fn is_coming(&self) -> bool {
        self.target.is_some() || (self.committing.is_some() && !self.is_forgotten)
    }

    /// Returns whether history works on an observation.
    pub(crate) fn is_committing(&self) -> bool {
        self.committing.is_some()
    }

    /// Returns whether nothing is left that needs the slot.
    pub(crate) fn is_empty(&self) -> bool {
        self.is_stable() && self.running.is_none() && !self.is_reading() && !self.needs_model()
    }

    /// Returns whether no other part of the server works on the document.
    #[cfg(test)]
    pub(crate) fn is_idle(&self) -> bool {
        self.is_stable() && self.running.is_none()
    }

    /// Bytes of the content that waits for its model.
    pub(crate) fn unparsed(&self) -> Option<u64> {
        match &self.target {
            Some(Target::Unparsed { content, .. }) => Some(content.size.0),
            _ => None,
        }
    }

    /// Accepts a finding. `load` looks for a model that exists already.
    ///
    /// `is_recorded` tells that history knows the document from an earlier run, so that its absence
    /// is a deletion.
    pub(crate) fn accept(
        &mut self,
        seen: Seen,
        published: Option<&PublishedDocument>,
        is_recorded: bool,
        load: impl FnOnce(&DocumentFingerprint) -> Option<Arc<DocModel>>,
    ) -> Step {
        self.is_forgotten = false;
        self.target = None;
        let Seen {
            observed,
            at,
            source,
        } = seen;
        let base = self.committing.as_ref().map(|found| &found.document);
        let base = base.or(published);
        let state = base.map(|base| base.document.state());
        let content = match observed {
            Observed::Gap(Gap::Deleted) if base.is_none() && !is_recorded => return Step::Absent,
            Observed::Gap(gap) if state == Some(gap.state()) => {
                return self.touch(Seen {
                    observed,
                    at,
                    source,
                });
            }
            Observed::Gap(gap) => {
                let change = Change::Gap(gap);
                self.target = Some(Target::Ready(Candidate { change, at, source }));
                return self.next();
            }
            Observed::Content(content) => content,
        };
        let is_last_readable = base.is_some_and(|base| base.has_content(&content.fingerprint));
        let is_unchanged = is_last_readable && state == Some(DocumentState::Present);
        // A scan that sees the same content again is no use of the model.
        let model = if is_unchanged && !self.needs_model() {
            None
        } else {
            load(&content.fingerprint)
        };
        // The model of an observation in progress is at hand until it is published.
        let is_model_missing = self.needs_model()
            && model.is_none()
            && self.committing.is_none()
            && base.is_some_and(|base| base.parse.is_ok());
        self.target = if is_last_readable && !is_model_missing {
            if is_unchanged {
                return self.touch(Seen {
                    observed: Observed::Content(content),
                    at,
                    source,
                });
            }
            let change = Change::Restored(content, model);
            Some(Target::Ready(Candidate { change, at, source }))
        } else if let Some(model) = model {
            let parsed = ParsedDocument::new(content.fingerprint.clone(), Ok(model));
            let change = Change::Content(content, parsed);
            Some(Target::Ready(Candidate { change, at, source }))
        } else {
            Some(Target::Unparsed {
                content,
                at,
                source,
            })
        };
        self.next()
    }

    /// Notes that the newest observation still holds.
    fn touch(&mut self, seen: Seen) -> Step {
        match &mut self.committing {
            Some(committing) => {
                committing.document.touch(&seen);
                Step::None
            }
            None => Step::Touch(seen),
        }
    }

    pub(crate) fn parse_started(&mut self, run_id: u64, fingerprint: DocumentFingerprint) {
        self.running = Some(ParseRun {
            id: run_id,
            fingerprint,
        });
    }

    /// The job was taken back before it started.
    pub(crate) fn parse_cancelled(&mut self) -> Step {
        self.running = None;
        self.next()
    }

    /// Accepts the result of a job if it still belongs to the target.
    pub(crate) fn parse_finished(
        &mut self,
        run_id: u64,
        parsed: ParsedDocument,
        published: Option<&PublishedDocument>,
    ) -> Step {
        if self.running.as_ref().is_none_or(|run| run.id != run_id) {
            return Step::None;
        }
        self.running = None;
        let is_target = matches!(&self.target, Some(Target::Unparsed { content, .. })
            if content.fingerprint == parsed.fingerprint);
        if !is_target {
            return self.next();
        }
        let Some(Target::Unparsed {
            content,
            at,
            source,
        }) = self.target.take()
        else {
            return Step::None;
        };
        let base = self.committing.as_ref().map(|found| &found.document);
        let base = base.or(published);
        let change = match base.filter(|base| base.has_content(&parsed.fingerprint)) {
            // Parsed for its model only, so there is nothing to observe.
            Some(base) if base.document.state() == DocumentState::Present => {
                let observed = Observed::Content(content);
                let seen = Seen {
                    observed,
                    at,
                    source,
                };
                return Step::Loaded(seen, parsed);
            }
            Some(_) => Change::Restored(content, parsed.model.ok()),
            None => Change::Content(content, parsed),
        };
        self.target = Some(Target::Ready(Candidate { change, at, source }));
        self.next()
    }

    /// Hands the observation to history.
    pub(crate) fn commit(&mut self, committing: Committing) {
        self.committing = Some(committing);
    }

    /// Takes the observation that history has answered. `None` when it is not the current one.
    ///
    /// The second value tells whether the document is still a part of the workspace.
    pub(crate) fn take_committed(&mut self, seq: InputSeq) -> Option<(Committing, bool)> {
        let committing = self.committing.take_if(|found| found.seq == seq)?;
        Some((committing, !std::mem::take(&mut self.is_forgotten)))
    }

    /// Continues with the target, if there is one that can go on.
    pub(crate) fn next(&mut self) -> Step {
        let is_ready = |target: &mut Target| matches!(target, Target::Ready(_));
        if self.committing.is_none()
            && let Some(Target::Ready(candidate)) = self.target.take_if(is_ready)
        {
            return Step::Commit(candidate);
        }
        match (&self.target, &self.running) {
            (Some(Target::Unparsed { content, .. }), None) => Step::Parse(content.clone()),
            (Some(Target::Unparsed { content, .. }), Some(run))
                if run.fingerprint != content.fingerprint =>
            {
                Step::Supersede { run_id: run.id }
            }
            _ => Step::None,
        }
    }

    /// Drops everything that is not an observation yet, because the document does not belong to the
    /// workspace or its content comes from another directory.
    pub(crate) fn abandon(&mut self, is_forgotten: bool) {
        self.pending_read = None;
        self.target = None;
        self.is_forgotten = is_forgotten && self.committing.is_some();
    }
}
