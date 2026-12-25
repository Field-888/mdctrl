//! What is left to do until the index matches the workspace.
//!
//! The dispatcher numbers every change. The newest number of each path is kept until a list of the
//! whole workspace contains it, so nothing old replaces something new. A path leaves the backlog
//! only when the database shows that it matches.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use mdctrl_protocol::{CoverageReason, DocumentFingerprint, DocumentPath};

use super::target::{DocumentRow, IndexTarget, PathVerdict, judge, target_of, target_of_unlisted};
use crate::workspace::{WorkspaceHandle, WorkspaceSnapshot};

/// The workspace at one moment.
pub(super) struct Cut {
    /// Number of the moment. Changes up to it are contained.
    pub through: u64,
    pub snapshot: WorkspaceSnapshot,
    /// Access to the files that links lead to.
    pub workspace: Arc<WorkspaceHandle>,
}

/// What the database says about its coverage and its documents.
#[derive(Default)]
pub(super) struct Stored {
    pub rows: BTreeMap<DocumentPath, DocumentRow>,
    pub gaps: BTreeMap<DocumentPath, CoverageReason>,
    pub is_covered: bool,
}

/// Regions that are not indexed and that are no documents.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub(super) struct Regions {
    pub failed: BTreeMap<DocumentPath, CoverageReason>,
    /// The scan has met every document.
    pub is_covered: bool,
}

struct Entry {
    target: IndexTarget,
    /// Of the last comparison with the database, if there was one for this target.
    verdict: PathVerdict,
    /// The content was gone when its model was requested. Only a change or a pause helps.
    is_blocked: bool,
}

#[derive(Default)]
pub(super) struct Backlog {
    /// Newest number that has arrived.
    seen: u64,
    /// Number of the last list.
    through: u64,
    /// Newest change of each path after that, also when nothing is left to do for it.
    latest: BTreeMap<DocumentPath, (u64, IndexTarget)>,
    entries: BTreeMap<DocumentPath, Entry>,
    /// Entries that were not compared with the database yet.
    unjudged: BTreeSet<DocumentPath>,
    /// Contents whose texts cannot be found. Another attempt would not find them either.
    failed: BTreeMap<DocumentPath, DocumentFingerprint>,
    /// Files that have appeared or disappeared for the links to them.
    files: BTreeSet<DocumentPath>,
    /// Set when the database has others.
    regions: Option<Regions>,
}

impl Backlog {
    pub(super) fn seen(&self) -> u64 {
        self.seen
    }

    /// Notes a change, unless something newer is known.
    pub(super) fn change(&mut self, number: u64, path: DocumentPath, target: IndexTarget) {
        self.seen = self.seen.max(number);
        let newest = self.latest.get(&path).map(|(number, _)| *number);
        if number <= newest.unwrap_or(self.through) {
            return;
        }
        self.latest.insert(path.clone(), (number, target.clone()));
        self.put(path, target);
    }

    fn put(&mut self, path: DocumentPath, target: IndexTarget) {
        let target = self.attainable(&path, target);
        let entry = Entry {
            target,
            verdict: PathVerdict::Apply,
            is_blocked: false,
        };
        self.unjudged.insert(path.clone());
        self.entries.insert(path, entry);
    }

    /// A content that has failed before counts as not available until it changes.
    fn attainable(&mut self, path: &DocumentPath, target: IndexTarget) -> IndexTarget {
        match (&target, self.failed.get(path)) {
            (IndexTarget::Readable(fingerprint), Some(failed)) if fingerprint == failed => {
                IndexTarget::Unavailable(CoverageReason::ReadFailed)
            }
            (_, Some(_)) => {
                self.failed.remove(path);
                target
            }
            (_, None) => target,
        }
    }

