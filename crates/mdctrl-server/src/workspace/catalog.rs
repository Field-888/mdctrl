//! Published documents and the list served to clients.
//!
//! The catalog changes with every observation. Clients see a copy that is replaced at most once
//! per merge window, so the pages of one listing always fit together.

use std::collections::BTreeMap;
use std::sync::Arc;

use mdctrl_core::{
    Document, DocumentMetadata, DocumentObservation, DocumentState, ErrorReport, HistoryNodeKind,
};
use mdctrl_protocol::domain::common::HistoryState;
use mdctrl_protocol::domain::document::DocumentChangedReason;
use mdctrl_protocol::domain::workspace::{
    ScanFailedRegion, ScanState, ScanSummary, WorkspaceScanUpdatedEvent,
};
use mdctrl_protocol::{
    CoverageReason, DocumentFingerprint, DocumentPath, DocumentRevision, DocumentVersion, Timestamp,
};

use super::read::UnreadableReason;
use super::scan::FileStamp;
use crate::dispatch::internal;
use crate::history::KnownPath;
use crate::logging::Log;
use crate::model::{Candidate, Change, Gap, Observed, ParseFailure, Seen};
use crate::util::Clock;

/// Last observation of a document.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct PublishedDocument {
    pub document: Document,
    /// Time of the observation that led to this state.
    pub changed_at: Timestamp,
    /// When the state was seen the last time.
    pub observed_at: Timestamp,
    /// File facts of the last successful read.
    pub stamp: Option<FileStamp>,
    pub unreadable: Option<UnreadableReason>,
    /// Whether the last readable content has a model.
    pub parse: Result<(), ParseFailure>,
    pub history: HistoryState,
    /// Last state other than `Unknown`, which history does not record.
    last_known: Option<DocumentState>,
}

impl PublishedDocument {
    /// Makes the observation that a change leads to, and the document as it will be published.
    ///
    /// Everything that clients see of a content comes from the same [`Candidate`].
    fn after(
        base: Option<&Self>,
        path: &DocumentPath,
        candidate: Candidate,
        next_revision: impl FnOnce() -> DocumentRevision,
    ) -> (DocumentObservation, Self) {
        let mut observation = DocumentObservation {
            path: path.clone(),
            state: DocumentState::Present,
            version: None,
            size: None,
            modified_at: None,
            metadata: None,
            observed_at: candidate.at.clone(),
            source: candidate.source,
        };
        let mut stamp = base.and_then(|base| base.stamp);
        let mut unreadable = None;
        let mut parse = base.map_or(Ok(()), |base| base.parse);
        let content = match candidate.change {
            Change::Content(content, parsed) => {
                let version = DocumentVersion {
                    fingerprint: parsed.fingerprint,
                    revision: next_revision(),
                };
                parse = parsed.model.map(|_| ());
                Some((content, Some(version), parsed.metadata))
            }
            Change::Restored(content, _) => {
                let document = base.map(|base| &base.document);
                let version = document.and_then(Document::version).cloned();
                let metadata = document.map(Document::metadata).cloned();
                Some((content, version, metadata.unwrap_or_default()))
            }
            Change::Gap(gap) => {
                observation.state = gap.state();
                if let Gap::Unreadable(reason) = gap {
                    unreadable = Some(reason);
                }
                None
            }
        };
        if let Some((content, version, metadata)) = content {
            observation.version = version;
            observation.size = Some(content.size);
            observation.modified_at = content.modified_at;
            observation.metadata = Some(metadata);
            stamp = Some(content.stamp);
        }
        let document = match base {
            Some(base) => {
                let mut document = base.document.clone();
                document.observe(&observation);
                document
            }
            None => Document::from_observation(&observation),
        };
        let last_known = match observation.state {
            DocumentState::Unknown => base.and_then(|base| base.last_known),
            state => Some(state),
        };
        let document = Self {
            document,
            changed_at: candidate.at.clone(),
            observed_at: candidate.at,
            stamp,
            unreadable,
            parse,
            history: HistoryState::Lagged,
            last_known,
        };
        (observation, document)
    }

