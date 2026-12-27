//! Hints of the operating system that something in the workspace may have changed.
//!
//! A hint only says where to look. What has happened is decided by reading the file or by a scan,
//! so neither the kind nor the order of the events matters, and an event that is missing costs time
//! but never correctness.
//!
//! The scan thread sets up the watcher, because only the walk knows which directories belong to the
//! workspace. The thread of this module sorts what the system reports. The dispatcher decides when
//! to read and when to scan, see [`refresh`](super::refresh).

use std::collections::{BTreeMap, BTreeSet};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, SystemTime};

use mdctrl_core::ErrorReport;
use mdctrl_protocol::DocumentPath;
use notify::event::{AccessKind, AccessMode, ModifyKind};
use notify::{EventKind, RecursiveMode, Watcher as _};

use super::WorkspaceHandle;
use super::init::{GIT_IGNORE, LOCAL_CONFIG};
use super::root::{SHARED_CONFIG, is_internal_name};
use super::scan::document_path;
use crate::assembly::Threads;
use crate::dispatch::{CommandBody, WorkerInbox, WorkerMessage};
use crate::util::sqlite::supports_shared_memory;

const THREAD: &str = "mdctrl-watch";
/// Directory of the local configuration.
const CONFIG_DIR: &str = ".mdctrl/config";
/// Number of the last watcher of this process.
static LAST_ID: AtomicU64 = AtomicU64::new(0);
/// How long the first hint waits for others.
const GATHER: Duration = Duration::from_millis(50);
/// Most paths that wait for the thread.
const MAX_HINTS: usize = 8192;
/// A directory changed this shortly before a walk may have changed again with the same time.
const COARSE_TIME: Duration = Duration::from_secs(2);

/// Why a directory is not watched.
#[derive(Debug, thiserror::Error)]
pub(crate) enum WatchError {
    /// The directory is gone or closed. Others are not affected.
    #[error("the directory cannot be watched")]
    Skipped,
    /// Nothing more can be watched, for example because the limit of the system is reached.
    #[error("{0}")]
    Failed(String),
}

/// Watcher of the operating system. Dropping it ends the events.
pub(crate) trait WatchBackend: Send {
    fn watch(&mut self, directory: &Path) -> Result<(), WatchError>;
    fn unwatch(&mut self, directory: &Path);
}

/// What the operating system reports.
#[derive(Clone, Debug)]
pub(crate) enum WatchSignal {
    /// Something about this path may have changed.
    Changed(PathBuf),
    /// Events are missing.
    Lost,
    /// No event will come any more.
    Failed(String),
}

/// Receives signals on a thread of the backend. Never waits.
pub(crate) type WatchSink = Box<dyn Fn(WatchSignal) + Send + Sync>;

type StartWatcher = dyn Fn(WatchSink) -> Result<Box<dyn WatchBackend>, WatchError> + Send + Sync;

/// How changes are noticed. Replaced in tests.
#[derive(Clone)]
pub(crate) struct WatchHost {
    pub start: Arc<StartWatcher>,
    /// One watch covers everything below a directory.
    pub is_recursive: bool,
    /// Tells whether other computers or systems can change the files without an event.
    pub is_remote: fn(&Path) -> bool,
}

impl Default for WatchHost {
    fn default() -> Self {
        // On Linux every directory needs a watch of its own, so only those of the workspace get one.
        let is_recursive = !cfg!(target_os = "linux");
        Self {
            start: Arc::new(move |sink| Ok(Box::new(SystemWatcher::start(sink, is_recursive)?))),
            is_recursive,
            // Both questions have the same answer: is this a volume of this system?
            is_remote: |root| !supports_shared_memory(root),
        }
    }
}

struct SystemWatcher {
    /// Taken only at the end.
    watcher: Option<notify::RecommendedWatcher>,
    mode: RecursiveMode,
}

impl Drop for SystemWatcher {
    fn drop(&mut self) {
        // Panics when the thread of the backend has ended.
        let watcher = self.watcher.take();
        let _ = catch_unwind(AssertUnwindSafe(|| drop(watcher)));
    }
}