    /// Compares the whole workspace with the database. An older list than the last one says
    /// nothing.
    pub(super) fn compare(&mut self, cut: &Cut, stored: &Stored) {
        self.seen = self.seen.max(cut.through);
        if cut.through <= self.through {
            return;
        }
        self.through = cut.through;
        self.latest.retain(|_, (number, _)| *number > cut.through);
        let progress = cut.snapshot.progress.as_ref();
        let unlisted = stored.rows.keys();
        let unlisted = unlisted.map(|path| (path.clone(), target_of_unlisted(path, progress)));
        let mut targets: BTreeMap<_, _> = unlisted.collect();
        // Deleted ones are gone, even when their directory cannot be examined any more.
        for published in cut.snapshot.published() {
            let path = published.document.path().clone();
            targets.insert(path, target_of(published, progress));
        }
        for (path, (_, target)) in &self.latest {
            targets.insert(path.clone(), target.clone());
        }

        let is_document = |path: &DocumentPath| {
            (targets.get(path)).is_some_and(|target| *target != IndexTarget::Removed)
        };
        let failed = progress.failed_regions.iter();
        let failed = failed.filter(|(path, _)| !is_document(path));
        let regions = Regions {
            failed: failed
                .map(|(path, reason)| (path.clone(), *reason))
                .collect(),
            is_covered: cut.snapshot.is_complete(),
        };
        let gaps = stored.gaps.iter();
        let gaps = gaps.filter(|(path, _)| !stored.rows.contains_key(*path));
        let is_same = stored.is_covered == regions.is_covered && gaps.eq(regions.failed.iter());
        self.regions = (!is_same).then_some(regions);

        self.entries.clear();
        self.unjudged.clear();
        self.failed.retain(|path, _| targets.contains_key(path));
        for (path, target) in targets {
            let target = self.attainable(&path, target);
            let gap = stored.gaps.get(&path).copied();
            let verdict = match (&target, stored.rows.get(&path)) {
                // Such a gap belongs to the regions, which were compared above.
                (IndexTarget::Removed, None) => PathVerdict::Settled,
                (target, row) => judge(target, row, gap),
            };
            if verdict != PathVerdict::Settled {
                let entry = Entry {
                    target,
                    verdict,
                    is_blocked: false,
                };
                self.entries.insert(path, entry);
            }
        }
    }

    /// Compares the paths that have changed with the database, which `read` looks at.
    pub(super) fn judge<E>(
        &mut self,
        mut read: impl FnMut(&DocumentPath) -> Result<(Option<DocumentRow>, Option<CoverageReason>), E>,
    ) -> Result<(), E> {
        while let Some(path) = self.unjudged.first().cloned() {
            if let Some(entry) = self.entries.get_mut(&path) {
                let (row, gap) = read(&path)?;
                entry.verdict = judge(&entry.target, row.as_ref(), gap);
                if entry.verdict == PathVerdict::Settled {
                    self.entries.remove(&path);
                }
            }
            self.unjudged.remove(&path);
        }
        Ok(())
    }

    /// Paths that something can be done for, at most `limit`, and only those of `scope`.
    pub(super) fn next(
        &self,
        scope: Option<&BTreeSet<DocumentPath>>,
        limit: usize,
    ) -> Vec<(DocumentPath, IndexTarget, PathVerdict)> {
        let possible = self.possible(scope).take(limit);
        possible
            .map(|(path, entry)| (path.clone(), entry.target.clone(), entry.verdict))
            .collect()
    }

    /// Number of these paths.
    pub(super) fn count(&self, scope: Option<&BTreeSet<DocumentPath>>) -> usize {
        self.possible(scope).count()
    }

