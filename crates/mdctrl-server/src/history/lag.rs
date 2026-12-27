//! Observations that are not recorded yet, in the order in which they were made.

use std::collections::{HashSet, VecDeque};

use super::HistoryInput;

/// Most observations that wait. More are not kept, and the whole workspace is compared later.
pub(super) const MAX_WAITING: usize = 4096;

/// Observations that were not kept one by one.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(super) struct Omitted {
    /// Replaced by a later observation of the same document.
    pub merged: u64,
    /// Not accepted. Only a comparison of the whole workspace makes up for them.
    pub deferred: u64,
}

impl Omitted {
    pub(super) fn add(&mut self, other: Self) {
        self.merged += other.merged;
        self.deferred += other.deferred;
    }
}

/// Bounded queue of observations.
#[derive(Default)]
pub(super) struct Waiting {
    entries: VecDeque<HistoryInput>,
    /// Number of observations at the front whose transaction may have taken effect. They are looked
    /// up together, so none of them is left out.
    uncertain: usize,
    omitted: Omitted,
    /// An observation was refused. The later ones are as well, until the queue is empty.
    is_full: bool,
}

impl Waiting {
    /// Adds an observation. Returns `false` when it is not kept.
    pub(super) fn push(&mut self, input: HistoryInput) -> bool {
        if self.entries.len() >= MAX_WAITING && !self.is_full {
            self.compact(&input);
            self.is_full = self.entries.len() >= MAX_WAITING;
        }
        if self.is_full {
            self.omitted.deferred += 1;
            return false;
        }
        self.entries.push_back(input);
        true
    }

    /// Keeps only the newest observation of every document. `next` is about to be added.
    fn compact(&mut self, next: &HistoryInput) {
        let before = self.entries.len();
        let mut rest = self.entries.split_off(self.uncertain);
        let mut paths = HashSet::from([next.path.as_str().to_owned()]);
        let mut kept: VecDeque<_> = VecDeque::with_capacity(rest.len());
        while let Some(input) = rest.pop_back() {
            if paths.insert(input.path.as_str().to_owned()) {
                kept.push_front(input);
            }
        }
        self.entries.append(&mut kept);
        let merged = before - self.entries.len();
        self.omitted.merged += u64::try_from(merged).unwrap_or(u64::MAX);
    }

    /// First observations, at most `limit`.
    pub(super) fn front(&self, limit: usize) -> Vec<HistoryInput> {
        self.entries.iter().take(limit).cloned().collect()
    }

    /// Removes observations from the front. Those that are still there count as not written.
    pub(super) fn take(&mut self, count: usize) -> Vec<HistoryInput> {
        self.uncertain = 0;
        let count = count.min(self.entries.len());
        let taken = self.entries.drain(..count).collect();
        self.is_full &= !self.entries.is_empty();
        taken
    }

    pub(super) fn uncertain(&self) -> usize {
        self.uncertain
    }

    /// Marks observations at the front whose transaction may have taken effect.
    pub(super) fn set_uncertain(&mut self, count: usize) {
        self.uncertain = count;
    }

    pub(super) fn len(&self) -> usize {
        self.entries.len()
    }

    pub(super) fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// What was left out since the last call.
    pub(super) fn take_omitted(&mut self) -> Omitted {
        std::mem::take(&mut self.omitted)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::history::testing::present;

    fn numbers(waiting: &Waiting) -> Vec<u64> {
        waiting.entries.iter().map(|input| input.seq.0).collect()
    }

    fn filled(paths: usize) -> Waiting {
        let mut waiting = Waiting::default();
        for seq in 0..MAX_WAITING {
            let path = format!("{}.md", seq % paths);
            assert!(waiting.push(present(seq as u64, &path, "A", 0)));
        }
        waiting
    }

    /// H-08.
    #[test]
    fn a_full_queue_keeps_the_newest_observation_of_every_document() {
        let mut waiting = filled(1_000);
        assert!(waiting.push(present(9_000, "5.md", "B", 0)));
        // The rest keeps its order, and the replaced one of `5.md` is gone.
        let mut expected: Vec<_> = (3_096..4_096).filter(|seq| seq % 1_000 != 5).collect();
        expected.push(9_000);
        assert_eq!(numbers(&waiting), expected);
        let omitted = Omitted {
            merged: 3_097,
            deferred: 0,
        };
        assert_eq!(waiting.take_omitted(), omitted);
        assert_eq!(waiting.take_omitted(), Omitted::default());
    }

    /// H-08.
    #[test]
    fn a_full_queue_without_repetitions_refuses_the_next_ones() {
        let mut waiting = filled(MAX_WAITING);
        assert!(!waiting.push(present(9_000, "new.md", "B", 0)));
        assert!(!waiting.push(present(9_001, "0.md", "B", 0)));
        assert_eq!(waiting.len(), MAX_WAITING);
        // Also while the queue shrinks, so that nothing is recorded in the wrong order.
        waiting.take(64);
        assert!(!waiting.push(present(9_002, "new.md", "B", 0)));
        assert_eq!(numbers(&waiting)[0], 64);
        assert_eq!(waiting.take_omitted().deferred, 3);
        waiting.take(MAX_WAITING);
        assert!(waiting.is_empty() && waiting.push(present(9_003, "new.md", "B", 0)));
    }

    /// Without them nobody could tell how their transaction ended.
    #[test]
    fn uncertain_observations_are_never_left_out() {
        let mut waiting = filled(1);
        waiting.set_uncertain(3);
        assert!(waiting.push(present(9_000, "0.md", "B", 0)));
        assert_eq!(numbers(&waiting), [0, 1, 2, 9_000]);
        assert_eq!(waiting.uncertain(), 3);
    }
}