impl SystemWatcher {
    fn start(sink: WatchSink, is_recursive: bool) -> Result<Self, WatchError> {
        let watcher = notify::recommended_watcher(move |result| match result {
            Ok(event) => {
                let notify::Event { kind, paths, .. } = &event;
                if event.need_rescan() {
                    sink(WatchSignal::Lost);
                }
                // Reading a file or a directory is reported as well, also our own.
                let is_read = matches!(kind, EventKind::Access(access)
                    if *access != AccessKind::Close(AccessMode::Write));
                if is_read {
                    return;
                }
                for path in paths {
                    // Where one watch covers everything, a directory is reported with every change
                    // of an entry. The entry is reported as well.
                    let is_echo = is_recursive
                        && matches!(kind, EventKind::Modify(change)
                            if !matches!(change, ModifyKind::Name(_)))
                        && path.is_dir();
                    if !is_echo {
                        sink(WatchSignal::Changed(path.clone()));
                    }
                }
            }
            Err(error) => sink(WatchSignal::Failed(describe(&error))),
        });
        Ok(Self {
            watcher: Some(watcher.map_err(|error| WatchError::Failed(describe(&error)))?),
            mode: if is_recursive {
                RecursiveMode::Recursive
            } else {
                RecursiveMode::NonRecursive
            },
        })
    }
}

impl WatchBackend for SystemWatcher {
    fn watch(&mut self, directory: &Path) -> Result<(), WatchError> {
        use std::io::ErrorKind::{NotADirectory, NotFound, PermissionDenied};

        let ended = || WatchError::Failed("the backend has ended".to_owned());
        let watcher = self.watcher.as_mut().ok_or_else(ended)?;
        // Panics when the thread of the backend has ended.
        let result = catch_unwind(AssertUnwindSafe(|| watcher.watch(directory, self.mode)));
        let result = result.map_err(|_| ended())?;
        result.map_err(|error| match &error.kind {
            notify::ErrorKind::PathNotFound => WatchError::Skipped,
            notify::ErrorKind::Io(cause)
                if matches!(cause.kind(), NotADirectory | NotFound | PermissionDenied) =>
            {
                WatchError::Skipped
            }
            _ => WatchError::Failed(describe(&error)),
        })
    }

    fn unwatch(&mut self, directory: &Path) {
        if let Some(watcher) = &mut self.watcher {
            // Fails when the directory is gone, and with it the watch.
            let _ = catch_unwind(AssertUnwindSafe(|| watcher.unwatch(directory)));
        }
    }
}

/// Cause of an error without the paths that belong to it.
fn describe(error: &notify::Error) -> String {
    match &error.kind {
        notify::ErrorKind::MaxFilesWatch => {
            "the limit of the system for watched directories is reached".to_owned()
        }
        notify::ErrorKind::Io(cause) => cause.to_string(),
        notify::ErrorKind::Generic(reason) => reason.clone(),
        kind => format!("{kind:?}"),
    }
}

/// What changed, as far as hints can tell. Sent to the dispatcher.
#[derive(Debug, Default, Eq, PartialEq)]
pub(super) struct WatchHints {
    /// Files that are or could be documents.
    pub documents: BTreeSet<DocumentPath>,
    /// Paths where nothing is now. Documents may have been below them.
    pub gone: BTreeSet<DocumentPath>,
    /// Files that are no documents.
    pub files: BTreeSet<DocumentPath>,
    /// Directories or rules have changed.
    pub must_scan: bool,
    /// A configuration file has changed.
    pub must_reload: bool,
    /// Events are missing, so everything may have changed.
    pub is_overflow: bool,
    /// The watcher has ended for this reason.
    pub failure: Option<String>,
}

impl CommandBody for WatchHints {
    const NAME: &'static str = "workspace.watch_hints";
}

#[derive(Default)]
struct Pending {
    paths: BTreeSet<PathBuf>,
    is_overflow: bool,
    /// Number of the watcher that has failed, and why.
    failure: Option<(u64, String)>,
    is_closed: bool,
}

impl Pending {
    fn is_empty(&self) -> bool {
        self.paths.is_empty() && !self.is_overflow && self.failure.is_none()
    }
}