    fn possible<'a>(
        &'a self,
        scope: Option<&'a BTreeSet<DocumentPath>>,
    ) -> impl Iterator<Item = (&'a DocumentPath, &'a Entry)> {
        self.entries.iter().filter(move |(path, entry)| {
            !entry.is_blocked && scope.is_none_or(|scope| scope.contains(*path))
        })
    }

    /// Every path that is left.
    pub(super) fn paths(&self) -> BTreeSet<DocumentPath> {
        self.entries.keys().cloned().collect()
    }

    pub(super) fn is_wanted(&self, path: &DocumentPath, target: &IndexTarget) -> bool {
        (self.entries.get(path)).is_some_and(|entry| entry.target == *target)
    }

    /// Notes that a content was gone when somebody asked for it.
    pub(super) fn block(&mut self, path: &DocumentPath, target: &IndexTarget) {
        let entry = self.entries.get_mut(path);
        if let Some(entry) = entry.filter(|entry| entry.target == *target) {
            entry.is_blocked = true;
        }
    }

    pub(super) fn unblock(&mut self) {
        for entry in self.entries.values_mut() {
            entry.is_blocked = false;
        }
    }

    pub(super) fn is_blocked(&self) -> bool {
        self.entries.values().any(|entry| entry.is_blocked)
    }

    /// Notes that no texts can be taken out of a content that is left to do.
    pub(super) fn fail(&mut self, path: &DocumentPath, fingerprint: DocumentFingerprint) {
        let target = IndexTarget::Readable(fingerprint.clone());
        if self.is_wanted(path, &target) {
            self.remember_failure(path, fingerprint);
            self.put(path.clone(), target);
        }
    }

    /// Same for a content that is not in the backlog.
    pub(super) fn remember_failure(&mut self, path: &DocumentPath, failed: DocumentFingerprint) {
        self.failed.insert(path.clone(), failed);
    }

    /// Notes that something was written for a path. It is compared again, because another change may
    /// have arrived since.
    pub(super) fn written(&mut self, path: &DocumentPath) {
        if self.entries.contains_key(path) {
            self.unjudged.insert(path.clone());
        }
    }

    pub(super) fn add_file(&mut self, path: DocumentPath) {
        self.files.insert(path);
    }

    /// Files and regions that are left. They stay until [`Self::finish_rest`].
    pub(super) fn rest(&self) -> (Vec<DocumentPath>, Option<Regions>) {
        (self.files.iter().cloned().collect(), self.regions.clone())
    }

    pub(super) fn finish_rest(&mut self) {
        self.files.clear();
        self.regions = None;
    }

    pub(super) fn has_rest(&self) -> bool {
        !self.files.is_empty() || self.regions.is_some()
    }

    /// Returns whether something can be done now.
    pub(super) fn has_work(&self) -> bool {
        self.has_rest() || self.possible(None).next().is_some()
    }

    /// Returns whether nothing is left.
    pub(super) fn is_settled(&self) -> bool {
        self.entries.is_empty() && !self.has_rest()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::index::testing::content;

    fn path(name: &str) -> DocumentPath {
        DocumentPath::new(name).unwrap()
    }

    fn readable(text: &str) -> IndexTarget {
        IndexTarget::Readable(content(text).fingerprint)
    }

    fn settle(backlog: &mut Backlog, text: &str) {
        let row = DocumentRow {
            fingerprint: Some(content(text).fingerprint),
            is_stale: false,
        };
        let read = |_: &DocumentPath| Ok::<_, ()>((Some(row.clone()), None));
        backlog.judge(read).unwrap();
    }

    /// The number of a path counts also after nothing is left to do for it.
    #[test]
    fn late_and_repeated_changes_are_refused() {
        let mut backlog = Backlog::default();
        backlog.change(5, path("a.md"), readable("新"));
        for number in [5, 4, 1] {
            backlog.change(number, path("a.md"), readable("旧"));
            assert!(backlog.is_wanted(&path("a.md"), &readable("新")));
        }
        settle(&mut backlog, "新");
        assert!(backlog.is_settled());
        backlog.change(4, path("a.md"), readable("旧"));
        assert!(backlog.is_settled());
        backlog.change(6, path("a.md"), IndexTarget::Removed);
        assert!(backlog.is_wanted(&path("a.md"), &IndexTarget::Removed));
        assert_eq!(backlog.seen(), 6);
    }

    /// A change that arrives while an equal content is written is not lost.
    #[test]
    fn a_written_path_is_compared_again() {
        let mut backlog = Backlog::default();
        backlog.change(1, path("a.md"), readable("一"));
        settle(&mut backlog, "零");
        let chosen = backlog.next(None, 9);
        assert_eq!(chosen.len(), 1);
        backlog.change(2, path("a.md"), readable("二"));
        backlog.written(&path("a.md"));
        settle(&mut backlog, "一");
        assert!(backlog.is_wanted(&path("a.md"), &readable("二")));
        backlog.written(&path("a.md"));
        settle(&mut backlog, "二");
        assert!(backlog.is_settled());
    }

    #[test]
    fn a_content_that_failed_is_not_tried_again() {
        let mut backlog = Backlog::default();
        let failed = IndexTarget::Unavailable(CoverageReason::ReadFailed);
        backlog.change(1, path("a.md"), readable("坏"));
        backlog.fail(&path("a.md"), content("坏").fingerprint);
        assert!(backlog.is_wanted(&path("a.md"), &failed));
        backlog.change(2, path("a.md"), readable("坏"));
        assert!(backlog.is_wanted(&path("a.md"), &failed));
        backlog.change(3, path("a.md"), readable("好"));
        assert!(backlog.is_wanted(&path("a.md"), &readable("好")));
        // Once it was another one, the old content gets another chance.
        backlog.change(4, path("a.md"), readable("坏"));
        assert!(backlog.is_wanted(&path("a.md"), &readable("坏")));
    }

    #[test]
    fn a_blocked_path_waits_for_a_change_or_a_pause() {
        let mut backlog = Backlog::default();
        backlog.change(1, path("a.md"), readable("一"));
        backlog.block(&path("a.md"), &readable("其他"));
        assert!(backlog.has_work());
        backlog.block(&path("a.md"), &readable("一"));
        assert!(!backlog.has_work() && !backlog.is_settled() && backlog.is_blocked());
        backlog.unblock();
        assert!(backlog.has_work());
        backlog.block(&path("a.md"), &readable("一"));
        backlog.change(2, path("a.md"), readable("一"));
        assert!(backlog.has_work());
    }
}