    /// Notes that the same state was seen again. The file can have another time nevertheless.
    pub(crate) fn touch(&mut self, seen: &Seen) {
        self.observed_at = seen.at.clone();
        match &seen.observed {
            Observed::Content(content) => {
                self.stamp = Some(content.stamp);
                if self.document.modified_at() != content.modified_at.as_ref() {
                    let document = &self.document;
                    let observation = DocumentObservation {
                        path: document.path().clone(),
                        state: DocumentState::Present,
                        version: document.version().cloned(),
                        size: Some(content.size),
                        modified_at: content.modified_at.clone(),
                        metadata: Some(DocumentMetadata::clone(document.metadata())),
                        observed_at: seen.at.clone(),
                        source: seen.source,
                    };
                    self.document.observe(&observation);
                }
            }
            Observed::Gap(Gap::Unreadable(reason)) => self.unreadable = Some(*reason),
            Observed::Gap(_) => {}
        }
    }

    /// Returns whether history knows this state already. A gap has no content to compare.
    pub(crate) fn is_recorded(&self, known: &KnownPath) -> bool {
        let state = self.document.state();
        let fingerprint = known.fingerprint.as_ref();
        state == known.state
            && (state != DocumentState::Present
                || fingerprint.is_some_and(|fingerprint| self.has_content(fingerprint)))
    }

    /// Returns whether this was the last readable content.
    pub(crate) fn has_content(&self, fingerprint: &DocumentFingerprint) -> bool {
        let version = self.document.version();
        version.is_some_and(|version| version.fingerprint == *fingerprint)
    }

    /// Reason to tell subscribers about the document, if there is one.
    ///
    /// `recorded` is what history made of the observation. It decides only when this server has not
    /// seen the document before.
    pub(crate) fn reason(
        &self,
        base: Option<&Self>,
        recorded: Option<HistoryNodeKind>,
    ) -> Option<DocumentChangedReason> {
        let state = self.document.state();
        let Some(last) = base.and_then(|base| base.last_known) else {
            return recorded.map(|kind| match kind {
                HistoryNodeKind::Created => DocumentChangedReason::Created,
                HistoryNodeKind::Modified => DocumentChangedReason::Modified,
                HistoryNodeKind::Deleted => DocumentChangedReason::Deleted,
                HistoryNodeKind::Unreadable => DocumentChangedReason::Unreadable,
                HistoryNodeKind::Restored => DocumentChangedReason::Restored,
                HistoryNodeKind::Merged => DocumentChangedReason::Merged,
            });
        };
        match state {
            DocumentState::Unknown => None,
            DocumentState::Present if last != DocumentState::Present => {
                Some(DocumentChangedReason::Restored)
            }
            DocumentState::Present => {
                let version = self.document.version();
                let is_same = version
                    .zip(base)
                    .is_some_and(|(version, base)| base.has_content(&version.fingerprint));
                (!is_same).then_some(DocumentChangedReason::Modified)
            }
            state if state == last => None,
            DocumentState::Unreadable => Some(DocumentChangedReason::Unreadable),
            DocumentState::Deleted => Some(DocumentChangedReason::Deleted),
        }
    }
}

/// State of the scan as shown to clients.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct ScanProgress {
    pub state: ScanState,
    pub failed_regions: BTreeMap<DocumentPath, CoverageReason>,
    /// Number of documents that were counted without being read.
    pub counted: Option<u64>,
}

impl ScanProgress {
    fn summary(&self, documents: usize, updated_at: Timestamp) -> ScanSummary {
        let documents = u64::try_from(documents).unwrap_or(u64::MAX);
        let regions = self.failed_regions.iter();
        ScanSummary {
            state: self.state,
            complete: self.state == ScanState::Ready,
            documents: self.counted.unwrap_or(documents),
            failed_regions: regions
                .map(|(path, reason)| ScanFailedRegion {
                    path: path.clone(),
                    reason: *reason,
                })
                .collect(),
            updated_at,
        }
    }
}

