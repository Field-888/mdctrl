//! Threads of a server and the queues that feed them.
//!
//! One rule excludes deadlocks: the dispatcher never waits for another thread while it serves,
//! and every other thread may wait for the dispatcher. Work that does not fit into a queue stays
//! with the dispatcher until the thread reports that it has finished something.

use std::collections::VecDeque;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::{Receiver, SyncSender, TrySendError, sync_channel};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::thread::{Builder, JoinHandle};
use std::time::Instant;

use mdctrl_core::ErrorReport;

use crate::dispatch::{InternalCommand, WorkerInbox, WorkerMessage, internal};
use crate::logging::Log;

/// Capacity of the dispatcher queue.
pub(crate) const CORE_CAPACITY: usize = 1024;
/// Most follow-up commands that run before the next message is received.
pub(crate) const FOLLOW_UPS_PER_ROUND: usize = 256;
/// Name of the dispatcher thread.
pub(crate) const DISPATCH_THREAD: &str = "mdctrl-dispatch";
/// Threads that read documents.
pub(crate) const READ_THREADS: usize = 2;
/// Most threads that parse documents. One processor is left for the dispatcher.
const MAX_PARSE_THREADS: usize = 4;
/// Threads for layout, slicing and read-only database queries.
pub(crate) const QUERY_THREADS: usize = 2;
pub(crate) const QUERY_CAPACITY: usize = 64;

/// Number of threads that parse documents on this computer.
pub(crate) fn parse_threads() -> usize {
    let processors = std::thread::available_parallelism().map_or(1, usize::from);
    processors.saturating_sub(1).clamp(1, MAX_PARSE_THREADS)
}

struct Entry {
    name: String,
    handle: Option<JoinHandle<()>>,
    is_running: bool,
}

#[derive(Default)]
struct Shared {
    entries: Mutex<Vec<Entry>>,
    changed: Condvar,
    workers: AtomicUsize,
    log: Log,
}

impl Shared {
    fn entries(&self) -> MutexGuard<'_, Vec<Entry>> {
        // The list stays consistent even if a holder panicked.
        self.entries.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// Register of every thread that may use the workspace.
///
/// The workspace lock may be released only after all of them have ended.
#[derive(Clone, Default)]
pub(crate) struct Threads(Arc<Shared>);

/// Names of the threads that did not end regularly.
#[derive(Debug, Default, Eq, PartialEq)]
pub(crate) struct WaitOutcome {
    /// Still running at the deadline.
    pub stuck: Vec<String>,
    pub panicked: Vec<String>,
}

/// Marks the thread as ended, also after a panic.
struct EndGuard {
    shared: Arc<Shared>,
    index: usize,
}

impl Drop for EndGuard {
    fn drop(&mut self) {
        if let Some(entry) = self.shared.entries().get_mut(self.index) {
            entry.is_running = false;
        }
        self.shared.changed.notify_all();
    }
}

/// Reports the end of a worker to the dispatcher, also after a panic.
struct StopReport(WorkerInbox);

impl Drop for StopReport {
    fn drop(&mut self) {
        self.0.send(WorkerMessage::Stopped);
    }
}

impl Threads {
    /// Creates a register whose threads report panics to this log.
    pub(crate) fn new(log: Log) -> Self {
        Self(Arc::new(Shared {
            log,
            ..Shared::default()
        }))
    }

    /// Starts a thread and registers it.
    pub(crate) fn spawn(
        &self,
        name: &str,
        body: impl FnOnce() + Send + 'static,
    ) -> Result<(), ErrorReport> {
        // Registered first, so that no thread ever runs unnoticed.
        let index = {
            let mut entries = self.0.entries();
            entries.push(Entry {
                name: name.to_owned(),
                handle: None,
                is_running: true,
            });
            entries.len() - 1
        };
        let guard = EndGuard {
            shared: Arc::clone(&self.0),
            index,
        };
        let log = self.0.log.clone();
        // A failed start drops the closure and with it the guard.
        let handle = Builder::new()
            .name(name.to_owned())
            .spawn(move || {
                // Declared first, so it is dropped after everything the body owns.
                let _guard = guard;
                log.watch_thread();
                body();
            })
            .map_err(internal)?;
        if let Some(entry) = self.0.entries().get_mut(index) {
            entry.handle = Some(handle);
        }
        Ok(())
    }

    /// Starts a thread that sends [`WorkerMessage::Stopped`] when it ends.
    pub(crate) fn spawn_worker(
        &self,
        name: &str,
        inbox: WorkerInbox,
        body: impl FnOnce(&WorkerInbox) + Send + 'static,
    ) -> Result<(), ErrorReport> {
        self.spawn(name, move || {
            let report = StopReport(inbox);
            body(&report.0);
        })?;
        self.0.workers.fetch_add(1, Ordering::Relaxed);
        Ok(())
    }

    /// Number of workers started so far. Each of them reports its end exactly once.
    pub(crate) fn workers(&self) -> usize {
        self.0.workers.load(Ordering::Relaxed)
    }

