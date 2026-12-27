//! What the index should contain of a document, compared with what it contains.

use mdctrl_core::DocumentState;
use mdctrl_protocol::{CoverageReason, DocumentFingerprint, DocumentPath};

use crate::workspace::{PublishedDocument, ScanProgress, UnreadableReason};

/// State of a document that the index has to follow.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) enum IndexTarget {
    Readable(DocumentFingerprint),
    /// It exists or may exist, but there is no content for this reason. An old one stays.
    Unavailable(CoverageReason),
    Removed,
}

/// Row of a document, as far as it tells whether something is left to do.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) struct DocumentRow {
    /// Missing without a content, and when other rules have taken the texts out of it.
    pub fingerprint: Option<DocumentFingerprint>,
    pub is_stale: bool,
}

/// What is left to do for a path.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum PathVerdict {
    /// Content, marks and coverage match the target.
    Settled,
    /// Only the mark or the gap has to change.
    MarkOnly,
    /// The content, a placeholder or the removal has to be written.
    Apply,
}

/// Decides what is left to do. `row` and `gap` come from the database that will be written.
///
/// Rows, texts and links of a document change together, so nothing else has to be compared.
pub(super) fn judge(
    target: &IndexTarget,
    row: Option<&DocumentRow>,
    gap: Option<CoverageReason>,
) -> PathVerdict {
    let is_settled = match (target, row) {
        (IndexTarget::Readable(fingerprint), Some(row))
            if row.fingerprint.as_ref() == Some(fingerprint) =>
        {
            !row.is_stale && gap.is_none()
        }
        (IndexTarget::Unavailable(reason), Some(row)) => row.is_stale && gap == Some(*reason),
        (IndexTarget::Removed, None) => gap.is_none(),
        _ => return PathVerdict::Apply,
    };
    if is_settled {
        PathVerdict::Settled
    } else {
        PathVerdict::MarkOnly
    }
}

/// What the index should contain of a published document.
pub(super) fn target_of(published: &PublishedDocument, progress: &ScanProgress) -> IndexTarget {
    let document = &published.document;
    let reason = match document.state() {
        DocumentState::Deleted => return IndexTarget::Removed,
        DocumentState::Present => match document.version() {
            Some(version) if published.parse.is_ok() => {
                return IndexTarget::Readable(version.fingerprint.clone());
            }
            _ => None,
        },
        DocumentState::Unreadable => match published.unreadable {
            Some(UnreadableReason::PermissionDenied) => Some(CoverageReason::PermissionDenied),
            _ => None,
        },
        DocumentState::Unknown => region(document.path(), progress, |reason| {
            // Without its rules a directory can still be read.
            reason != CoverageReason::RuleUnavailable
        }),
    };
    IndexTarget::Unavailable(reason.unwrap_or(CoverageReason::ReadFailed))
}

/// What becomes of a document that only the index knows. As long as its directory could not be
/// examined, nobody can tell that it is gone.
pub(super) fn target_of_unlisted(path: &DocumentPath, progress: &ScanProgress) -> IndexTarget {
    let reason = region(path, progress, |_| true);
    reason.map_or(IndexTarget::Removed, IndexTarget::Unavailable)
}

/// Reason of the nearest region around a path that the scan could not examine.
fn region(
    path: &DocumentPath,
    progress: &ScanProgress,
    counts: impl Fn(CoverageReason) -> bool,
) -> Option<CoverageReason> {
    let mut region = Some(path.clone());
    while let Some(current) = region {
        let reason = progress.failed_regions.get(&current).copied();
        if let Some(reason) = reason.filter(|reason| counts(*reason)) {
            return Some(reason);
        }
        region = current.parent();
    }
    None
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use mdctrl_protocol::domain::workspace::ScanState;

    use super::*;
    use crate::index::testing::content;

    /// I-26: every cell of the table.
    #[test]
    fn every_state_of_a_path_has_its_verdict() {
        use CoverageReason::{PermissionDenied, ReadFailed};
        use PathVerdict::{Apply, MarkOnly, Settled};
        let (same, other) = (content("甲").fingerprint, content("乙").fingerprint);
        let row = |fingerprint: Option<&DocumentFingerprint>, is_stale| {
            Some(DocumentRow {
                fingerprint: fingerprint.cloned(),
                is_stale,
            })
        };
        let readable = IndexTarget::Readable(same.clone());
        let unavailable = IndexTarget::Unavailable(ReadFailed);
        let removed = IndexTarget::Removed;
        let (same, other) = (Some(&same), Some(&other));
        let gaps = [None, Some(ReadFailed), Some(PermissionDenied)];
        // For each target and row, the verdicts for the gaps above.
        for (target, row, expected) in [
            (&readable, None, [Apply; 3]),
            (&readable, row(same, false), [Settled, MarkOnly, MarkOnly]),
            (&readable, row(same, true), [MarkOnly; 3]),
            (&readable, row(other, false), [Apply; 3]),
            (&readable, row(other, true), [Apply; 3]),
            (&readable, row(None, true), [Apply; 3]),
            (&unavailable, None, [Apply; 3]),
            (&unavailable, row(same, false), [MarkOnly; 3]),
            (&unavailable, row(same, true), [MarkOnly, Settled, MarkOnly]),
            (&unavailable, row(None, true), [MarkOnly, Settled, MarkOnly]),
            (&removed, None, [Settled, MarkOnly, MarkOnly]),
            (&removed, row(same, false), [Apply; 3]),
            (&removed, row(None, true), [Apply; 3]),
        ] {
            let found = gaps.map(|gap| judge(target, row.as_ref(), gap));
            assert_eq!(found, expected, "{target:?} {row:?}");
        }
    }

    #[test]
    fn regions_end_at_the_names_of_directories() {
        let path = |name: &str| DocumentPath::new(name).unwrap();
        let regions = [
            (path("private"), CoverageReason::PermissionDenied),
            (path("rules"), CoverageReason::RuleUnavailable),
        ];
        let progress = ScanProgress {
            state: ScanState::Incomplete,
            failed_regions: BTreeMap::from(regions),
            counted: None,
        };
        for (name, expected) in [
            (
                "private/a.md",
                IndexTarget::Unavailable(CoverageReason::PermissionDenied),
            ),
            (
                "private/b/c.md",
                IndexTarget::Unavailable(CoverageReason::PermissionDenied),
            ),
            (
                "rules/a.md",
                IndexTarget::Unavailable(CoverageReason::RuleUnavailable),
            ),
            ("private-old/a.md", IndexTarget::Removed),
            ("a.md", IndexTarget::Removed),
        ] {
            assert_eq!(target_of_unlisted(&path(name), &progress), expected);
        }
    }
}