/// Immutable copy that `document.list` serves.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Listing {
    /// Visible documents in byte order of their paths.
    pub documents: Vec<Arc<PublishedDocument>>,
    /// `updated_at` strictly increases within one server lifetime, so it identifies the listing.
    pub summary: ScanSummary,
}

type Documents = BTreeMap<DocumentPath, Arc<PublishedDocument>>;

/// Published state at one moment, for work on other threads.
#[derive(Clone, Debug)]
pub(crate) struct WorkspaceSnapshot {
    documents: Arc<Documents>,
    /// Result of the last scan.
    pub progress: Arc<ScanProgress>,
}

impl WorkspaceSnapshot {
    /// Returns a document that is not deleted.
    pub(crate) fn get(&self, path: &DocumentPath) -> Option<&Arc<PublishedDocument>> {
        self.documents.get(path).filter(|found| is_visible(found))
    }

    /// Documents that are not deleted, in byte order of their paths.
    pub(crate) fn documents(&self) -> impl Iterator<Item = &Arc<PublishedDocument>> {
        self.documents.values().filter(|found| is_visible(found))
    }

    /// All documents, including deleted ones.
    pub(crate) fn published(&self) -> impl Iterator<Item = &Arc<PublishedDocument>> {
        self.documents.values()
    }

    /// Returns whether the last scan has met every document.
    pub(crate) fn is_complete(&self) -> bool {
        self.progress.state == ScanState::Ready
    }
}

pub(crate) struct Catalog {
    /// Copied by the first change after a snapshot, as long as the snapshot is in use.
    documents: Arc<Documents>,
    progress: Arc<ScanProgress>,
    listing: Arc<Listing>,
    /// The listing could not be replaced, because no larger time exists. Kept until restart.
    is_exhausted: bool,
    is_changed: bool,
    last_revision: u64,
}

impl Catalog {
    pub(crate) fn new(clock: &dyn Clock) -> Self {
        let progress = ScanProgress {
            state: ScanState::Scanning,
            failed_regions: BTreeMap::new(),
            counted: None,
        };
        let listing = Listing {
            documents: Vec::new(),
            summary: progress.summary(0, clock.now()),
        };
        Self {
            documents: Arc::default(),
            progress: Arc::new(progress),
            listing: Arc::new(listing),
            is_exhausted: false,
            is_changed: false,
            last_revision: 0,
        }
    }

    /// Current state of a document, including deleted ones.
    pub(crate) fn get(&self, path: &DocumentPath) -> Option<&Arc<PublishedDocument>> {
        self.documents.get(path)
    }

    /// Returns whether a document is known and not deleted.
    pub(crate) fn has(&self, path: &DocumentPath) -> bool {
        self.documents.get(path).is_some_and(is_visible)
    }

    pub(crate) fn snapshot(&self) -> WorkspaceSnapshot {
        WorkspaceSnapshot {
            documents: Arc::clone(&self.documents),
            progress: Arc::clone(&self.progress),
        }
    }

    /// Paths of all documents that are not deleted.
    pub(crate) fn existing(&self) -> impl Iterator<Item = &DocumentPath> {
        self.documents
            .iter()
            .filter(|(_, published)| is_visible(published))
            .map(|(path, _)| path)
    }

    /// Returns whether a document exists for which `is_below` holds. Those follow the directory in
    /// the order of the paths, except for names that continue its own.
    pub(crate) fn has_below(
        &self,
        directory: &DocumentPath,
        is_below: impl Fn(&DocumentPath) -> bool,
    ) -> bool {
        let following = self.documents.range(directory.clone()..);
        let mut following =
            following.take_while(|(path, _)| path.as_str().starts_with(directory.as_str()));
        following.any(|(path, published)| is_visible(published) && is_below(path))
    }