/// Signals on their way to the thread. The same path waits only once.
#[derive(Default)]
struct HintQueue {
    pending: Mutex<Pending>,
    changed: Condvar,
}

/// The protected values stay consistent even if a holder panicked.
fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl HintQueue {
    fn push(&self, watcher: u64, signal: WatchSignal) {
        let mut pending = lock(&self.pending);
        match signal {
            // Everything is looked at anyway.
            WatchSignal::Changed(_) if pending.is_overflow => return,
            WatchSignal::Changed(path) => {
                pending.paths.insert(path);
                if pending.paths.len() > MAX_HINTS {
                    pending.is_overflow = true;
                    pending.paths.clear();
                }
            }
            WatchSignal::Lost => {
                pending.is_overflow = true;
                pending.paths.clear();
            }
            WatchSignal::Failed(reason) => pending.failure = Some((watcher, reason)),
        }
        drop(pending);
        self.changed.notify_one();
    }

    fn close(&self) {
        lock(&self.pending).is_closed = true;
        self.changed.notify_one();
    }

    /// Waits for hints and collects those that follow closely. `None` at the end.
    fn take(&self) -> Option<Pending> {
        let is_waiting = |pending: &mut Pending| pending.is_empty() && !pending.is_closed;
        let pending = self.changed.wait_while(lock(&self.pending), is_waiting);
        let pending = pending.unwrap_or_else(PoisonError::into_inner);
        let gathered =
            (self.changed).wait_timeout_while(pending, GATHER, |pending| !pending.is_closed);
        let mut pending = gathered.unwrap_or_else(PoisonError::into_inner).0;
        (!pending.is_closed).then(|| std::mem::take(&mut *pending))
    }
}

struct ActiveWatch {
    id: u64,
    backend: Box<dyn WatchBackend>,
    /// Directories that were given a watch. The value tells whether nothing has happened to the
    /// directory since, so that it still has one.
    directories: BTreeMap<PathBuf, bool>,
    /// A walk has set up every watch.
    is_complete: bool,
}

struct Shared {
    host: WatchHost,
    queue: Arc<HintQueue>,
    active: Mutex<Option<ActiveWatch>>,
    /// Rules that the thread sorts the paths with.
    workspace: Mutex<Arc<WorkspaceHandle>>,
}

/// The watcher of a workspace. The dispatcher owns it, the scan thread sets it up.
pub(super) struct WatchTree(Arc<Shared>);

impl Drop for WatchTree {
    fn drop(&mut self) {
        // The thread ends, and the scan thread cannot start another watcher.
        self.0.queue.close();
        *lock(&self.0.active) = None;
    }
}

impl WatchTree {
    /// Starts the thread. Nothing is watched before the first scan.
    pub(super) fn start(
        host: WatchHost,
        workspace: Arc<WorkspaceHandle>,
        threads: &Threads,
        inbox: &WorkerInbox,
    ) -> Result<Self, ErrorReport> {
        let shared = Arc::new(Shared {
            host,
            queue: Arc::default(),
            active: Mutex::default(),
            workspace: Mutex::new(workspace),
        });
        // Exists before the thread, so that a failure ends it.
        let tree = Self(Arc::clone(&shared));
        threads.spawn_worker(THREAD, inbox.clone(), move |inbox| {
            while let Some(pending) = shared.queue.take() {
                // Without this thread, nobody would notice that changes stay unknown.
                let sorted = catch_unwind(AssertUnwindSafe(|| shared.sort(pending)));
                let hints = sorted.unwrap_or_else(|_| WatchHints {
                    is_overflow: true,
                    ..WatchHints::default()
                });
                if hints != WatchHints::default() {
                    inbox.send(WorkerMessage::Command(Box::new(hints)));
                }
            }
        })?;
        Ok(tree)
    }

    /// Returns access for a scan. `may_start` allows to start a watcher when there is none.
    pub(super) fn for_scan(&self, may_start: bool) -> WatchAccess {
        WatchAccess {
            shared: Arc::clone(&self.0),
            may_start,
        }
    }
}

