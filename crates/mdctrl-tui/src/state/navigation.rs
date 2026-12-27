//! Navigation history with document source locations.

use mdctrl_protocol::{AnchorId, DocumentPath, SourcePosition, SourceSpan};

/// Maximum retained navigation entries in each direction.
const MAX_NAVIGATION_DEPTH: usize = 100;

/// One place in the navigation history.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct Location {
    /// Document path.
    pub path: DocumentPath,
    /// Anchor inside the document, when known.
    pub anchor: Option<AnchorId>,
    /// Source position to show.
    pub source_position: Option<SourcePosition>,
    /// Source span to show.
    pub source_span: Option<SourceSpan>,
    /// Layout line used when no source range is present.
    pub start_line: u32,
}

impl Location {
    /// Creates a location at the document start.
    pub(crate) fn new(path: DocumentPath, start_line: u32) -> Self {
        Self {
            path,
            anchor: None,
            source_position: None,
            source_span: None,
            start_line,
        }
    }
}

/// Back and forward history.
#[derive(Clone, Debug, Default)]
pub(crate) struct NavigationStack {
    back: Vec<Location>,
    forward: Vec<Location>,
}

impl NavigationStack {
    /// Records the current location before a new jump.
    pub(crate) fn record_jump(&mut self, current: Location) {
        push_bounded(&mut self.back, current);
        self.forward.clear();
    }

    /// Moves back, returning the target location.
    pub(crate) fn back(&mut self, current: Location) -> Option<Location> {
        let target = self.back.pop()?;
        push_bounded(&mut self.forward, current);
        Some(target)
    }

    /// Moves forward, returning the target location.
    pub(crate) fn forward(&mut self, current: Location) -> Option<Location> {
        let target = self.forward.pop()?;
        push_bounded(&mut self.back, current);
        Some(target)
    }

    /// Whether a back entry exists.
    #[cfg(test)]
    pub(crate) fn can_go_back(&self) -> bool {
        !self.back.is_empty()
    }

    /// Whether a forward entry exists.
    #[cfg(test)]
    pub(crate) fn can_go_forward(&self) -> bool {
        !self.forward.is_empty()
    }
}

fn push_bounded(stack: &mut Vec<Location>, location: Location) {
    stack.push(location);
    if stack.len() > MAX_NAVIGATION_DEPTH {
        stack.remove(0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn path(value: &str) -> DocumentPath {
        value.parse().unwrap()
    }

    #[test]
    fn back_and_forward_preserve_the_current_location() {
        let mut stack = NavigationStack::default();
        stack.record_jump(Location::new(path("a.md"), 2));
        assert!(stack.can_go_back());
        assert!(!stack.can_go_forward());

        let target = stack.back(Location::new(path("b.md"), 0)).unwrap();
        assert_eq!(target.path, path("a.md"));
        assert!(stack.can_go_forward());
        assert!(!stack.can_go_back());

        let target = stack.forward(Location::new(path("a.md"), 1)).unwrap();
        assert_eq!(target.path, path("b.md"));
        assert_eq!(target.start_line, 0);
        assert!(stack.can_go_back());
    }

    #[test]
    fn a_new_jump_clears_forward_history() {
        let mut stack = NavigationStack::default();
        stack.record_jump(Location::new(path("a.md"), 0));
        let back = stack.back(Location::new(path("b.md"), 0)).unwrap();
        assert_eq!(back.path, path("a.md"));
        assert!(stack.can_go_forward());
        stack.record_jump(Location::new(path("c.md"), 0));
        assert!(!stack.can_go_forward());
    }

    #[test]
    fn history_is_bounded() {
        let mut stack = NavigationStack::default();
        for index in 0..150 {
            stack.record_jump(Location::new(path(&format!("{index}.md")), 0));
        }
        let mut current = Location::new(path("current.md"), 0);
        let mut count = 0;
        while let Some(target) = stack.back(current) {
            current = target;
            count += 1;
        }
        assert_eq!(count, MAX_NAVIGATION_DEPTH);
    }
}