    /// Returns whether the listing no longer shows the current state.
    pub(crate) fn is_changed(&self) -> bool {
        self.is_changed
    }

    /// Makes an observation and the document that it leads to. Nothing is published yet.
    ///
    /// A new content gets the next revision, which is never used twice in one server lifetime.
    pub(crate) fn prepare(
        &mut self,
        path: &DocumentPath,
        candidate: Candidate,
    ) -> (DocumentObservation, PublishedDocument) {
        let base = self.documents.get(path).map(Arc::as_ref);
        PublishedDocument::after(base, path, candidate, || {
            self.last_revision += 1;
            DocumentRevision(self.last_revision)
        })
    }

    /// Replaces what clients see of a document.
    pub(crate) fn publish(&mut self, published: PublishedDocument) -> Arc<PublishedDocument> {
        let published = Arc::new(published);
        let path = published.document.path().clone();
        let previous = self.documents.get(&path);
        self.is_changed |= previous.map(|found| &found.document) != Some(&published.document);
        Arc::make_mut(&mut self.documents).insert(path, Arc::clone(&published));
        published
    }

    /// Notes that the published state was seen again.
    pub(crate) fn touch(&mut self, path: &DocumentPath, seen: &Seen) {
        if let Some(found) = self.documents.get(path) {
            let mut published = PublishedDocument::clone(found);
            published.touch(seen);
            self.publish(published);
        }
    }

    /// Notes whether the last readable content has a model.
    pub(crate) fn set_parse(&mut self, path: &DocumentPath, parse: Result<(), ParseFailure>) {
        if let Some(found) = Arc::make_mut(&mut self.documents).get_mut(path) {
            Arc::make_mut(found).parse = parse;
        }
    }

    /// Notes whether the last observation of a document is recorded.
    pub(crate) fn set_history(&mut self, path: &DocumentPath, history: HistoryState) {
        if let Some(found) = Arc::make_mut(&mut self.documents).get_mut(path) {
            Arc::make_mut(found).history = history;
        }
    }

    /// All documents, including deleted ones.
    pub(crate) fn paths(&self) -> impl Iterator<Item = &DocumentPath> {
        self.documents.keys()
    }

    /// Forgets a document that exists but is no longer part of the workspace.
    pub(crate) fn remove(&mut self, path: &DocumentPath) {
        if let Some(removed) = Arc::make_mut(&mut self.documents).remove(path) {
            self.is_changed |= is_visible(&removed);
        }
    }

    pub(crate) fn set_progress(&mut self, progress: ScanProgress) {
        self.is_changed |= *self.progress != progress;
        self.progress = Arc::new(progress);
    }

    /// Listing for clients. Fails when the versions of this run are used up.
    pub(crate) fn listing(&self) -> Result<Arc<Listing>, ErrorReport> {
        if self.is_exhausted {
            return Err(internal("no later timestamp is left for the document list"));
        }
        Ok(Arc::clone(&self.listing))
    }

    /// Current summary, also when the listing cannot be replaced any more.
    pub(crate) fn summary(&self) -> &ScanSummary {
        &self.listing.summary
    }

