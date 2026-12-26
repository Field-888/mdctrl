//! Merges file system hints that follow each other closely.
//!
//! Only hints of the watcher pass through here. Scans and requests read at once.

use std::collections::BTreeMap;
use std::time::{Duration, Instant};

use mdctrl_protocol::DocumentPath;

/// A path is read when no hint has arrived for this long.
const QUIET: Duration = Duration::from_millis(150);
/// A path that never rests is read this long after its first hint.
const MAX_DELAY: Duration = Duration::from_secs(1);

struct Window {
    first: Instant,
    last: Instant,
}

impl Window {
    fn due(&self) -> Instant {
        (self.last + QUIET).min(self.first + MAX_DELAY)
    }
}

/// Collects hints by path. Never reads a clock.
#[derive(Default)]
pub(crate) struct PathDebouncer(BTreeMap<DocumentPath, Window>);

impl PathDebouncer {
    pub(crate) fn hint(&mut self, path: DocumentPath, now: Instant) {
        let window = self.0.entry(path).or_insert(Window {
            first: now,
            last: now,
        });
        window.last = now;
    }

    /// Removes and returns the paths to read now.
    pub(crate) fn take_due(&mut self, now: Instant) -> Vec<DocumentPath> {
        let due = self.0.extract_if(.., |_, window| window.due() <= now);
        due.map(|(path, _)| path).collect()
    }

    pub(crate) fn next_deadline(&self) -> Option<Instant> {
        self.0.values().map(Window::due).min()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn path(name: &str) -> DocumentPath {
        DocumentPath::new(name).unwrap()
    }

    #[test]
    fn a_path_is_due_after_a_quiet_time_or_the_longest_delay() {
        let start = Instant::now();
        let at = |millis| start + Duration::from_millis(millis);
        // Times of the hints, and when the path is due.
        let cases: [(&[u64], u64); 4] = [
            (&[0], 150),
            (&[0, 100, 200], 350),
            (&[0, 100, 200, 300, 400, 500, 600, 700, 800, 900], 1000),
            (&[0, 140, 280, 420, 560, 700, 840], 990),
        ];
        for (hints, due) in cases {
            let mut debouncer = PathDebouncer::default();
            for hint in hints {
                assert!(debouncer.take_due(at(*hint)).is_empty());
                debouncer.hint(path("a.md"), at(*hint));
            }
            assert_eq!(debouncer.next_deadline(), Some(at(due)));
            assert!(debouncer.take_due(at(due - 1)).is_empty());
            assert_eq!(debouncer.take_due(at(due)), [path("a.md")]);
            assert_eq!(debouncer.next_deadline(), None);
        }
    }

    #[test]
    fn paths_do_not_delay_each_other() {
        let start = Instant::now();
        let at = |millis| start + Duration::from_millis(millis);
        let mut debouncer = PathDebouncer::default();
        debouncer.hint(path("a.md"), at(0));
        debouncer.hint(path("b.md"), at(100));
        assert_eq!(debouncer.next_deadline(), Some(at(150)));
        assert_eq!(debouncer.take_due(at(200)), [path("a.md")]);
        // The next hint opens a new window.
        debouncer.hint(path("a.md"), at(200));
        assert_eq!(debouncer.take_due(at(350)), [path("a.md"), path("b.md")]);
    }
}