    /// Waits until every thread has ended, at most until the deadline.
    pub(crate) fn wait(&self, deadline: Instant) -> WaitOutcome {
        let mut entries = self.0.entries();
        while entries.iter().any(|entry| entry.is_running) {
            let Some(rest) = deadline.checked_duration_since(Instant::now()) else {
                break;
            };
            let waited = self.0.changed.wait_timeout(entries, rest);
            entries = waited.unwrap_or_else(PoisonError::into_inner).0;
        }
        let mut outcome = WaitOutcome::default();
        for entry in entries.iter_mut() {
            if entry.is_running {
                outcome.stuck.push(entry.name.clone());
            } else if let Some(handle) = entry.handle.take()
                && handle.join().is_err()
            {
                outcome.panicked.push(entry.name.clone());
            }
        }
        outcome
    }
}

/// Threads that take tasks from one bounded queue.
///
/// Owned by the dispatcher. Dropping the pool ends its threads after their current task. Tasks that
/// did not start yet are dropped without a report, because their receiver is gone as well.
///
/// `work` must report the end of every task, also after a panic. Use [`report_end`] for that. A
/// thread never ends because of a task, so tasks in the queue are never lost while the pool exists.
pub(crate) struct WorkerPool<T> {
    sender: SyncSender<T>,
    backlog: VecDeque<T>,
    /// A closed channel still hands out what is in it, so the threads need to be told.
    is_closed: Arc<AtomicBool>,
}

impl<T> Drop for WorkerPool<T> {
    fn drop(&mut self) {
        self.is_closed.store(true, Ordering::Relaxed);
    }
}

impl<T: Send + 'static> WorkerPool<T> {
    pub(crate) fn start(
        threads: &Threads,
        name: &str,
        count: usize,
        capacity: usize,
        inbox: &WorkerInbox,
        work: impl Fn(T, &WorkerInbox) + Send + Sync + 'static,
    ) -> Result<Self, ErrorReport> {
        let (sender, receiver) = sync_channel(capacity);
        let receiver = Arc::new(Mutex::new(receiver));
        let work = Arc::new(work);
        let is_closed = Arc::new(AtomicBool::new(false));
        for number in 1..=count {
            let (receiver, work) = (Arc::clone(&receiver), Arc::clone(&work));
            let is_closed = Arc::clone(&is_closed);
            threads.spawn_worker(&format!("{name}-{number}"), inbox.clone(), move |inbox| {
                while let Some(task) = next_task(&receiver) {
                    if is_closed.load(Ordering::Relaxed) {
                        break;
                    }
                    let _ = catch_unwind(AssertUnwindSafe(|| work(task, inbox)));
                }
            })?;
        }
        Ok(Self {
            sender,
            backlog: VecDeque::new(),
            is_closed,
        })
    }

    /// Queues a task without waiting. Tasks start in the order of submission.
    pub(crate) fn submit(&mut self, task: T) {
        self.backlog.push_back(task);
        self.pump();
    }

    /// Moves waiting tasks into the queue, as far as it has space. Called after a thread has reported a result.
    pub(crate) fn pump(&mut self) {
        while let Some(task) = self.backlog.pop_front() {
            match self.sender.try_send(task) {
                Ok(()) => {}
                Err(TrySendError::Full(task)) => {
                    self.backlog.push_front(task);
                    return;
                }
                // Only a pool without threads gets here. Keeping tasks would only use memory.
                Err(TrySendError::Disconnected(_)) => {
                    self.backlog.clear();
                    return;
                }
            }
        }
    }

    /// Drops waiting tasks that nobody needs any more.
    pub(crate) fn retain(&mut self, is_needed: impl FnMut(&T) -> bool) {
        self.backlog.retain(is_needed);
    }

    #[cfg(test)]
    pub(crate) fn backlog(&self) -> usize {
        self.backlog.len()
    }
}

/// How urgent a task is.
#[derive(Clone, Copy, Debug, Default, Eq, Ord, PartialEq, PartialOrd)]
pub(crate) enum Priority {
    /// Scans and other work that nobody waits for.
    #[default]
    Background,
    /// A request waits for the result.
    Interactive,
}

struct Tasks<T> {
    interactive: VecDeque<T>,
    background: VecDeque<T>,
    /// Background tasks that threads work on now.
    running: usize,
    is_closed: bool,
}

struct Queues<T> {
    tasks: Mutex<Tasks<T>>,
    changed: Condvar,
}

impl<T> Queues<T> {
    fn tasks(&self) -> MutexGuard<'_, Tasks<T>> {
        // The queues stay consistent, because no code of a task runs while they are locked.
        self.tasks.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Waits for a task. `None` when the pool is gone.
    fn next(&self, max_background: usize) -> Option<(T, Priority)> {
        let mut tasks = self.tasks();
        loop {
            if tasks.is_closed {
                return None;
            }
            if let Some(task) = tasks.interactive.pop_front() {
                return Some((task, Priority::Interactive));
            }
            if tasks.running < max_background
                && let Some(task) = tasks.background.pop_front()
            {
                tasks.running += 1;
                return Some((task, Priority::Background));
            }
            let waited = self.changed.wait(tasks);
            tasks = waited.unwrap_or_else(PoisonError::into_inner);
        }
    }