    /// Replaces the listing at the end of a merge window.
    ///
    /// Returns an event when a client has to read the list again. A change of a single document,
    /// such as its size, is part of the new listing but not worth an event.
    pub(crate) fn refresh(
        &mut self,
        clock: &dyn Clock,
        log: &Log,
    ) -> Option<WorkspaceScanUpdatedEvent> {
        if !std::mem::take(&mut self.is_changed) || self.is_exhausted {
            return None;
        }
        let Some(updated_at) = next_update(clock, &self.listing.summary.updated_at) else {
            log.error("the document list cannot be updated any more: no later timestamp is left");
            self.is_exhausted = true;
            return None;
        };
        let visible = self.documents.values().filter(|found| is_visible(found));
        let documents: Vec<_> = visible.cloned().collect();
        let summary = self.progress.summary(documents.len(), updated_at);
        let next = Arc::new(Listing { documents, summary });
        let previous = std::mem::replace(&mut self.listing, next);
        let has_news = {
            let (old, new) = (&previous.summary, &self.listing.summary);
            (old.state, &old.failed_regions) != (new.state, &new.failed_regions)
                || !members(&previous).eq(members(&self.listing))
        };
        has_news.then(|| WorkspaceScanUpdatedEvent {
            complete: self.listing.summary.complete,
            documents: self.listing.summary.documents,
            failed_regions: self.listing.summary.failed_regions.clone(),
            updated_at: self.listing.summary.updated_at.clone(),
        })
    }
}

fn is_visible(published: &Arc<PublishedDocument>) -> bool {
    published.document.state() != DocumentState::Deleted
}

/// What makes clients read the list again: the paths, and which of them have an unknown state.
fn members(listing: &Listing) -> impl Iterator<Item = (&DocumentPath, bool)> {
    listing.documents.iter().map(|published| {
        let document = &published.document;
        (document.path(), document.state() == DocumentState::Unknown)
    })
}

