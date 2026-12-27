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

use super::config::{AssembleConfig, ConfigRead};
use super::fs::{FsMetadata, current_metadata};
use super::path::{Listings, Presence, WorkspaceHandle};
use super::rules::{Refused, RefusedEntries, gap_reason};
use super::watch::{WatchAccess, WatchReport, WatchScan};
use crate::assembly::report_end;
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
    /// The walk ended early because of a defect. What it did not report is not known.
    pub is_aborted: bool,
}

/// The walk of a scan has ended.
pub(crate) struct ScanFinished {
    pub scan_id: u64,
    pub coverage: Coverage,
    /// `None` when nothing new is known about the watcher.
    pub watch: Option<WatchReport>,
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
    /// The root is not the opened directory any more.
    pub is_root_lost: bool,
    /// The search ended early because of a defect.
    pub is_aborted: bool,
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
        /// Reads the configuration as well, because its hint may be missing.
        config: Option<AssembleConfig>,
        watch: Option<WatchAccess>,
    },
    /// Finds out whether documents that the walk did not meet still exist.
    Confirm {
        scan_id: u64,
        workspace: Arc<WorkspaceHandle>,
        cancel: CancelToken,
        paths: Vec<DocumentPath>,
    },
    /// Reads the configuration again.
    Configure {
        workspace: Arc<WorkspaceHandle>,
        config: AssembleConfig,
    },
}

