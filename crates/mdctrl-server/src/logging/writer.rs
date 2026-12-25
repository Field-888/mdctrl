//! The queue between the server and the log file, and the thread that empties it.

use std::collections::VecDeque;
use std::path::Path;
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, OnceLock, PoisonError};
use std::time::{Duration, Instant};

use mdctrl_core::workspace::{LogFormat, LoggingConfig};
use mdctrl_protocol::Timestamp;

use super::layer::{Fields, Record};
use super::redact::Cleaner;
use super::rotate::{FileError, LogFile};
use super::{Level, Log};
use crate::assembly::Threads;
use crate::util::Clock;
use crate::workspace::{Anchor, Fs};

pub(crate) const LOG_THREAD: &str = "mdctrl-log";

/// Sizes and times, smaller in tests.
#[derive(Clone, Copy, Debug)]
pub(super) struct Limits {
    /// Records that are kept before the workspace is locked.
    pub buffered: usize,
    /// Lines that wait for the thread.
    pub queued: usize,
    /// Largest file in bytes.
    pub file_bytes: u64,
    /// Pause after a failure.
    pub retry: Duration,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            buffered: 256,
            queued: 4096,
            file_bytes: 10 * 1024 * 1024,
            retry: Duration::from_secs(60),
        }
    }
}

/// Where the log of a locked workspace is written.
pub(crate) struct LogPlace {
    pub fs: Arc<dyn Fs>,
    pub anchor: Anchor,
    /// The same as in `server.json`.
    pub instance_id: String,
}

/// Finished line and the kind of file that it belongs to.
#[derive(Clone, Debug)]
pub(super) struct Line {
    pub format: LogFormat,
    pub text: String,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Phase {
    /// The workspace is not locked yet.
    Buffering,
    Open,
    /// The thread writes what is left and ends.
    Stopping,
    /// Nobody writes.
    Closed,
}

struct State {
    phase: Phase,
    buffered: Vec<Record>,
    lines: VecDeque<Line>,
    /// Records that found no space.
    dropped: u64,
}

/// What does not change after the start.
struct Identity {
    cleaner: Cleaner,
    instance_id: String,
}

/// Receives the records of one server. Never waits for the disk.
pub(super) struct Outlet {
    clock: Arc<dyn Clock>,
    limits: Limits,
    level: AtomicU8,
    /// Format, as its position in [`FORMATS`].
    format: AtomicU8,
    identity: OnceLock<Identity>,
    state: Mutex<State>,
    changed: Condvar,
}

const FORMATS: [LogFormat; 2] = [LogFormat::Text, LogFormat::Json];

struct Work {
    lines: Vec<Line>,
    dropped: u64,
    is_last: bool,
}

impl Outlet {
    pub(super) fn new(clock: Arc<dyn Clock>, limits: Limits) -> Self {
        Self {
            clock,
            limits,
            // Until the configuration is known, everything is kept and sorted out later.
            level: AtomicU8::new(Level::Trace as u8),
            format: AtomicU8::new(0),
            identity: OnceLock::new(),
            state: Mutex::new(State {
                phase: Phase::Buffering,
                buffered: Vec::new(),
                lines: VecDeque::new(),
                dropped: 0,
            }),
            changed: Condvar::new(),
        }
    }

    fn state(&self) -> MutexGuard<'_, State> {
        // No code that can panic runs while the state is locked.
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub(super) fn now(&self) -> Timestamp {
        self.clock.now()
    }

    pub(super) fn configure(&self, level: Option<Level>, format: LogFormat) {
        let level = level.unwrap_or(Level::Info);
        self.level.store(level as u8, Ordering::Relaxed);
        self.format
            .store(u8::from(format == LogFormat::Json), Ordering::Relaxed);
    }

    pub(super) fn is_wanted(&self, level: Level) -> bool {
        level as u8 <= self.level.load(Ordering::Relaxed)
    }

    /// Accepts a record, or counts it when there is no space.
    pub(super) fn push(&self, record: Record) {
        if self.identity.get().is_none() {
            let mut state = self.state();
            if state.phase == Phase::Buffering {
                if state.buffered.len() < self.limits.buffered {
                    state.buffered.push(record);
                } else {
                    state.dropped += 1;
                }
                return;
            }
        }
        // The log may have been opened since the first look. Without an identity it is closed.
        let Some(identity) = self.identity.get() else {
            return;
        };
        // Cleaning takes time, so it happens before the state is locked.
        let line = self.line(record, identity);
        let mut state = self.state();
        self.queue(&mut state, line);
        drop(state);
        self.changed.notify_one();
    }

