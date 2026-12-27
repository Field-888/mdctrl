//! Observations on their way from the dispatcher to the history thread.

use std::collections::BTreeMap;
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use mdctrl_core::SeriesPolicy;
use mdctrl_protocol::{DocumentPath, Timestamp};

use super::HistoryInput;
use super::lag::{Omitted, Waiting};

/// Most observations in one transaction.
pub(super) const BATCH: usize = 64;
/// How long the first observation of a transaction waits for others.
const GATHER: Duration = Duration::from_millis(20);

#[derive(Default)]
struct State {
    inputs: Waiting,
    touches: BTreeMap<DocumentPath, Timestamp>,
    is_replay: bool,
    reconciled: Option<u64>,
    policy: Option<SeriesPolicy>,
    is_stopped: bool,
    /// The thread has ended because of a defect.
    is_closed: bool,
}

/// Work that the thread takes at once.
#[derive(Debug, Default)]
pub(super) struct Work {
    /// In the order in which they were made, at most [`BATCH`].
    pub inputs: Vec<HistoryInput>,
    pub omitted: Omitted,
    /// More observations are waiting. Touches, a finished round, another policy and the end come
    /// after them.
    pub has_more: bool,
    /// Documents that were seen again after their last observation.
    pub touches: BTreeMap<DocumentPath, Timestamp>,
    /// The time for another attempt has come.
    pub is_replay: bool,
    /// Every observation of this round has been handed over.
    pub reconciled: Option<u64>,
    /// Policy for the observations that follow.
    pub policy: Option<SeriesPolicy>,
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

    fn change<R>(&self, change: impl FnOnce(&mut State) -> R) -> R {
        let result = change(&mut self.state());
        self.0.1.notify_one();
        result
    }

    /// Returns `false` when the observation is not accepted.
    pub(super) fn push(&self, input: HistoryInput) -> bool {
        self.change(|state| {
            // The observation is newer.
            state.touches.remove(&input.path);
            !state.is_closed && state.inputs.push(input)
        })
    }

    pub(super) fn touch(&self, path: &DocumentPath, at: &Timestamp) {
        self.change(|state| {
            if !state.is_closed {
                state.touches.insert(path.clone(), at.clone());
            }
        });
    }

    pub(super) fn replay(&self) {
        self.change(|state| state.is_replay = true);
    }

    pub(super) fn reconciled(&self, round: u64) {
        self.change(|state| state.reconciled = Some(round));
    }

    pub(super) fn set_policy(&self, policy: SeriesPolicy) {
        self.change(|state| state.policy = Some(policy));
    }

    /// Lets the thread end after everything that is in the queue.
    pub(super) fn stop(&self) {
        self.change(|state| state.is_stopped = true);
    }

    /// Nobody takes anything any more.
    pub(super) fn close(&self) {
        self.change(|state| {
            *state = State {
                is_closed: true,
                ..State::default()
            };
        });
    }

    /// Waits for work, at most until the given time.
    pub(super) fn take(&self, until: Option<Instant>) -> Work {
        let mut state = self.wait(self.state(), until, |state| {
            state.inputs.is_empty()
                && state.touches.is_empty()
                && !state.is_replay
                && state.reconciled.is_none()
                && state.policy.is_none()
                && !state.is_stopped
        });
        if !state.inputs.is_empty() {
            let until = Some(Instant::now() + GATHER);
            state = self.wait(state, until, |state| {
                state.inputs.len() < BATCH && !state.is_stopped
            });
        }
        let mut work = Work {
            inputs: state.inputs.take(BATCH),
            omitted: state.inputs.take_omitted(),
            has_more: !state.inputs.is_empty(),
            is_replay: std::mem::take(&mut state.is_replay),
            ..Work::default()
        };
        if !work.has_more {
            work.touches = std::mem::take(&mut state.touches);
            work.reconciled = state.reconciled.take();
            work.policy = state.policy.take();
            work.is_last = state.is_stopped;
        }
        work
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::history::testing::{POLICY, present};

    fn at(millis: i64) -> Timestamp {
        Timestamp::from_unix_millis(millis).unwrap()
    }

    /// The last look at a document never becomes older.
    #[test]
    fn touches_follow_the_observations_before_them() {
        let queue = HistoryQueue::default();
        let path = |name| DocumentPath::new(name).unwrap();
        for name in ["a.md", "b.md"] {
            queue.touch(&path(name), &at(1));
        }
        for seq in 0..=BATCH as u64 {
            queue.push(present(seq, "a.md", "A", 2));
        }
        queue.touch(&path("b.md"), &at(3));
        queue.reconciled(1);
        queue.set_policy(POLICY);
        queue.stop();
        let first = queue.take(None);
        assert_eq!((first.inputs.len(), first.has_more), (BATCH, true));
        assert!(first.touches.is_empty() && first.reconciled.is_none() && !first.is_last);
        assert_eq!(first.policy, None);
        let second = queue.take(None);
        assert_eq!((second.inputs.len(), second.has_more), (1, false));
        // The observation of `a.md` is newer than its touch.
        assert_eq!(second.touches, BTreeMap::from([(path("b.md"), at(3))]));
        assert_eq!((second.reconciled, second.is_last), (Some(1), true));
        assert_eq!(second.policy, Some(POLICY));
    }

    #[test]
    fn nothing_is_kept_after_the_end() {
        let queue = HistoryQueue::default();
        queue.close();
        assert!(!queue.push(present(1, "a.md", "A", 1)));
        queue.touch(&DocumentPath::new("a.md").unwrap(), &at(1));
        let work = queue.take(Some(Instant::now()));
        assert!(work.inputs.is_empty() && work.touches.is_empty());
    }
}
