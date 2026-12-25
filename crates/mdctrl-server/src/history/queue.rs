//! Observations on their way from the dispatcher to the history thread.

use std::collections::{BTreeMap, VecDeque};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use mdctrl_protocol::{DocumentPath, Timestamp};

use super::HistoryInput;

/// Most observations in one transaction.
pub(super) const BATCH: usize = 64;
/// How long the first observation of a transaction waits for others.
const GATHER: Duration = Duration::from_millis(20);

#[derive(Default)]
struct State {
    inputs: VecDeque<HistoryInput>,
    touches: BTreeMap<DocumentPath, Timestamp>,
    is_stopped: bool,
}

/// Work that the thread takes at once.
#[derive(Debug, Default)]
pub(super) struct Work {
    /// In the order in which they were made, at most [`BATCH`].
    pub inputs: Vec<HistoryInput>,
    /// Documents that were seen again after their last observation.
    pub touches: BTreeMap<DocumentPath, Timestamp>,
    /// Nothing follows.
    pub is_last: bool,
}

/// Queue between the two threads. The dispatcher never waits for space or for the thread.
#[derive(Clone, Default)]
pub(super) struct HistoryQueue(Arc<(Mutex<State>, Condvar)>);

impl HistoryQueue {
    fn state(&self) -> MutexGuard<'_, State> {
        // No code that can panic runs while the state is locked.
        self.0.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn change(&self, change: impl FnOnce(&mut State)) {
        change(&mut self.state());
        self.0.1.notify_one();
    }

    pub(super) fn push(&self, input: HistoryInput) {
        self.change(|state| {
            // The observation is newer.
            state.touches.remove(&input.path);
            state.inputs.push_back(input);
        });
    }

    pub(super) fn touch(&self, path: &DocumentPath, at: &Timestamp) {
        self.change(|state| {
            state.touches.insert(path.clone(), at.clone());
        });
    }

    /// Lets the thread end after everything that is in the queue.
    pub(super) fn stop(&self) {
        self.change(|state| state.is_stopped = true);
    }

    /// Waits for work, at most until the given time.
    pub(super) fn take(&self, until: Option<Instant>) -> Work {
        let mut state = self.wait(self.state(), until, |state| {
            state.inputs.is_empty() && state.touches.is_empty() && !state.is_stopped
        });
        if !state.inputs.is_empty() {
            let until = Some(Instant::now() + GATHER);
            state = self.wait(state, until, |state| {
                state.inputs.len() < BATCH && !state.is_stopped
            });
        }
        let count = state.inputs.len().min(BATCH);
        let inputs = state.inputs.drain(..count).collect();
        Work {
            inputs,
            touches: std::mem::take(&mut state.touches),
            is_last: state.is_stopped && state.inputs.is_empty(),
        }
    }

    fn wait<'a>(
        &self,
        mut state: MutexGuard<'a, State>,
        until: Option<Instant>,
        is_waiting: impl Fn(&State) -> bool,
    ) -> MutexGuard<'a, State> {
        let changed = &self.0.1;
        while is_waiting(&state) {
            let Some(until) = until else {
                state = changed.wait(state).unwrap_or_else(PoisonError::into_inner);
                continue;
            };
            let rest = until.saturating_duration_since(Instant::now());
            if rest.is_zero() {
                break;
            }
            let waited = changed.wait_timeout(state, rest);
            state = waited.unwrap_or_else(PoisonError::into_inner).0;
        }
        state
    }
}