    fn queue(&self, state: &mut State, line: Line) {
        if state.phase != Phase::Open {
            return;
        }
        if state.lines.len() < self.limits.queued {
            state.lines.push_back(line);
        } else {
            state.dropped += 1;
        }
    }

    fn line(&self, record: Record, identity: &Identity) -> Line {
        let format = usize::from(self.format.load(Ordering::Relaxed));
        let format = FORMATS.get(format).copied().unwrap_or(LogFormat::Text);
        let text = record.into_line(&identity.cleaner, &identity.instance_id, format);
        Line { format, text }
    }

    /// Queues what was kept so far. The settings are known by now.
    fn open(&self, root: &Path, instance_id: String) {
        let mut state = self.state();
        let identity = self.identity.get_or_init(|| Identity {
            cleaner: Cleaner::new(root),
            instance_id,
        });
        state.phase = Phase::Open;
        for record in std::mem::take(&mut state.buffered) {
            if self.is_wanted(record.level) {
                let line = self.line(record, identity);
                self.queue(&mut state, line);
            }
        }
        drop(state);
        self.changed.notify_one();
    }

    fn close(&self, phase: Phase) {
        let mut state = self.state();
        state.phase = match state.phase {
            // There is no thread that could write anything.
            Phase::Buffering | Phase::Closed => Phase::Closed,
            _ => phase,
        };
        if state.phase == Phase::Closed {
            state.buffered.clear();
            state.lines.clear();
        }
        drop(state);
        self.changed.notify_one();
    }

    /// Waits for lines, at most until the given time.
    fn take(&self, until: Option<Instant>) -> Work {
        let mut state = self.state();
        loop {
            let is_waiting = match state.phase {
                // The thread can be here before the log is open.
                Phase::Buffering => true,
                Phase::Open => state.lines.is_empty() && state.dropped == 0,
                Phase::Stopping | Phase::Closed => false,
            };
            if !is_waiting {
                break;
            }
            let Some(until) = until else {
                let waited = self.changed.wait(state);
                state = waited.unwrap_or_else(PoisonError::into_inner);
                continue;
            };
            let rest = until.saturating_duration_since(Instant::now());
            if rest.is_zero() {
                break;
            }
            let waited = self.changed.wait_timeout(state, rest);
            state = waited.unwrap_or_else(PoisonError::into_inner).0;
        }
        Work {
            lines: state.lines.drain(..).collect(),
            dropped: std::mem::take(&mut state.dropped),
            is_last: state.phase != Phase::Open,
        }
    }

    /// Line that tells how many records are missing.
    fn gap(&self, count: u64) -> Option<Line> {
        let record = Record {
            at: self.now(),
            level: Level::Warn,
            target: "mdctrl_server::logging".to_owned(),
            message: "logging.dropped".to_owned(),
            fields: Fields {
                dropped: Some(count),
                ..Fields::default()
            },
        };
        let identity = self.identity.get()?;
        Some(self.line(record, identity))
    }
}

/// How the log ended.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum LogEnd {
    Written,
    /// Records are missing at the end.
    Failed,
    /// The thread still runs and may write later.
    Stuck,
}

/// Owner of the log of one server. Dropping it ends the log without waiting.
pub(crate) struct LogHandle {
    log: Log,
    outlet: Arc<Outlet>,
    /// Apart from the threads of the server, because this one ends after all of them.
    threads: Threads,
    is_failed: Arc<Mutex<bool>>,
}

impl LogHandle {
    pub(super) fn new(log: Log, outlet: Arc<Outlet>) -> Self {
        Self {
            log,
            outlet,
            threads: Threads::default(),
            is_failed: Arc::default(),
        }
    }

    pub(crate) fn log(&self) -> &Log {
        &self.log
    }