/// How the watcher is after a scan.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub(super) struct WatchReport {
    pub is_active: bool,
    /// Every watch was set up for the first time. Nothing is known about changes before that.
    pub is_new: bool,
    /// Something may have changed between the listing of a directory and its watch.
    pub must_repeat: bool,
    /// Why there is no watcher.
    pub failure: Option<String>,
}

/// Lets a scan set up the watcher.
#[derive(Clone)]
pub(super) struct WatchAccess {
    shared: Arc<Shared>,
    may_start: bool,
}

impl WatchAccess {
    /// Watches the root, before anything is listed.
    pub(super) fn begin(&self, workspace: &Arc<WorkspaceHandle>) -> Arc<WatchScan> {
        let shared = &self.shared;
        *lock(&shared.workspace) = Arc::clone(workspace);
        let scan = Arc::new(WatchScan {
            shared: Arc::clone(shared),
            started: SystemTime::now(),
            visited: Mutex::default(),
            must_repeat: AtomicBool::new(false),
            failure: Mutex::default(),
        });
        if self.may_start && lock(&shared.active).is_none() {
            scan.start_watcher();
        }
        let root = workspace.root.as_path();
        if shared.host.is_recursive {
            return scan;
        }
        // Nothing below them was listed yet.
        scan.watch(root);
        scan.watch(&root.join(CONFIG_DIR));
        if !scan.is_watched(root) {
            // The rest is of no use without the root.
            scan.fail("the root directory cannot be watched".to_owned());
        }
        scan
    }

    /// Ends the watcher, because the directory is not the opened one any more.
    pub(super) fn stop(&self) {
        *lock(&self.shared.active) = None;
    }
}

/// The part of a walk that watches what the walk enters.
pub(super) struct WatchScan {
    shared: Arc<Shared>,
    started: SystemTime,
    visited: Mutex<BTreeSet<PathBuf>>,
    must_repeat: AtomicBool,
    failure: Mutex<Option<String>>,
}

impl WatchScan {
    fn start_watcher(&self) {
        let shared = &self.shared;
        let mut active = lock(&shared.active);
        if lock(&shared.queue.pending).is_closed {
            return;
        }
        // Events of an older watcher can still arrive. Only its failure must not end this one.
        let id = LAST_ID.fetch_add(1, Ordering::Relaxed) + 1;
        let queue = Arc::clone(&shared.queue);
        let started = (shared.host.start)(Box::new(move |signal| queue.push(id, signal)));
        let started = started.and_then(|mut backend| {
            if shared.host.is_recursive {
                let root = lock(&shared.workspace).root.clone();
                backend.watch(&root)?;
            }
            Ok(backend)
        });
        match started {
            Ok(backend) => {
                *active = Some(ActiveWatch {
                    id,
                    backend,
                    directories: BTreeMap::new(),
                    is_complete: false,
                });
            }
            Err(error) => *lock(&self.failure) = Some(error.to_string()),
        }
    }

    fn fail(&self, reason: String) {
        let mut active = lock(&self.shared.active);
        if active.take().is_some() {
            *lock(&self.failure) = Some(reason);
        }
    }

    fn is_watched(&self, directory: &Path) -> bool {
        let active = lock(&self.shared.active);
        let mut active = active.iter();
        active.any(|active| active.directories.contains_key(directory))
    }

    /// Watches a directory that the walk enters.
    pub(super) fn enter(&self, directory: &Path) {
        if self.shared.host.is_recursive || !self.watch(directory) {
            return;
        }
        // The walk had listed the directory already. A change since then has no event, but it
        // changed the time of the directory.
        let modified = std::fs::metadata(directory).and_then(|found| found.modified());
        let is_quiet = modified.is_ok_and(|modified| modified + COARSE_TIME < self.started);
        if !is_quiet {
            self.must_repeat.store(true, Ordering::Relaxed);
        }
    }

