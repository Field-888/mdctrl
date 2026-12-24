//! Enumeration of the documents on the scan thread.
//!
//! The walk reports what exists and which directories it could not read. What that means for the
//! published list is decided on the dispatcher thread, see [`state`](super::state).

use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::path::Path;
use std::sync::{Arc, PoisonError};
use std::time::SystemTime;

use ignore::DirEntry;
use mdctrl_protocol::{CoverageReason, DocumentPath};

use super::fs::FsMetadata;
use super::path::{Listings, Presence, WorkspaceHandle};
use super::rules::{GitRules, Refused, RefusedEntries, gap_reason, git_rules};
use crate::dispatch::{CancelToken, CommandBody, WorkerInbox, WorkerMessage};
use crate::logging::Log;

/// Entries sent in one message.
const BATCH: usize = 256;

/// Facts that change when a file changes, as far as metadata can tell.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct FileStamp {
    pub size: u64,
    pub modified: Option<SystemTime>,
    /// Device and inode. Not available through std on Windows.
    pub identity: Option<(u64, u64)>,
}

impl From<&FsMetadata> for FileStamp {
    fn from(metadata: &FsMetadata) -> Self {
        Self {
            size: metadata.size,
            modified: metadata.modified,
            identity: metadata.identity,
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct ScanEntry {
    pub path: DocumentPath,
    pub stamp: FileStamp,
}

/// Some documents of the scan `scan_id`.
pub(crate) struct ScanBatch {
    pub scan_id: u64,
    pub entries: Vec<ScanEntry>,
}

impl CommandBody for ScanBatch {
    const NAME: &'static str = "workspace.scan_batch";
}

/// How much of the workspace a scan covered.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub(crate) struct Coverage {
    /// Directories or files that could not be examined.
    pub failed_regions: BTreeMap<DocumentPath, CoverageReason>,
    /// A gap that belongs to no directory, such as unreadable rules for the whole workspace.
    pub has_other_gap: bool,
    /// The root itself could not be read, or it is not the opened directory any more.
    pub is_root_lost: bool,
}

/// The walk of a scan has ended.
pub(crate) struct ScanFinished {
    pub scan_id: u64,
    pub coverage: Coverage,
}

impl CommandBody for ScanFinished {
    const NAME: &'static str = "workspace.scan_finished";
}

/// Why the walk did not meet a known document.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Absence {
    /// Its directory was read and does not contain it.
    Deleted,
    /// It exists, but the rules leave it out.
    Unlisted,
    /// It appeared again after the walk had passed.
    Listed,
    Unknown,
}

/// Answers of [`ScanTask::Confirm`].
pub(crate) struct ScanConfirmed {
    pub scan_id: u64,
    pub results: Vec<(DocumentPath, Absence)>,
}

impl CommandBody for ScanConfirmed {
    const NAME: &'static str = "workspace.scan_confirmed";
}

/// Work for the scan thread.
pub(crate) enum ScanTask {
    Enumerate {
        scan_id: u64,
        workspace: Arc<WorkspaceHandle>,
        cancel: CancelToken,
    },
    /// Finds out whether documents that the walk did not meet still exist.
    Confirm {
        scan_id: u64,
        workspace: Arc<WorkspaceHandle>,
        cancel: CancelToken,
        paths: Vec<DocumentPath>,
    },
}

impl ScanTask {
    /// A cancelled task reports nothing, because nobody waits for it any more.
    pub(crate) fn run(self, inbox: &WorkerInbox, log: &Log) {
        match self {
            Self::Enumerate {
                scan_id,
                workspace,
                cancel,
            } => {
                let mut send = |entries: Vec<ScanEntry>| {
                    if entries.is_empty() {
                        return !cancel.is_cancelled();
                    }
                    let batch = Box::new(ScanBatch { scan_id, entries });
                    !cancel.is_cancelled() && inbox.send(WorkerMessage::Command(batch))
                };
                if let Some(coverage) = enumerate(&workspace, log, &mut send) {
                    let finished = Box::new(ScanFinished { scan_id, coverage });
                    inbox.send(WorkerMessage::Command(finished));
                }
            }
            Self::Confirm {
                scan_id,
                workspace,
                cancel,
                paths,
            } => {
                let Some(results) = confirm(&workspace, paths, &cancel) else {
                    return;
                };
                let confirmed = Box::new(ScanConfirmed { scan_id, results });
                inbox.send(WorkerMessage::Command(confirmed));
            }
        }
    }
}

/// Explains why the walk did not meet these documents. `None` after a cancellation.
pub(super) fn confirm(
    workspace: &WorkspaceHandle,
    paths: Vec<DocumentPath>,
    cancel: &CancelToken,
) -> Option<Vec<(DocumentPath, Absence)>> {
    let mut listings = Listings::new(workspace);
    let mut results = Vec::with_capacity(paths.len());
    let mut existing = BTreeSet::new();
    for path in paths {
        if cancel.is_cancelled() {
            return None;
        }
        match listings.presence(&path) {
            Presence::Missing => results.push((path, Absence::Deleted)),
            Presence::Unknown(_) => results.push((path, Absence::Unknown)),
            Presence::Exists => {
                existing.insert(path);
            }
        }
    }
    if !existing.is_empty() {
        let listed = find_listed(workspace, &existing);
        let explain = |path: &DocumentPath| match &listed {
            None => Absence::Unknown,
            Some(listed) if listed.contains(path) => Absence::Listed,
            Some(_) => Absence::Unlisted,
        };
        let explained = existing.into_iter().map(|path| {
            let absence = explain(&path);
            (path, absence)
        });
        results.extend(explained);
    }
    Some(results)
}

/// Reports every document in batches. `None` when `send` returned `false`.
///
/// `send` is also called with an empty batch now and then, so that a long walk through
/// directories without documents can be stopped.
pub(crate) fn enumerate(
    workspace: &WorkspaceHandle,
    log: &Log,
    send: &mut dyn FnMut(Vec<ScanEntry>) -> bool,
) -> Option<Coverage> {
    let mut coverage = Coverage::default();
    if !workspace.is_root_available() {
        coverage.is_root_lost = true;
        return Some(coverage);
    }
    coverage.has_other_gap = workspace.rules.git_rules_at_root(&workspace.root) != GitRules::Usable;
    let refused = RefusedEntries::default();
    let mut batch = Vec::new();
    let mut skipped = 0_usize;
    for (index, entry) in workspace
        .rules
        .walk(&workspace.root, None, &refused)
        .enumerate()
    {
        match entry {
            Ok(entry) => {
                if let Some(error) = entry.error() {
                    note_error(workspace, error, true, &mut coverage);
                }
                let has_rules = entry.depth() > 0
                    && workspace.rules.uses_git()
                    && entry.file_type().is_some_and(|kind| kind.is_dir());
                if has_rules && git_rules(entry.path()) != GitRules::Usable {
                    note_rules(workspace, Some(entry.path()), &mut coverage);
                }
                match examine(workspace, &entry) {
                    Found::Document(entry) => batch.push(entry),
                    Found::Other => {}
                    Found::Skipped => skipped += 1,
                    Found::Failed(path, reason) => {
                        coverage.failed_regions.insert(path, reason);
                    }
                }
            }
            Err(error) if is_loop(&error) => skipped += 1,
            Err(error) => note_error(workspace, &error, false, &mut coverage),
        }
        let is_due = batch.len() >= BATCH || (index + 1) % BATCH == 0;
        if is_due && !send(std::mem::take(&mut batch)) {
            return None;
        }
    }
    for refused in std::mem::take(&mut *refused.lock().unwrap_or_else(PoisonError::into_inner)) {
        match refused {
            Refused::Link => skipped += 1,
            Refused::Gap(path, reason) => {
                if let Some(path) = document_path(workspace, &path) {
                    coverage.failed_regions.insert(path, reason);
                }
            }
        }
    }
    if skipped > 0 {
        // Names may be private, so only the number is logged.
        log.warn(&format!(
            "scan skipped {skipped} entries: links, special files, or names that are not valid"
        ));
    }
    // A volume can disappear during the walk.
    if !workspace.is_root_available() {
        coverage.is_root_lost = true;
    }
    if !batch.is_empty() && !send(batch) {
        return None;
    }
    Some(coverage)
}

/// Finds out which of the paths belong to the document list, with a single walk.
///
/// `None` when a part of the way could not be examined.
pub(super) fn find_listed(
    workspace: &WorkspaceHandle,
    paths: &BTreeSet<DocumentPath>,
) -> Option<BTreeSet<DocumentPath>> {
    let refused = RefusedEntries::default();
    let mut listed = BTreeSet::new();
    let mut coverage = Coverage::default();
    for entry in workspace.rules.walk(&workspace.root, Some(paths), &refused) {
        match entry {
            Ok(entry) => match examine(workspace, &entry) {
                Found::Document(found) => {
                    listed.insert(found.path);
                }
                Found::Failed(path, reason) => {
                    coverage.failed_regions.insert(path, reason);
                }
                Found::Other | Found::Skipped => {}
            },
            Err(error) => note_error(workspace, &error, false, &mut coverage),
        }
    }
    let has_gap = refused
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .iter()
        .any(|refused| matches!(refused, Refused::Gap(..)));
    let is_covered = coverage == Coverage::default() && !has_gap;
    (is_covered || listed.is_superset(paths)).then_some(listed)
}

enum Found {
    Document(ScanEntry),
    /// A directory, or a file that the rules leave out.
    Other,
    /// Matches the rules but must not be accessed.
    Skipped,
    Failed(DocumentPath, CoverageReason),
}

fn examine(workspace: &WorkspaceHandle, entry: &DirEntry) -> Found {
    let is_directory = entry.file_type().is_none_or(|kind| kind.is_dir());
    if is_directory || !workspace.rules.is_document(entry.path()) {
        return Found::Other;
    }
    let Some(path) = document_path(workspace, entry.path()) else {
        return Found::Skipped;
    };
    if !entry.file_type().is_some_and(|kind| kind.is_file()) {
        return Found::Skipped;
    }
    let metadata = match workspace.fs.metadata(entry.path(), true) {
        Ok(metadata) => metadata,
        // Deleted meanwhile. The confirmation decides about a document that was known before.
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Found::Other,
        Err(error) => return Found::Failed(path, gap_reason(&error)),
    };
    // Another name of the file may lie outside the workspace or in an internal directory. No
    // interface tells where it is.
    if metadata.links != Some(1) {
        return Found::Skipped;
    }
    Found::Document(ScanEntry {
        path,
        stamp: FileStamp::from(&metadata),
    })
}

/// Converts a path below the root. `None` for names that no document can have.
fn document_path(workspace: &WorkspaceHandle, path: &Path) -> Option<DocumentPath> {
    let relative = path.strip_prefix(&workspace.root).ok()?;
    let segments: Option<Vec<_>> = relative.iter().map(|segment| segment.to_str()).collect();
    DocumentPath::new(segments?.join("/")).ok()
}

/// Records a failure of the walk, or a rule that cannot be evaluated.
fn note_error(
    workspace: &WorkspaceHandle,
    error: &ignore::Error,
    is_about_rules: bool,
    coverage: &mut Coverage,
) {
    // The path and the depth wrap the cause in no fixed order.
    let (mut path, mut cause) = (None, error);
    let error = loop {
        match cause {
            ignore::Error::Partial(errors) => {
                for error in errors {
                    note_error(workspace, error, is_about_rules, coverage);
                }
                return;
            }
            ignore::Error::WithLineNumber { err, .. } | ignore::Error::WithDepth { err, .. } => {
                cause = err;
            }
            ignore::Error::WithPath { path: found, err } => {
                path = Some(found.as_path());
                cause = err;
            }
            ignore::Error::Io(error) => break error,
            // Git ignores invalid lines as well.
            _ => return,
        }
    };
    if is_about_rules {
        // The error names the rule file, but the directory has the gap.
        note_rules(workspace, path.and_then(Path::parent), coverage);
        return;
    }
    match path {
        Some(path) if *path == *workspace.root => coverage.is_root_lost = true,
        // The entry vanished, or a link leads nowhere. Both leave no gap.
        Some(_) if error.kind() == io::ErrorKind::NotFound => {}
        Some(path) if path.starts_with(&workspace.root) => {
            // No document can have a name that cannot be converted, so nothing is missed.
            if let Some(path) = document_path(workspace, path) {
                coverage.failed_regions.insert(path, gap_reason(error));
            }
        }
        _ => coverage.has_other_gap = true,
    }
}

/// Records that the rules of a directory are not completely known.
fn note_rules(workspace: &WorkspaceHandle, directory: Option<&Path>, coverage: &mut Coverage) {
    match directory.and_then(|directory| document_path(workspace, directory)) {
        Some(directory) => {
            let reason = CoverageReason::RuleUnavailable;
            coverage.failed_regions.entry(directory).or_insert(reason);
        }
        None => coverage.has_other_gap = true,
    }
}

/// Returns whether a followed link leads back to one of its parents.
fn is_loop(error: &ignore::Error) -> bool {
    match error {
        ignore::Error::Loop { .. } => true,
        ignore::Error::WithDepth { err, .. } | ignore::Error::WithPath { err, .. } => is_loop(err),
        _ => false,
    }
}