    fn end(&self, priority: Priority) {
        if priority == Priority::Background {
            self.tasks().running -= 1;
            self.changed.notify_one();
        }
    }
}

/// Threads that take urgent tasks first.
///
/// The rules of [`WorkerPool`] apply to `work` as well. The queues have no limit of their own, so
/// the owner decides how much it submits.
pub(crate) struct PriorityPool<T>(Arc<Queues<T>>);

impl<T> Drop for PriorityPool<T> {
    fn drop(&mut self) {
        let mut tasks = self.0.tasks();
        tasks.is_closed = true;
        tasks.interactive.clear();
        tasks.background.clear();
        drop(tasks);
        self.0.changed.notify_all();
    }
}

impl<T: Send + 'static> PriorityPool<T> {
    /// At most `max_background` threads work on background tasks at the same time.
    pub(crate) fn start(
        threads: &Threads,
        name: &str,
        count: usize,
        max_background: usize,
        inbox: &WorkerInbox,
        work: impl Fn(T, &WorkerInbox) + Send + Sync + 'static,
    ) -> Result<Self, ErrorReport> {
        let pool = Self(Arc::new(Queues {
            tasks: Mutex::new(Tasks {
                interactive: VecDeque::new(),
                background: VecDeque::new(),
                running: 0,
                is_closed: false,
            }),
            changed: Condvar::new(),
        }));
        let work = Arc::new(work);
        for number in 1..=count {
            let (queues, work) = (Arc::clone(&pool.0), Arc::clone(&work));
            threads.spawn_worker(&format!("{name}-{number}"), inbox.clone(), move |inbox| {
                while let Some((task, priority)) = queues.next(max_background) {
                    let _ = catch_unwind(AssertUnwindSafe(|| work(task, inbox)));
                    queues.end(priority);
                }
            })?;
        }
        Ok(pool)
    }

    pub(crate) fn submit(&self, task: T, priority: Priority) {
        let mut tasks = self.0.tasks();
        match priority {
            Priority::Interactive => tasks.interactive.push_back(task),
            Priority::Background => tasks.background.push_back(task),
        }
        drop(tasks);
        // The thread that wakes up may not be allowed to take a background task, but then all
        // threads that are allowed to are busy and look again when they are done.
        self.0.changed.notify_one();
    }

    /// Makes a background task urgent, unless it was started already.
    pub(crate) fn promote(&self, matches: impl Fn(&T) -> bool) {
        let mut tasks = self.0.tasks();
        if let Some(index) = tasks.background.iter().position(matches)
            && let Some(task) = tasks.background.remove(index)
        {
            tasks.interactive.push_back(task);
            drop(tasks);
            self.0.changed.notify_one();
        }
    }

    /// Removes a task that was not started yet. Returns whether there was one.
    pub(crate) fn cancel(&self, matches: impl Fn(&T) -> bool) -> bool {
        let mut tasks = self.0.tasks();
        let before = tasks.interactive.len() + tasks.background.len();
        tasks.interactive.retain(|task| !matches(task));
        tasks.background.retain(|task| !matches(task));
        tasks.interactive.len() + tasks.background.len() < before
    }

    /// Takes the next task away from the threads. For pools without threads.
    #[cfg(test)]
    pub(crate) fn take(&self) -> Option<T> {
        let mut tasks = self.0.tasks();
        let urgent = tasks.interactive.pop_front();
        urgent.or_else(|| tasks.background.pop_front())
    }
}

/// Does the work of one task and reports its end exactly once, also after a panic.
///
/// Everything that can fail belongs into `work`, such as another look at the file system. `failed`
/// describes the end after a panic and uses only what is in memory, because whatever made the work
/// panic can do so again. `None` means that nobody waits for this task any more.
pub(crate) fn report_end<M: InternalCommand + Send + 'static>(
    inbox: &WorkerInbox,
    log: &Log,
    work: impl FnOnce() -> Option<M>,
    failed: impl FnOnce() -> M,
) {
    let result = catch_unwind(AssertUnwindSafe(work));
    let has_panicked = result.is_err();
    if let Some(message) = result.unwrap_or_else(|_| Some(failed())) {
        let name = message.name();
        inbox.send(WorkerMessage::Command(Box::new(message)));
        if has_panicked {
            log.error(&format!("the work for {name} panicked"));
        }
    }
}

fn next_task<T>(receiver: &Mutex<Receiver<T>>) -> Option<T> {
    let receiver = receiver.lock().unwrap_or_else(PoisonError::into_inner);
    receiver.recv().ok()
}