    /// Returns whether the directory was not watched before and is now.
    ///
    /// The watch is set again even if there is one. A directory that was moved or replaced can have
    /// lost it, because the system knows the directory and not its path.
    fn watch(&self, directory: &Path) -> bool {
        let mut guard = lock(&self.shared.active);
        let Some(active) = guard.as_mut() else {
            return false;
        };
        let is_new = match active.backend.watch(directory) {
            Ok(()) => {
                let known = active.directories.insert(directory.to_path_buf(), true);
                known != Some(true)
            }
            Err(WatchError::Skipped) => {
                active.directories.remove(directory);
                return false;
            }
            Err(WatchError::Failed(reason)) => {
                *guard = None;
                drop(guard);
                *lock(&self.failure) = Some(reason);
                return false;
            }
        };
        drop(guard);
        lock(&self.visited).insert(directory.to_path_buf());
        is_new
    }

    /// Ends the walk. If it has seen everything, directories that it did not enter are not watched
    /// any more.
    pub(super) fn finish(&self, has_seen_all: bool, follows_links: bool) -> WatchReport {
        let visited = std::mem::take(&mut *lock(&self.visited));
        let mut guard = lock(&self.shared.active);
        if has_seen_all
            && !self.shared.host.is_recursive
            && let Some(active) = guard.as_mut()
        {
            let mut has_stale = false;
            active.directories.retain(|directory, _| {
                let is_visited = visited.contains(directory);
                if !is_visited {
                    active.backend.unwatch(directory);
                    has_stale = true;
                }
                is_visited
            });
            // Two paths can lead to one directory, which has only one watch.
            if has_stale && follows_links {
                for directory in &visited {
                    let _ = active.backend.watch(directory);
                }
            }
        }
        let is_active = guard.is_some();
        let is_new = (guard.as_mut())
            .is_some_and(|active| !std::mem::replace(&mut active.is_complete, true));
        drop(guard);
        WatchReport {
            is_active,
            is_new,
            must_repeat: is_active && self.must_repeat.load(Ordering::Relaxed),
            failure: lock(&self.failure).take(),
        }
    }
}

/// Which kind of look a changed path needs.
#[derive(Debug, Eq, PartialEq)]
enum Look {
    Document(DocumentPath),
    Gone(DocumentPath),
    Scan,
    Reload,
    ReloadAndScan,
    /// Another file, which links can lead to.
    File(DocumentPath),
    /// Nothing that matters.
    Nothing,
}

impl Shared {
    /// Returns whether a directory was watched. It may be another one now, or lie elsewhere, so the
    /// next walk treats everything below the path as new.
    fn doubt_watch(&self, directory: &Path) -> bool {
        let mut active = lock(&self.active);
        let Some(ActiveWatch { directories, .. }) = active.as_mut() else {
            return false;
        };
        if !directories.contains_key(directory) {
            return false;
        }
        for (known, is_certain) in directories.iter_mut() {
            if known.starts_with(directory) {
                *is_certain = false;
            }
        }
        true
    }

    fn sort(&self, pending: Pending) -> WatchHints {
        let mut hints = WatchHints {
            is_overflow: pending.is_overflow,
            ..WatchHints::default()
        };
        if let Some((id, reason)) = pending.failure {
            let mut active = lock(&self.active);
            if active.as_ref().is_some_and(|active| active.id == id) {
                *active = None;
                hints.failure = Some(reason);
            }
        }
        let workspace = Arc::clone(&lock(&self.workspace));
        if pending.is_overflow {
            // Any directory may have been moved or replaced.
            self.doubt_watch(&workspace.root);
        }
        for path in pending.paths {
            let was_watched = self.doubt_watch(&path);
            match look_at(&workspace, &path, was_watched) {
                Look::Document(path) => {
                    hints.documents.insert(path);
                    // The file may have further paths through linked directories.
                    hints.must_scan |= workspace.rules.follow_symlinks;
                }
                Look::Gone(path) => {
                    hints.gone.insert(path);
                }
                Look::File(path) => {
                    hints.files.insert(path);
                }
                Look::Scan => hints.must_scan = true,
                Look::Reload => hints.must_reload = true,
                Look::ReloadAndScan => (hints.must_scan, hints.must_reload) = (true, true),
                Look::Nothing => {}
            }
        }
        hints
    }
}

