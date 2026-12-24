//! Published documents and the list served to clients.
//!
//! The catalog changes with every observation. Clients see a copy that is replaced at most once
//! per merge window, so the pages of one listing always fit together.

use std::collections::BTreeMap;
use std::sync::Arc;

use mdctrl_core::{Document, DocumentObservation, DocumentState, ErrorReport, ObservationSource};
use mdctrl_protocol::domain::workspace::{
    ScanFailedRegion, ScanState, ScanSummary, WorkspaceScanUpdatedEvent,
};
use mdctrl_protocol::{CoverageReason, DocumentPath, DocumentRevision, DocumentVersion, Timestamp};

use super::read::{SourceBytes, UnreadableReason};
use super::scan::FileStamp;
use crate::dispatch::internal;
use crate::logging::Log;
use crate::util::Clock;

/// Last observation of a document.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct PublishedDocument {
    pub document: Document,
    pub observed_at: Timestamp,
    /// File facts of the last successful read.
    pub stamp: Option<FileStamp>,
    pub unreadable: Option<UnreadableReason>,
}

/// New state of a document.
pub(crate) enum Observed {
    Present(SourceBytes),
    Unreadable(UnreadableReason),
    /// The state cannot be determined. Earlier content stays known.
    Unknown,
    Deleted,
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

pub(crate) struct Catalog {
    documents: BTreeMap<DocumentPath, Arc<PublishedDocument>>,
    progress: ScanProgress,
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
            documents: BTreeMap::new(),
            progress,
            listing: Arc::new(listing),
            is_exhausted: false,
            is_changed: false,
            last_revision: 0,
        }
    }

    /// Current state of a document, including deleted ones.
    pub(crate) fn get(&self, path: &DocumentPath) -> Option<&PublishedDocument> {
        self.documents.get(path).map(Arc::as_ref)
    }

    /// Returns whether a document is known and not deleted.
    pub(crate) fn has(&self, path: &DocumentPath) -> bool {
        self.documents.get(path).is_some_and(is_visible)
    }

    /// Paths of all documents that are not deleted.
    pub(crate) fn existing(&self) -> impl Iterator<Item = &DocumentPath> {
        self.documents
            .iter()
            .filter(|(_, published)| is_visible(published))
            .map(|(path, _)| path)
    }

    /// Returns whether the listing no longer shows the current state.
    pub(crate) fn is_changed(&self) -> bool {
        self.is_changed
    }

    /// Records an observation.
    ///
    /// Until SV-05 adds parsing an observation has no metadata, so documents have no title, tags
    /// or life cycle.
    pub(crate) fn publish(
        &mut self,
        path: &DocumentPath,
        observed: Observed,
        observed_at: Timestamp,
        source: ObservationSource,
    ) {
        let previous = self.documents.get(path);
        let mut observation = DocumentObservation {
            path: path.clone(),
            state: DocumentState::Unknown,
            version: None,
            size: None,
            modified_at: None,
            metadata: None,
            observed_at: observed_at.clone(),
            source,
        };
        let mut stamp = previous.and_then(|published| published.stamp);
        let mut unreadable = None;
        match observed {
            Observed::Present(bytes) => {
                let known = previous
                    .and_then(|published| published.document.version())
                    .filter(|version| version.fingerprint == bytes.fingerprint);
                let version = known.cloned().unwrap_or_else(|| {
                    self.last_revision += 1;
                    DocumentVersion {
                        fingerprint: bytes.fingerprint,
                        revision: DocumentRevision(self.last_revision),
                    }
                });
                observation.state = DocumentState::Present;
                observation.version = Some(version);
                observation.size = Some(bytes.size);
                observation.modified_at = bytes.modified_at;
                stamp = Some(bytes.stamp);
            }
            Observed::Unreadable(reason) => {
                observation.state = DocumentState::Unreadable;
                unreadable = Some(reason);
            }
            Observed::Unknown => {}
            Observed::Deleted => observation.state = DocumentState::Deleted,
        }
        let previous = self
            .documents
            .get(path)
            .map(|published| &published.document);
        let document = match previous {
            Some(previous) => {
                let mut document = previous.clone();
                document.observe(&observation);
                document
            }
            None => Document::from_observation(&observation),
        };
        self.is_changed |= previous != Some(&document);
        let published = PublishedDocument {
            document,
            observed_at,
            stamp,
            unreadable,
        };
        self.documents.insert(path.clone(), Arc::new(published));
    }

    /// Forgets a document that exists but is no longer part of the workspace.
    pub(crate) fn remove(&mut self, path: &DocumentPath) {
        if let Some(removed) = self.documents.remove(path) {
            self.is_changed |= is_visible(&removed);
        }
    }

    pub(crate) fn set_progress(&mut self, progress: ScanProgress) {
        self.is_changed |= self.progress != progress;
        self.progress = progress;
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

    use mdctrl_protocol::{ByteSize, DocumentFingerprint};

    use super::*;
    use crate::util::{ManualClock, fingerprint};

    fn path(text: &str) -> DocumentPath {
        DocumentPath::new(text).unwrap()
    }

    fn source(text: &str) -> SourceBytes {
        SourceBytes {
            text: text.into(),
            fingerprint: DocumentFingerprint::new(fingerprint(text.as_bytes())).unwrap(),
            size: ByteSize(text.len() as u64),
            modified_at: None,
            stamp: FileStamp {
                size: text.len() as u64,
                modified: None,
                identity: None,
            },
        }
    }

    fn publish(catalog: &mut Catalog, name: &str, observed: Observed) {
        let at = Timestamp::from_unix_millis(5).unwrap();
        catalog.publish(&path(name), observed, at, ObservationSource::InitialScan);
    }

    fn millis(catalog: &Catalog) -> i64 {
        catalog.summary().updated_at.unix_millis().unwrap()
    }

    #[test]
    fn revisions_count_contents_and_survive_gaps() {
        let mut catalog = Catalog::new(&ManualClock::new(0));
        let revision = |catalog: &Catalog, name: &str| {
            let document = &catalog.get(&path(name)).unwrap().document;
            document.version().unwrap().revision.0
        };
        publish(&mut catalog, "a.md", Observed::Present(source("one")));
        publish(&mut catalog, "b.md", Observed::Present(source("one")));
        publish(&mut catalog, "a.md", Observed::Present(source("one")));
        assert_eq!(
            (revision(&catalog, "a.md"), revision(&catalog, "b.md")),
            (1, 2)
        );
        for gap in [
            Observed::Unknown,
            Observed::Unreadable(UnreadableReason::SizeLimit),
            Observed::Deleted,
        ] {
            publish(&mut catalog, "a.md", gap);
            let document = &catalog.get(&path("a.md")).unwrap().document;
            assert_eq!(document.size(), Some(ByteSize(3)));
            assert_eq!(revision(&catalog, "a.md"), 1);
        }
        publish(&mut catalog, "a.md", Observed::Present(source("two")));
        assert_eq!(revision(&catalog, "a.md"), 3);
    }

    #[test]
    fn listings_have_strictly_increasing_times() {
        let clock = ManualClock::new(1_000);
        let mut catalog = Catalog::new(&clock);
        let mut times = vec![millis(&catalog)];
        for round in 0..3 {
            publish(&mut catalog, &format!("{round}.md"), Observed::Unknown);
            catalog.refresh(&clock, &Log::default()).unwrap();
            times.push(millis(&catalog));
        }
        clock.set_wall(-3_600_000);
        publish(&mut catalog, "back.md", Observed::Unknown);
        catalog.refresh(&clock, &Log::default()).unwrap();
        times.push(millis(&catalog));
        clock.set_wall(5_000);
        publish(&mut catalog, "forward.md", Observed::Unknown);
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
        publish(&mut catalog, "a.md", Observed::Present(source("one")));
        assert_eq!(refresh(&mut catalog), Some(1));

        // Another content changes the listing without an event.
        let before = catalog.listing().unwrap();
        publish(&mut catalog, "a.md", Observed::Present(source("three")));
        assert_eq!(refresh(&mut catalog), None);
        let after = catalog.listing().unwrap();
        assert!(after.summary.updated_at.as_str() > before.summary.updated_at.as_str());
        assert_eq!(after.documents[0].document.size(), Some(ByteSize(5)));

        publish(&mut catalog, "a.md", Observed::Unknown);
        assert_eq!(refresh(&mut catalog), Some(1));
        publish(
            &mut catalog,
            "a.md",
            Observed::Unreadable(UnreadableReason::InvalidUtf8),
        );
        assert_eq!(refresh(&mut catalog), Some(1));

        // A rename keeps the number of documents.
        publish(&mut catalog, "a.md", Observed::Deleted);
        publish(&mut catalog, "b.md", Observed::Present(source("three")));
        assert_eq!(refresh(&mut catalog), Some(1));

        // Nothing is left of a document that came and went.
        publish(&mut catalog, "c.md", Observed::Unknown);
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
        publish(&mut catalog, "a.md", Observed::Unknown);
        assert!(catalog.refresh(&clock, &log).is_some());
        assert_eq!(millis(&catalog), LAST);
        let listing = catalog.listing().unwrap();
        for name in ["b.md", "c.md"] {
            publish(&mut catalog, name, Observed::Unknown);
            assert!(catalog.refresh(&clock, &log).is_none());
            let report = catalog.listing().unwrap_err();
            assert_eq!(report.primary().code().as_ref(), "internal");
        }
        assert_eq!(listing.documents.len(), 1);
        assert!(catalog.get(&path("c.md")).is_some());
        assert_eq!(messages.lock().unwrap().len(), 1);
    }
}