impl ScanTask {
    /// Every task reports its end, also after a panic. Otherwise the scan would never end. Only a
    /// cancelled task reports nothing, because nobody waits for it any more.
    pub(crate) fn run(self, inbox: &WorkerInbox, log: &Log) {
        match self {
            Self::Enumerate {
                scan_id,
                workspace,
                cancel,
                config,
                watch,
            } => {
                let mut send = |entries: Vec<ScanEntry>| {
                    if entries.is_empty() {
                        return !cancel.is_cancelled();
                    }
                    let batch = Box::new(ScanBatch { scan_id, entries });
                    !cancel.is_cancelled() && inbox.send(WorkerMessage::Command(batch))
                };
                let finished = |coverage, watch| ScanFinished {
                    scan_id,
                    coverage,
                    watch,
                };
                let work = || {
                    if cancel.is_cancelled() {
                        return None;
                    }
                    let is_available = workspace.is_root_available();
                    // The watches come first, so that every later change leads to a hint.
                    let watch = watch.filter(|access| {
                        if !is_available {
                            access.stop();
                        }
                        is_available
                    });
                    let scan = watch.as_ref().map(|access| access.begin(&workspace));
                    if let Some(assemble) = config {
                        let read = ConfigRead::of(&workspace, assemble, true);
                        inbox.send(WorkerMessage::Command(Box::new(read)));
                    }
                    let coverage = enumerate(&workspace, log, scan.as_ref(), &mut send)?;
                    let has_seen_all = coverage == Coverage::default();
                    let follows_links = workspace.rules.follow_symlinks;
                    let mut report = scan.map(|scan| scan.finish(has_seen_all, follows_links));
                    if coverage.is_root_lost {
                        if let Some(access) = watch {
                            access.stop();
                        }
                        report = Some(WatchReport::default());
                    }
                    Some(finished(coverage, report))
                };
                // Nothing is known about the root then, which `is_aborted` includes.
                let failed = || {
                    let coverage = Coverage {
                        is_aborted: true,
                        ..Coverage::default()
                    };
                    finished(coverage, None)
                };
                report_end(inbox, log, work, failed);
            }
            Self::Confirm {
                scan_id,
                workspace,
                cancel,
                paths,
            } => {
                let work = || {
                    let results = confirm(&workspace, paths.clone(), &cancel)?;
                    Some(ScanConfirmed {
                        scan_id,
                        results,
                        is_root_lost: !workspace.is_root_available(),
                        is_aborted: false,
                    })
                };
                let failed = || {
                    let unknown = paths.iter().map(|path| (path.clone(), Absence::Unknown));
                    ScanConfirmed {
                        scan_id,
                        results: unknown.collect(),
                        is_root_lost: false,
                        is_aborted: true,
                    }
                };
                report_end(inbox, log, work, failed);
            }
            Self::Configure { workspace, config } => {
                let work = || Some(ConfigRead::of(&workspace, config, false));
                report_end(inbox, log, work, ConfigRead::default);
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
pub(super) fn enumerate(
    workspace: &WorkspaceHandle,
    log: &Log,
    watch: Option<&Arc<WatchScan>>,
    send: &mut dyn FnMut(Vec<ScanEntry>) -> bool,
) -> Option<Coverage> {
    let mut coverage = Coverage::default();
    if !workspace.is_root_available() {
        coverage.is_root_lost = true;
        return Some(coverage);
    }
    workspace.rules.forget_git_rules();
    if workspace.rules.is_root_ignored(&workspace.root) {
        log.warn("Git ignores the whole workspace, so without index.include_ignored it is empty");
    }
    let refused = RefusedEntries::default();
    let mut batch = Vec::new();
    let mut skipped = 0_usize;
    for (index, entry) in workspace
        .rules
        .walk(&workspace.root, None, &refused, watch)
        .enumerate()
    {
        match entry {
            Ok(entry) => match examine(workspace, &entry) {
                Found::Document(entry) => batch.push(entry),
                Found::Other => {}
                Found::Skipped => skipped += 1,
                Found::Failed(path, reason) => {
                    coverage.failed_regions.insert(path, reason);
                }
            },
            Err(error) if is_loop(&error) => skipped += 1,
            Err(error) => note_error(workspace, &error, &mut coverage),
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
            Refused::Rules(path) => match document_path(workspace, &path) {
                Some(path) => {
                    let reason = CoverageReason::RuleUnavailable;
                    coverage.failed_regions.entry(path).or_insert(reason);
                }
                None => coverage.has_other_gap = true,
            },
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
    let (listed, is_covered) = walk_to(workspace, paths);
    (is_covered || listed.is_superset(paths)).then_some(listed)
}

/// Returns those of the paths that belong to the document list, and whether that proves that the
/// others do not.
pub(super) fn walk_to(
    workspace: &WorkspaceHandle,
    paths: &BTreeSet<DocumentPath>,
) -> (BTreeSet<DocumentPath>, bool) {
    let refused = RefusedEntries::default();
    let mut listed = BTreeSet::new();
    let mut coverage = Coverage::default();
    for entry in workspace
        .rules
        .walk(&workspace.root, Some(paths), &refused, None)
    {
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
            Err(error) => note_error(workspace, &error, &mut coverage),
        }
    }
    let has_gap = refused
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .iter()
        .any(|refused| matches!(refused, Refused::Gap(..)));
    (listed, coverage == Coverage::default() && !has_gap)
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
    let metadata = match current_metadata(workspace.fs.as_ref(), entry.path(), true) {
        Ok(metadata) => metadata,
        // Deleted meanwhile. The confirmation decides about a document that was known before.
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Found::Other,
        Err(error) => return Found::Failed(path, gap_reason(&error)),
    };
    match metadata.links {
        Some(1) => {}
        // Replaced again at every look, so nothing is known about the file that is there now.
        Some(0) => return Found::Failed(path, CoverageReason::ReadFailed),
        // Another name of the file may lie outside the workspace or in an internal directory. No
        // interface tells where it is.
        _ => return Found::Skipped,
    }
    Found::Document(ScanEntry {
        path,
        stamp: FileStamp::from(&metadata),
    })
}

/// Converts a path below the root. `None` for names that no document can have.
pub(super) fn document_path(workspace: &WorkspaceHandle, path: &Path) -> Option<DocumentPath> {
    let relative = path.strip_prefix(&workspace.root).ok()?;
    let segments: Option<Vec<_>> = relative.iter().map(|segment| segment.to_str()).collect();
    DocumentPath::new(segments?.join("/")).ok()
}

/// Records a failure of the walk.
fn note_error(workspace: &WorkspaceHandle, error: &ignore::Error, coverage: &mut Coverage) {
    // The path and the depth wrap the cause in no fixed order.
    let (mut path, mut cause) = (None, error);
    let error = loop {
        match cause {
            ignore::Error::Partial(errors) => {
                for error in errors {
                    note_error(workspace, error, coverage);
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
            _ => return,
        }
    };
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

/// Returns whether a followed link leads back to one of its parents.
fn is_loop(error: &ignore::Error) -> bool {
    match error {
        ignore::Error::Loop { .. } => true,
        ignore::Error::WithDepth { err, .. } | ignore::Error::WithPath { err, .. } => is_loop(err),
        _ => false,
    }
}