fn look_at(workspace: &WorkspaceHandle, path: &Path, was_watched: bool) -> Look {
    let Ok(relative) = path.strip_prefix(&workspace.root) else {
        return Look::Nothing;
    };
    let Some(name) = relative.file_name() else {
        // The root itself was moved, deleted or closed.
        return Look::Scan;
    };
    if relative == Path::new(SHARED_CONFIG) || relative == Path::new(LOCAL_CONFIG) {
        return Look::Reload;
    }
    if relative == Path::new(CONFIG_DIR) {
        // Its watch may be gone with it.
        return Look::ReloadAndScan;
    }
    let is_inside_internal = relative.parent().is_some_and(|parent| {
        let mut segments = parent.iter();
        segments.any(is_internal_name)
    });
    if is_inside_internal {
        return Look::Nothing;
    }
    // These decide which files are documents, or whether there is a workspace at all.
    let is_rule =
        is_internal_name(name) || [GIT_IGNORE, SHARED_CONFIG].iter().any(|rule| name == *rule);
    if is_rule || was_watched {
        return Look::Scan;
    }
    let found = std::fs::symlink_metadata(path);
    let is_directory = match &found {
        Ok(found) if found.is_symlink() => workspace.rules.follow_symlinks && path.is_dir(),
        Ok(found) => found.is_dir(),
        Err(_) => false,
    };
    if is_directory {
        return if workspace.rules.may_enter(&workspace.root, path) {
            Look::Scan
        } else {
            Look::Nothing
        };
    }
    let Some(document) = document_path(workspace, path) else {
        return Look::Nothing;
    };
    // Rules that cannot be read are the business of the reader.
    if workspace.rules.lists(&workspace.root, &document) != Ok(false) {
        return Look::Document(document);
    }
    if found.is_err() {
        // It may have been a directory.
        return Look::Gone(document);
    }
    Look::File(document)
}

#[cfg(test)]
pub(crate) mod testing {
    use super::*;

    /// Accepts everything and never reports anything.
    struct Silent;

    impl WatchBackend for Silent {
        fn watch(&mut self, _: &Path) -> Result<(), WatchError> {
            Ok(())
        }
        fn unwatch(&mut self, _: &Path) {}
    }

    /// For tests that say themselves when to scan.
    pub(crate) fn silent() -> WatchHost {
        WatchHost {
            start: Arc::new(|_| Ok(Box::new(Silent))),
            is_recursive: true,
            is_remote: |_| false,
        }
    }

    /// Stands for a system without events. The test sends them itself.
    #[derive(Clone, Default)]
    pub(crate) struct FakeWatcher(Arc<Mutex<FakeState>>);

    #[derive(Default)]
    struct FakeState {
        sink: Option<Arc<WatchSink>>,
        watched: BTreeSet<PathBuf>,
        starts: usize,
        /// Reason for which nothing can be started.
        refusal: Option<String>,
        /// Most directories that can be watched.
        limit: Option<usize>,
    }

    struct FakeBackend(FakeWatcher);

    impl WatchBackend for FakeBackend {
        fn watch(&mut self, directory: &Path) -> Result<(), WatchError> {
            let mut state = lock(&self.0.0);
            if !directory.is_dir() {
                return Err(WatchError::Skipped);
            }
            if state
                .limit
                .is_some_and(|limit| state.watched.len() >= limit)
            {
                return Err(WatchError::Failed("no more".to_owned()));
            }
            state.watched.insert(directory.to_path_buf());
            Ok(())
        }
        fn unwatch(&mut self, directory: &Path) {
            lock(&self.0.0).watched.remove(directory);
        }
    }

    impl Drop for FakeBackend {
        fn drop(&mut self) {
            let mut state = lock(&self.0.0);
            state.sink = None;
            state.watched.clear();
        }
    }

    impl FakeWatcher {
        pub(crate) fn host(&self) -> WatchHost {
            let watcher = self.clone();
            WatchHost {
                start: Arc::new(move |sink| {
                    let mut state = lock(&watcher.0);
                    state.starts += 1;
                    if let Some(reason) = &state.refusal {
                        return Err(WatchError::Failed(reason.clone()));
                    }
                    state.sink = Some(Arc::new(sink));
                    Ok(Box::new(FakeBackend(watcher.clone())))
                }),
                is_recursive: false,
                is_remote: |_| false,
            }
        }