    /// Starts to write. Call this only while the workspace is locked.
    ///
    /// Without a thread there is no log, which is no reason to stop the server.
    pub(crate) fn open(&self, place: LogPlace, config: &LoggingConfig) {
        self.log.reload(config);
        let outlet = Arc::clone(&self.outlet);
        let root = place.anchor.root().to_path_buf();
        let instance_id = place.instance_id.clone();
        let is_failed = Arc::clone(&self.is_failed);
        // The thread waits for the first line, which is queued only when there is a thread.
        let started = self.threads.spawn(LOG_THREAD, {
            let outlet = Arc::clone(&outlet);
            move || {
                let file = LogFile::new(place, outlet.limits.file_bytes);
                let is_complete = Writer::new(file, &outlet).run();
                *is_failed.lock().unwrap_or_else(PoisonError::into_inner) = !is_complete;
            }
        });
        match started {
            Ok(()) => outlet.open(&root, instance_id),
            Err(_) => outlet.close(Phase::Closed),
        }
    }

    /// Writes what is left and waits for the thread, at most until the deadline.
    pub(crate) fn stop(self, deadline: Instant) -> LogEnd {
        self.outlet.close(Phase::Stopping);
        let outcome = self.threads.wait(deadline);
        let is_failed = self.is_failed.lock().is_ok_and(|is_failed| *is_failed);
        if !outcome.stuck.is_empty() {
            LogEnd::Stuck
        } else if is_failed || !outcome.panicked.is_empty() {
            LogEnd::Failed
        } else {
            LogEnd::Written
        }
    }
}

impl Drop for LogHandle {
    fn drop(&mut self) {
        self.outlet.close(Phase::Stopping);
    }
}

struct Writer<'a> {
    file: LogFile,
    outlet: &'a Outlet,
    /// Records that are lost and not yet mentioned in the file.
    dropped: u64,
    /// Nothing is written before this time.
    retry_at: Option<Instant>,
}

impl<'a> Writer<'a> {
    fn new(file: LogFile, outlet: &'a Outlet) -> Self {
        Self {
            file,
            outlet,
            dropped: 0,
            retry_at: None,
        }
    }

    /// Returns whether everything was written at the end.
    fn run(mut self) -> bool {
        self.file.remove_old(&self.outlet.now());
        loop {
            let work = self.outlet.take(self.retry_at);
            self.dropped += work.dropped;
            let is_waiting = self.retry_at.is_some_and(|at| at > Instant::now());
            // The end is the last chance, so it does not wait.
            let result = if is_waiting && !work.is_last {
                self.dropped += count(&work.lines);
                Ok(())
            } else {
                self.write(&work.lines)
            };
            if work.is_last {
                // A workspace without this directory does not want a log.
                let is_complete = matches!(result, Ok(()) | Err(FileError::NoDirectory));
                return self.file.sync().is_ok() && is_complete;
            }
        }
    }

    fn write(&mut self, lines: &[Line]) -> Result<(), FileError> {
        let mut written = 0;
        let mut result = self.file.append(lines, &mut written);
        self.dropped += count(&lines[written..]);
        if result.is_ok()
            && self.dropped > 0
            && let Some(gap) = self.outlet.gap(self.dropped)
        {
            result = self.file.append(&[gap], &mut written);
            if result.is_ok() {
                self.dropped = 0;
            }
        }
        self.retry_at = match result {
            Ok(()) => None,
            Err(_) => Some(Instant::now() + self.outlet.limits.retry),
        };
        result
    }
}

fn count(lines: &[Line]) -> u64 {
    u64::try_from(lines.len()).unwrap_or(u64::MAX)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::util::SystemClock;

    /// The thread can be faster than the one that has started it.
    #[test]
    fn the_thread_waits_until_the_log_is_open() {
        let outlet = Outlet::new(Arc::new(SystemClock), Limits::default());
        outlet.push(Record {
            at: outlet.now(),
            level: Level::Info,
            target: "test".to_owned(),
            message: "early".to_owned(),
            fields: Fields::default(),
        });
        std::thread::scope(|scope| {
            let work = scope.spawn(|| outlet.take(None));
            std::thread::sleep(Duration::from_millis(50));
            assert!(!work.is_finished());
            outlet.open(Path::new("/w"), "1".to_owned());
            let work = work.join().unwrap();
            assert_eq!((work.lines.len(), work.is_last), (1, false));
        });
    }
}