/// Time of the next listing: the current time, or one millisecond after the last listing when the
/// clock did not advance. `None` when the last time was the largest one.
fn next_update(clock: &dyn Clock, last: &Timestamp) -> Option<Timestamp> {
    let earliest = last.unix_millis().ok()?.checked_add(1)?;
    let now = clock.now().unix_millis().ok()?;
    // The range is checked by the constructor, first for the smallest allowed value.
    Timestamp::from_unix_millis(earliest).ok()?;
    Timestamp::from_unix_millis(now.max(earliest)).ok()
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use mdctrl_core::ObservationSource;
    use mdctrl_protocol::ByteSize;

    use super::*;
    use crate::model::ParsedDocument;
    use crate::util::ManualClock;
    use crate::workspace::testing::source;

    fn path(text: &str) -> DocumentPath {
        DocumentPath::new(text).unwrap()
    }

    fn publish(catalog: &mut Catalog, name: &str, change: Change) {
        let candidate = Candidate {
            change,
            at: Timestamp::from_unix_millis(5).unwrap(),
            source: ObservationSource::InitialScan,
        };
        let (_, published) = catalog.prepare(&path(name), candidate);
        catalog.publish(published);
    }

    fn content(text: &str) -> Change {
        let source = source(text);
        let parsed = ParsedDocument::new(source.fingerprint.clone(), Err(ParseFailure::Limit));
        Change::Content(source, parsed)
    }

    fn unknown() -> Change {
        Change::Gap(Gap::Unknown)
    }

    fn millis(catalog: &Catalog) -> i64 {
        catalog.summary().updated_at.unix_millis().unwrap()
    }

    #[test]
    fn gaps_keep_what_is_known_about_the_content() {
        let mut catalog = Catalog::new(&ManualClock::new(0));
        publish(&mut catalog, "a.md", content("one"));
        for gap in [
            Gap::Unknown,
            Gap::Unreadable(UnreadableReason::SizeLimit),
            Gap::Deleted,
        ] {
            publish(&mut catalog, "a.md", Change::Gap(gap));
            let published = catalog.get(&path("a.md")).unwrap();
            let document = &published.document;
            assert_eq!(document.state(), gap.state());
            assert_eq!(document.size(), Some(ByteSize(3)));
            assert_eq!(document.version().unwrap().revision.0, 1);
            assert_eq!(published.parse, Err(ParseFailure::Limit));
            assert!(published.stamp.is_some());
        }
    }

    #[test]
    fn listings_have_strictly_increasing_times() {
        let clock = ManualClock::new(1_000);
        let mut catalog = Catalog::new(&clock);
        let mut times = vec![millis(&catalog)];
        for round in 0..3 {
            publish(&mut catalog, &format!("{round}.md"), unknown());
            catalog.refresh(&clock, &Log::default()).unwrap();
            times.push(millis(&catalog));
        }
        clock.set_wall(-3_600_000);
        publish(&mut catalog, "back.md", unknown());
        catalog.refresh(&clock, &Log::default()).unwrap();
        times.push(millis(&catalog));
        clock.set_wall(5_000);
        publish(&mut catalog, "forward.md", unknown());
        catalog.refresh(&clock, &Log::default()).unwrap();
        times.push(millis(&catalog));
        assert_eq!(times, [1_000, 1_001, 1_002, 1_003, 1_004, 5_000]);
        assert!(catalog.refresh(&clock, &Log::default()).is_none());
        assert_eq!(millis(&catalog), 5_000);
    }

    #[test]
    fn events_follow_the_paths_and_the_coverage_only() {
        let clock = ManualClock::new(0);
        let mut catalog = Catalog::new(&clock);
        let refresh = |catalog: &mut Catalog| {
            clock.advance(Duration::from_millis(250));
            let event = catalog.refresh(&clock, &Log::default());
            if let Some(event) = &event {
                assert_eq!(event.updated_at, catalog.summary().updated_at);
            }
            event.map(|event| event.documents)
        };
        publish(&mut catalog, "a.md", content("one"));
        assert_eq!(refresh(&mut catalog), Some(1));

        // Another content changes the listing without an event.
        let before = catalog.listing().unwrap();
        publish(&mut catalog, "a.md", content("three"));
        assert_eq!(refresh(&mut catalog), None);
        let after = catalog.listing().unwrap();
        assert!(after.summary.updated_at.as_str() > before.summary.updated_at.as_str());
        assert_eq!(after.documents[0].document.size(), Some(ByteSize(5)));

        publish(&mut catalog, "a.md", unknown());
        assert_eq!(refresh(&mut catalog), Some(1));
        publish(
            &mut catalog,
            "a.md",
            Change::Gap(Gap::Unreadable(UnreadableReason::InvalidUtf8)),
        );
        assert_eq!(refresh(&mut catalog), Some(1));

        // A rename keeps the number of documents.
        publish(&mut catalog, "a.md", Change::Gap(Gap::Deleted));
        publish(&mut catalog, "b.md", content("three"));
        assert_eq!(refresh(&mut catalog), Some(1));

        // Nothing is left of a document that came and went.
        publish(&mut catalog, "c.md", unknown());
        catalog.remove(&path("c.md"));
        assert_eq!(refresh(&mut catalog), None);

        let failed_regions = [(path("x"), CoverageReason::ReadFailed)].into();
        catalog.set_progress(ScanProgress {
            state: ScanState::Incomplete,
            failed_regions,
            counted: None,
        });
        assert_eq!(refresh(&mut catalog), Some(1));
        assert!(!catalog.summary().complete);
    }

    #[test]
    fn the_last_timestamp_is_used_once() {
        const LAST: i64 = 253_402_300_799_999;
        let clock = ManualClock::new(LAST - 1);
        let (log, messages) = Log::recording();
        let mut catalog = Catalog::new(&clock);
        publish(&mut catalog, "a.md", unknown());
        assert!(catalog.refresh(&clock, &log).is_some());
        assert_eq!(millis(&catalog), LAST);
        let listing = catalog.listing().unwrap();
        for name in ["b.md", "c.md"] {
            publish(&mut catalog, name, unknown());
            assert!(catalog.refresh(&clock, &log).is_none());
            let report = catalog.listing().unwrap_err();
            assert_eq!(report.primary().code().as_ref(), "internal");
        }
        assert_eq!(listing.documents.len(), 1);
        assert!(catalog.get(&path("c.md")).is_some());
        assert_eq!(messages.lock().unwrap().len(), 1);
    }
}