        /// Sends a signal as the system would. Nothing happens without a watcher.
        pub(crate) fn send(&self, signal: WatchSignal) {
            let sink = lock(&self.0).sink.clone();
            if let Some(sink) = sink {
                sink(signal);
            }
        }

        pub(crate) fn refuse(&self, reason: Option<&str>) {
            lock(&self.0).refusal = reason.map(str::to_owned);
        }

        pub(crate) fn limit(&self, limit: Option<usize>) {
            lock(&self.0).limit = limit;
        }

        /// Attempts to start a watcher.
        pub(crate) fn starts(&self) -> usize {
            lock(&self.0).starts
        }

        pub(crate) fn is_active(&self) -> bool {
            lock(&self.0).sink.is_some()
        }

        /// Watched directories relative to the root.
        pub(crate) fn watched(&self, root: &Path) -> Vec<String> {
            let state = lock(&self.0);
            let watched = state.watched.iter();
            watched
                .map(|path| {
                    let relative = path.strip_prefix(root).unwrap();
                    relative.to_string_lossy().into_owned()
                })
                .collect()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::util::testing::TempDir;
    use crate::workspace::testing::{RealFs, workspace_of};

    #[test]
    fn a_path_waits_once_and_too_many_become_a_loss() {
        let queue = HintQueue::default();
        for _ in 0..3 {
            queue.push(1, WatchSignal::Changed("/w/a.md".into()));
        }
        assert_eq!(queue.take().unwrap().paths.len(), 1);
        for number in 0..=MAX_HINTS {
            queue.push(1, WatchSignal::Changed(format!("/w/{number}.md").into()));
        }
        queue.push(1, WatchSignal::Changed("/w/a.md".into()));
        let pending = queue.take().unwrap();
        assert!(pending.is_overflow && pending.paths.is_empty());
        // The next one is not affected.
        queue.push(1, WatchSignal::Changed("/w/a.md".into()));
        assert!(!queue.take().unwrap().is_overflow);
        queue.push(1, WatchSignal::Lost);
        queue.close();
        assert!(queue.take().is_none());
    }

    #[test]
    fn every_path_leads_to_the_right_look() {
        let directory = TempDir::new();
        directory.write(".mdctrl/config/local.toml", "");
        directory.write("mdctrl.toml", "");
        directory.write("a.md", "");
        directory.write("notes.txt", "");
        directory.write("sub/b.md", "");
        std::fs::create_dir(directory.path().join(".git")).unwrap();
        directory.write(".gitignore", "out/\n");
        directory.write("out/c.md", "");
        let workspace = workspace_of(directory.path(), Arc::new(RealFs));
        let look = |name: &str| look_at(&workspace, &directory.path().join(name), false);
        let document = |name: &str| DocumentPath::new(name).unwrap();
        for (name, expected) in [
            ("a.md", Look::Document(document("a.md"))),
            ("gone.md", Look::Document(document("gone.md"))),
            ("sub/b.md", Look::Document(document("sub/b.md"))),
            ("notes.txt", Look::File(document("notes.txt"))),
            ("gone", Look::Gone(document("gone"))),
            ("sub", Look::Scan),
            ("out", Look::Nothing),
            ("out/c.md", Look::File(document("out/c.md"))),
            ("", Look::Scan),
            ("mdctrl.toml", Look::Reload),
            (".mdctrl/config/local.toml", Look::Reload),
            (".mdctrl/config", Look::ReloadAndScan),
            (".mdctrl/config/other.toml", Look::Nothing),
            (".mdctrl/history/history.db", Look::Nothing),
            (".mdctrl", Look::Scan),
            (".git", Look::Scan),
            (".git/index", Look::Nothing),
            (".gitignore", Look::Scan),
            ("sub/.gitignore", Look::Scan),
            ("sub/mdctrl.toml", Look::Scan),
            ("sub/.mdctrl", Look::Scan),
        ] {
            assert_eq!(look(name), expected, "{name}");
        }
        assert_eq!(look_at(&workspace, Path::new("/"), false), Look::Nothing);
        // It was a directory, whatever it is now.
        let gone = directory.path().join("gone.md");
        assert_eq!(look_at(&workspace, &gone, true), Look::Scan);
    }
}
