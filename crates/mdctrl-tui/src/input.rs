//! Input modes, pure key mapping, and the grapheme-aware text input buffer.

use std::collections::HashMap;

use crossterm::event::{Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use unicode_segmentation::UnicodeSegmentation;

use crate::state::{ContextTab, PaneId};

/// Search kind opened by the search key bindings.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum SearchKind {
    /// File name and path lookup.
    FileName,
    /// Full-text lookup.
    FullText,
}

/// Confirmation dialog content.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum ConfirmKind {
    /// Rebuild the index.
    RebuildIndex,
    /// Quit while a manual index job runs.
    QuitWithJob,
}

/// Current input mode. Exactly one mode is active at a time.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum InputMode {
    /// Normal navigation and document interaction.
    Normal,
    /// Query input for file name or full-text search.
    Search(SearchKind),
    /// A pane shown in the panel slot or as an overlay in narrow layouts.
    Panel(PaneId),
    /// Index update and rebuild panel.
    IndexPanel,
    /// Health placeholder panel.
    Health,
    /// Help overlay.
    Help,
    /// Confirmation dialog.
    Confirm(ConfirmKind),
}

/// Logical key after terminal normalization.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum Key {
    /// Printable character, preserving case.
    Char(char),
    /// Control character, normalized to lower case.
    Ctrl(char),
    /// Tab.
    Tab,
    /// Shift+Tab.
    BackTab,
    /// Escape.
    Esc,
    /// Enter.
    Enter,
    /// Backspace.
    Backspace,
    /// Delete.
    Delete,
    /// Up arrow.
    Up,
    /// Down arrow.
    Down,
    /// Left arrow.
    Left,
    /// Right arrow.
    Right,
    /// Page up.
    PageUp,
    /// Page down.
    PageDown,
    /// Home.
    Home,
    /// End.
    End,
}

impl Key {
    /// Normalizes a crossterm key event, ignoring releases and mouse-only chords.
    pub fn from_event(event: &KeyEvent) -> Option<Self> {
        if !matches!(event.kind, KeyEventKind::Press | KeyEventKind::Repeat) {
            return None;
        }
        let modifiers = event.modifiers;
        if modifiers.contains(KeyModifiers::ALT) || modifiers.contains(KeyModifiers::SUPER) {
            return None;
        }
        let control = modifiers.contains(KeyModifiers::CONTROL);
        match event.code {
            KeyCode::Char(c) if control => Some(Self::Ctrl(c.to_ascii_lowercase())),
            KeyCode::Char(c) => Some(Self::Char(c)),
            KeyCode::Tab => Some(Self::Tab),
            KeyCode::BackTab => Some(Self::BackTab),
            KeyCode::Esc => Some(Self::Esc),
            KeyCode::Enter => Some(Self::Enter),
            KeyCode::Backspace => Some(Self::Backspace),
            KeyCode::Delete => Some(Self::Delete),
            KeyCode::Up => Some(Self::Up),
            KeyCode::Down => Some(Self::Down),
            KeyCode::Left => Some(Self::Left),
            KeyCode::Right => Some(Self::Right),
            KeyCode::PageUp => Some(Self::PageUp),
            KeyCode::PageDown => Some(Self::PageDown),
            KeyCode::Home => Some(Self::Home),
            KeyCode::End => Some(Self::End),
            _ => None,
        }
    }
}

/// Editing event sent to the search input.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum TextInputEvent {
    /// Insert one character at the cursor.
    Insert(char),
    /// Paste text at the cursor without triggering shortcuts.
    Paste(String),
    /// Delete the grapheme before the cursor.
    Backspace,
    /// Delete the grapheme after the cursor.
    Delete,
    /// Move the cursor one grapheme left.
    Left,
    /// Move the cursor one grapheme right.
    Right,
}

/// User intent produced by the pure input layer.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Action {
    /// Move focus to the next visible pane.
    FocusNext,
    /// Move focus to the previous visible pane.
    FocusPrev,
    /// Focus a specific pane, or open it as an overlay when hidden.
    FocusPane(PaneId),
    /// Scroll the given pane by a delta in lines.
    Scroll {
        /// Target pane.
        pane: PaneId,
        /// Positive scrolls down, negative scrolls up.
        delta: i32,
    },
    /// Move a list selection by a delta.
    MoveSelection {
        /// Positive moves down, negative moves up.
        delta: i32,
    },
    /// Expand the selected tree directory.
    ExpandSelected,
    /// Collapse the selected tree directory.
    CollapseSelected,
    /// Open the selected item.
    OpenSelected,
    /// Select and focus a context tab.
    ShowContextTab(ContextTab),
    /// Select the next or previous link in the document.
    SelectLink {
        /// Positive moves forward.
        delta: i32,
    },
    /// Activate the selected link.
    ActivateLink,
    /// Open search mode.
    StartSearch(SearchKind),
    /// Edit the search input.
    SearchInput(TextInputEvent),
    /// Move the search result selection.
    SearchSelect {
        /// Positive moves down.
        delta: i32,
    },
    /// Preview the selected search result without pushing navigation history.
    SearchPreview,
    /// Move the search result page.
    SearchPage {
        /// Positive moves to the next page.
        delta: i32,
    },
    /// Open the selected search result.
    SearchConfirm,
    /// Cancel search and keep the current document.
    SearchCancel,
    /// Open the index panel.
    OpenIndexPanel,
    /// Ask for an index update.
    IndexUpdate,
    /// Ask to rebuild the index; requires confirmation.
    IndexRebuildRequest,
    /// Cancel the manual index job of this session.
    IndexCancelJob,
    /// Open the health placeholder.
    OpenHealthPlaceholder,
    /// Open the help overlay.
    OpenHelp,
    /// Pop the navigation stack.
    NavigateBack,
    /// Push the navigation stack forward.
    NavigateForward,
    /// Answer a confirmation dialog.
    Confirm(bool),
    /// Quit the interface.
    Quit,
    /// Close the current overlay or dialog.
    CloseOverlay,
    /// The terminal size changed.
    Resize,
}

/// A normalized binding used for duplicate detection and help generation.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Binding {
    /// Mode in which the binding applies.
    pub mode: InputMode,
    /// Focus pane restriction, or `None` for any pane.
    pub focus: Option<PaneId>,
    /// Key that triggers the action.
    pub key: Key,
    /// Action produced by the key.
    pub action: Action,
}

/// A duplicate binding found while loading a key map.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct KeyConflict {
    /// Mode that contains the duplicate.
    pub mode: InputMode,
    /// Focus restriction, if any.
    pub focus: Option<PaneId>,
    /// Key bound more than once.
    pub key: Key,
}

/// Pure key map. The default bindings are kept when a config tries to duplicate a key.
#[derive(Clone, Debug, Default)]
pub struct KeyMap {
    bindings: Vec<Binding>,
}

impl KeyMap {
    /// Returns the default bindings.
    pub fn with_defaults() -> Self {
        let mut map = Self::default();
        map.add_defaults();
        map
    }

    /// Returns all bindings.
    pub fn bindings(&self) -> &[Binding] {
        &self.bindings
    }

    /// Reports duplicate mode/focus/key entries.
    pub fn conflicts(&self) -> Vec<KeyConflict> {
        let mut seen: HashMap<(InputMode, Option<PaneId>, Key), ()> = HashMap::new();
        let mut conflicts = Vec::new();
        for binding in &self.bindings {
            let key = (binding.mode, binding.focus, binding.key);
            if seen.insert(key, ()).is_some() {
                conflicts.push(KeyConflict {
                    mode: binding.mode,
                    focus: binding.focus,
                    key: binding.key,
                });
            }
        }
        conflicts
    }

    /// Adds a binding unless the key is already used in the same mode and focus.
    ///
    /// Returns `true` when the binding was added, `false` for a duplicate.
    pub fn try_add(&mut self, binding: Binding) -> bool {
        if self.bindings.iter().any(|existing| {
            existing.mode == binding.mode
                && existing.focus == binding.focus
                && existing.key == binding.key
        }) {
            return false;
        }
        self.bindings.push(binding);
        true
    }

    /// Maps a crossterm event. Returns `None` for events that are not bound.
    pub fn map_event(&self, mode: InputMode, focus: PaneId, event: &Event) -> Option<Action> {
        match event {
            Event::Key(key) => {
                let key = Key::from_event(key)?;
                map_key(mode, focus, key)
            }
            Event::Paste(text) => match mode {
                InputMode::Search(_) => {
                    Some(Action::SearchInput(TextInputEvent::Paste(text.clone())))
                }
                _ => None,
            },
            Event::Resize(_, _) => Some(Action::Resize),
            _ => None,
        }
    }

    /// Maps a normalized key in the given mode and focus.
    pub fn map_key(&self, mode: InputMode, focus: PaneId, key: Key) -> Option<Action> {
        map_key(mode, focus, key)
    }

    fn add(&mut self, mode: InputMode, focus: Option<PaneId>, key: Key, action: Action) {
        let _ = self.try_add(Binding {
            mode,
            focus,
            key,
            action,
        });
    }

    fn add_defaults(&mut self) {
        use Key::{
            BackTab, Backspace, Char, Ctrl, Delete, Down, End, Enter, Esc, Home, Left, PageDown,
            PageUp, Right, Tab, Up,
        };
        let normal = InputMode::Normal;
        let any = None;

        for (key, delta) in [(Char('j'), 1), (Down, 1), (Char('k'), -1), (Up, -1)] {
            self.add(normal, any, key, Action::MoveSelection { delta });
        }
        for (key, delta) in [
            (Ctrl('d'), 10),
            (PageDown, 10),
            (Ctrl('u'), -10),
            (PageUp, -10),
        ] {
            self.add(
                normal,
                any,
                key,
                Action::Scroll {
                    pane: PaneId::Document,
                    delta,
                },
            );
        }
        self.add(
            normal,
            any,
            Char('g'),
            Action::MoveSelection { delta: -1_000_000 },
        );
        self.add(
            normal,
            any,
            Char('G'),
            Action::MoveSelection { delta: 1_000_000 },
        );
        self.add(normal, any, Tab, Action::FocusNext);
        self.add(normal, any, BackTab, Action::FocusPrev);
        self.add(normal, any, Char('1'), Action::FocusPane(PaneId::FileTree));
        self.add(normal, any, Char('2'), Action::FocusPane(PaneId::Document));
        self.add(normal, any, Char('3'), Action::FocusPane(PaneId::Context));
        self.add(
            normal,
            any,
            Char('o'),
            Action::ShowContextTab(ContextTab::Outline),
        );
        self.add(
            normal,
            any,
            Char('b'),
            Action::ShowContextTab(ContextTab::Backlinks),
        );
        self.add(
            normal,
            any,
            Char('m'),
            Action::ShowContextTab(ContextTab::Metadata),
        );
        self.add(normal, any, Char('['), Action::NavigateBack);
        self.add(normal, any, Ctrl('o'), Action::NavigateBack);
        self.add(normal, any, Char(']'), Action::NavigateForward);
        self.add(
            normal,
            any,
            Char('/'),
            Action::StartSearch(SearchKind::FullText),
        );
        self.add(
            normal,
            any,
            Char('f'),
            Action::StartSearch(SearchKind::FileName),
        );
        self.add(
            normal,
            any,
            Ctrl('p'),
            Action::StartSearch(SearchKind::FileName),
        );
        self.add(normal, any, Char('i'), Action::OpenIndexPanel);
        self.add(normal, any, Char('H'), Action::OpenHealthPlaceholder);
        self.add(normal, any, Char('?'), Action::OpenHelp);
        self.add(normal, any, Char('q'), Action::Quit);
        self.add(normal, any, Ctrl('c'), Action::Quit);
        self.add(normal, any, Esc, Action::CloseOverlay);

        let tree = Some(PaneId::FileTree);
        self.add(normal, tree, Char('l'), Action::ExpandSelected);
        self.add(normal, tree, Right, Action::ExpandSelected);
        self.add(normal, tree, Char('h'), Action::CollapseSelected);
        self.add(normal, tree, Left, Action::CollapseSelected);
        self.add(normal, tree, Enter, Action::OpenSelected);

        let document = Some(PaneId::Document);
        self.add(normal, document, Char('n'), Action::SelectLink { delta: 1 });
        self.add(
            normal,
            document,
            Char('p'),
            Action::SelectLink { delta: -1 },
        );
        self.add(normal, document, Enter, Action::ActivateLink);

        let context = Some(PaneId::Context);
        self.add(normal, context, Enter, Action::OpenSelected);

        let panel_modes = [
            InputMode::Panel(PaneId::FileTree),
            InputMode::Panel(PaneId::Document),
            InputMode::Panel(PaneId::Context),
        ];
        for mode in panel_modes {
            let pane = match mode {
                InputMode::Panel(pane) => pane,
                _ => PaneId::Document,
            };
            self.add(mode, Some(pane), Esc, Action::CloseOverlay);
            self.add(mode, Some(pane), Ctrl('c'), Action::CloseOverlay);
        }

        for kind in [SearchKind::FileName, SearchKind::FullText] {
            let mode = InputMode::Search(kind);
            let input = |event| Action::SearchInput(event);
            self.add(mode, any, Backspace, input(TextInputEvent::Backspace));
            self.add(mode, any, Delete, input(TextInputEvent::Delete));
            self.add(mode, any, Left, input(TextInputEvent::Left));
            self.add(mode, any, Right, input(TextInputEvent::Right));
            self.add(mode, any, Up, Action::SearchSelect { delta: -1 });
            self.add(mode, any, Down, Action::SearchSelect { delta: 1 });
            self.add(mode, any, PageUp, Action::SearchPage { delta: -1 });
            self.add(mode, any, PageDown, Action::SearchPage { delta: 1 });
            self.add(mode, any, Enter, Action::SearchConfirm);
            self.add(mode, any, Tab, Action::SearchPreview);
            self.add(mode, any, Esc, Action::SearchCancel);
            self.add(mode, any, Ctrl('c'), Action::SearchCancel);
            self.add(mode, any, Ctrl('h'), input(TextInputEvent::Backspace));
        }

        self.add(InputMode::IndexPanel, any, Char('u'), Action::IndexUpdate);
        self.add(
            InputMode::IndexPanel,
            any,
            Char('r'),
            Action::IndexRebuildRequest,
        );
        self.add(
            InputMode::IndexPanel,
            any,
            Char('c'),
            Action::IndexCancelJob,
        );
        self.add(InputMode::IndexPanel, any, Esc, Action::CloseOverlay);

        for kind in [ConfirmKind::RebuildIndex, ConfirmKind::QuitWithJob] {
            let mode = InputMode::Confirm(kind);
            self.add(mode, any, Char('y'), Action::Confirm(true));
            self.add(mode, any, Enter, Action::Confirm(true));
            self.add(mode, any, Char('n'), Action::Confirm(false));
            self.add(mode, any, Esc, Action::Confirm(false));
        }

        for mode in [InputMode::Help, InputMode::Health] {
            self.add(mode, any, Char('j'), Action::MoveSelection { delta: 1 });
            self.add(mode, any, Down, Action::MoveSelection { delta: 1 });
            self.add(mode, any, Char('k'), Action::MoveSelection { delta: -1 });
            self.add(mode, any, Up, Action::MoveSelection { delta: -1 });
            self.add(mode, any, Esc, Action::CloseOverlay);
            self.add(mode, any, Ctrl('c'), Action::CloseOverlay);
        }

        // Home/End are kept free for future document navigation but are useful
        // synonyms here; add them only where the action is unambiguous.
        for mode in [InputMode::Help, InputMode::Health] {
            self.add(mode, any, Home, Action::MoveSelection { delta: -1_000_000 });
            self.add(mode, any, End, Action::MoveSelection { delta: 1_000_000 });
        }
    }
}

/// Maps a normalized key for a mode and pane focus.
pub fn map_key(mode: InputMode, focus: PaneId, key: Key) -> Option<Action> {
    match mode {
        InputMode::Normal => map_normal(focus, key),
        InputMode::Search(_) => map_search(key),
        InputMode::Panel(pane) => match key {
            Key::Esc => Some(Action::CloseOverlay),
            Key::Ctrl('c') => Some(Action::CloseOverlay),
            _ => map_normal(pane, key),
        },
        InputMode::IndexPanel => match key {
            Key::Char('u') => Some(Action::IndexUpdate),
            Key::Char('r') => Some(Action::IndexRebuildRequest),
            Key::Char('c') => Some(Action::IndexCancelJob),
            Key::Esc => Some(Action::CloseOverlay),
            Key::Ctrl('c') => Some(Action::CloseOverlay),
            _ => None,
        },
        InputMode::Health | InputMode::Help => match key {
            Key::Char('j') | Key::Down => Some(Action::MoveSelection { delta: 1 }),
            Key::Char('k') | Key::Up => Some(Action::MoveSelection { delta: -1 }),
            Key::Esc => Some(Action::CloseOverlay),
            Key::Ctrl('c') => Some(Action::CloseOverlay),
            Key::Home => Some(Action::MoveSelection { delta: -1_000_000 }),
            Key::End => Some(Action::MoveSelection { delta: 1_000_000 }),
            _ => None,
        },
        InputMode::Confirm(_) => match key {
            Key::Char('y') | Key::Enter => Some(Action::Confirm(true)),
            Key::Char('n') | Key::Esc => Some(Action::Confirm(false)),
            Key::Ctrl('c') => Some(Action::Confirm(false)),
            _ => None,
        },
    }
}

fn map_normal(focus: PaneId, key: Key) -> Option<Action> {
    use Key::{BackTab, Char, Ctrl, Down, Enter, Esc, Left, PageDown, PageUp, Right, Tab, Up};
    match key {
        Char('j') | Down => match focus {
            PaneId::Document => Some(Action::Scroll {
                pane: PaneId::Document,
                delta: 1,
            }),
            _ => Some(Action::MoveSelection { delta: 1 }),
        },
        Char('k') | Up => match focus {
            PaneId::Document => Some(Action::Scroll {
                pane: PaneId::Document,
                delta: -1,
            }),
            _ => Some(Action::MoveSelection { delta: -1 }),
        },
        Ctrl('d') | PageDown => Some(Action::Scroll {
            pane: focus,
            delta: 10,
        }),
        Ctrl('u') | PageUp => Some(Action::Scroll {
            pane: focus,
            delta: -10,
        }),
        Char('g') => Some(Action::MoveSelection { delta: -1_000_000 }),
        Char('G') => Some(Action::MoveSelection { delta: 1_000_000 }),
        Tab => Some(Action::FocusNext),
        BackTab => Some(Action::FocusPrev),
        Char('1') => Some(Action::FocusPane(PaneId::FileTree)),
        Char('2') => Some(Action::FocusPane(PaneId::Document)),
        Char('3') => Some(Action::FocusPane(PaneId::Context)),
        Char('o') => Some(Action::ShowContextTab(ContextTab::Outline)),
        Char('b') => Some(Action::ShowContextTab(ContextTab::Backlinks)),
        Char('m') => Some(Action::ShowContextTab(ContextTab::Metadata)),
        Char('[') | Ctrl('o') => Some(Action::NavigateBack),
        Char(']') => Some(Action::NavigateForward),
        Char('/') => Some(Action::StartSearch(SearchKind::FullText)),
        Char('f') | Ctrl('p') => Some(Action::StartSearch(SearchKind::FileName)),
        Char('i') => Some(Action::OpenIndexPanel),
        Char('H') => Some(Action::OpenHealthPlaceholder),
        Char('?') => Some(Action::OpenHelp),
        Char('q') | Ctrl('c') => Some(Action::Quit),
        Esc => Some(Action::CloseOverlay),
        Char('l') | Right if focus == PaneId::FileTree => Some(Action::ExpandSelected),
        Char('h') | Left if focus == PaneId::FileTree => Some(Action::CollapseSelected),
        Enter if focus == PaneId::FileTree || focus == PaneId::Context => {
            Some(Action::OpenSelected)
        }
        Char('n') if focus == PaneId::Document => Some(Action::SelectLink { delta: 1 }),
        Char('p') if focus == PaneId::Document => Some(Action::SelectLink { delta: -1 }),
        Enter if focus == PaneId::Document => Some(Action::ActivateLink),
        _ => None,
    }
}

fn map_search(key: Key) -> Option<Action> {
    match key {
        Key::Backspace => Some(Action::SearchInput(TextInputEvent::Backspace)),
        Key::Delete => Some(Action::SearchInput(TextInputEvent::Delete)),
        Key::Left => Some(Action::SearchInput(TextInputEvent::Left)),
        Key::Right => Some(Action::SearchInput(TextInputEvent::Right)),
        Key::Up => Some(Action::SearchSelect { delta: -1 }),
        Key::Down => Some(Action::SearchSelect { delta: 1 }),
        Key::PageUp => Some(Action::SearchPage { delta: -1 }),
        Key::PageDown => Some(Action::SearchPage { delta: 1 }),
        Key::Enter => Some(Action::SearchConfirm),
        Key::Tab => Some(Action::SearchPreview),
        Key::Esc | Key::Ctrl('c') => Some(Action::SearchCancel),
        Key::Ctrl('h') => Some(Action::SearchInput(TextInputEvent::Backspace)),
        Key::Char(c) if !c.is_control() => Some(Action::SearchInput(TextInputEvent::Insert(c))),
        _ => None,
    }
}

/// Maps a crossterm event using the default key map.
pub fn map_event(mode: InputMode, focus: PaneId, event: &Event) -> Option<Action> {
    KeyMap::with_defaults().map_event(mode, focus, event)
}

/// Grapheme-aware single-line text input.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct TextInput {
    text: String,
    /// Cursor byte offset. Always on a grapheme boundary.
    cursor: usize,
}

impl TextInput {
    /// Creates an input with an initial value and the cursor at the end.
    pub fn new(text: impl Into<String>) -> Self {
        let text = text.into();
        let cursor = text.len();
        Self { text, cursor }
    }

    /// Current text.
    pub fn text(&self) -> &str {
        &self.text
    }

    /// Cursor byte offset.
    pub fn cursor(&self) -> usize {
        self.cursor
    }

    /// Clears the input.
    pub fn clear(&mut self) {
        self.text.clear();
        self.cursor = 0;
    }

    /// Inserts a character at the cursor.
    pub fn insert_char(&mut self, c: char) {
        self.text.insert(self.cursor, c);
        self.cursor += c.len_utf8();
    }

    /// Inserts arbitrary text at the cursor. Control characters are kept
    /// for the caller's display sanitizer to handle.
    pub fn paste(&mut self, text: &str) {
        self.text.insert_str(self.cursor, text);
        self.cursor += text.len();
    }

    /// Deletes the grapheme cluster before the cursor.
    pub fn backspace(&mut self) {
        if let Some((start, _)) = self.text[..self.cursor].grapheme_indices(true).next_back() {
            self.text.drain(start..self.cursor);
            self.cursor = start;
        }
    }

    /// Deletes the grapheme cluster after the cursor.
    pub fn delete(&mut self) {
        if let Some((_, grapheme)) = self.text[self.cursor..].grapheme_indices(true).next() {
            let end = self.cursor + grapheme.len();
            self.text.drain(self.cursor..end);
        }
    }

    /// Moves the cursor one grapheme left.
    pub fn move_left(&mut self) {
        if let Some((start, _)) = self.text[..self.cursor].grapheme_indices(true).next_back() {
            self.cursor = start;
        }
    }

    /// Moves the cursor one grapheme right.
    pub fn move_right(&mut self) {
        if let Some((_, grapheme)) = self.text[self.cursor..].grapheme_indices(true).next() {
            self.cursor += grapheme.len();
        }
    }

    /// Applies an editing event.
    pub fn apply(&mut self, event: &TextInputEvent) {
        match event {
            TextInputEvent::Insert(c) => self.insert_char(*c),
            TextInputEvent::Paste(text) => self.paste(text),
            TextInputEvent::Backspace => self.backspace(),
            TextInputEvent::Delete => self.delete(),
            TextInputEvent::Left => self.move_left(),
            TextInputEvent::Right => self.move_right(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::ContextTab;

    fn key(code: KeyCode, modifiers: KeyModifiers) -> Event {
        Event::Key(KeyEvent::new(code, modifiers))
    }

    #[test]
    fn default_key_map_has_no_duplicate_bindings() {
        let map = KeyMap::with_defaults();
        assert!(map.conflicts().is_empty());
        assert!(map.bindings().len() > 50);
    }

    #[test]
    fn normal_mode_bindings_cover_modes_and_focus() {
        let map = KeyMap::with_defaults();
        assert_eq!(
            map.map_event(
                InputMode::Normal,
                PaneId::Document,
                &key(KeyCode::Char('j'), KeyModifiers::NONE)
            ),
            Some(Action::Scroll {
                pane: PaneId::Document,
                delta: 1
            })
        );
        assert_eq!(
            map.map_event(
                InputMode::Normal,
                PaneId::FileTree,
                &key(KeyCode::Char('j'), KeyModifiers::NONE)
            ),
            Some(Action::MoveSelection { delta: 1 })
        );
        assert_eq!(
            map.map_event(
                InputMode::Normal,
                PaneId::Document,
                &key(KeyCode::Char('o'), KeyModifiers::NONE)
            ),
            Some(Action::ShowContextTab(ContextTab::Outline))
        );
        assert_eq!(
            map.map_event(
                InputMode::Normal,
                PaneId::Document,
                &key(KeyCode::Char('P'), KeyModifiers::NONE)
            ),
            None
        );
    }

    #[test]
    fn uppercase_keys_use_the_character_not_shift() {
        let map = KeyMap::with_defaults();
        assert_eq!(
            map.map_event(
                InputMode::Normal,
                PaneId::Document,
                &key(KeyCode::Char('H'), KeyModifiers::NONE)
            ),
            Some(Action::OpenHealthPlaceholder)
        );
        assert_eq!(
            map.map_event(
                InputMode::Normal,
                PaneId::Document,
                &key(KeyCode::Char('H'), KeyModifiers::SHIFT)
            ),
            Some(Action::OpenHealthPlaceholder)
        );
    }

    #[test]
    fn tab_and_ctrl_i_and_backspace_and_ctrl_h_are_equivalent() {
        // Ctrl+I is not used as forward; `]` is reliable everywhere.
        let map = KeyMap::with_defaults();
        assert_eq!(
            map.map_event(
                InputMode::Normal,
                PaneId::Document,
                &key(KeyCode::Tab, KeyModifiers::NONE)
            ),
            Some(Action::FocusNext)
        );
        assert_eq!(
            map.map_event(
                InputMode::Normal,
                PaneId::Document,
                &key(KeyCode::BackTab, KeyModifiers::NONE)
            ),
            Some(Action::FocusPrev)
        );
        assert_eq!(
            map.map_event(
                InputMode::Search(SearchKind::FullText),
                PaneId::Document,
                &key(KeyCode::Backspace, KeyModifiers::NONE)
            ),
            Some(Action::SearchInput(TextInputEvent::Backspace))
        );
        assert_eq!(
            map.map_event(
                InputMode::Search(SearchKind::FullText),
                PaneId::Document,
                &key(KeyCode::Char('h'), KeyModifiers::CONTROL)
            ),
            Some(Action::SearchInput(TextInputEvent::Backspace))
        );
        assert_eq!(
            map.map_event(
                InputMode::Normal,
                PaneId::Document,
                &key(KeyCode::Char('i'), KeyModifiers::CONTROL)
            ),
            None
        );
    }

    #[test]
    fn search_mode_treats_shortcut_characters_as_text() {
        let map = KeyMap::with_defaults();
        for c in ['/', '[', 'q', '?', 'H'] {
            assert_eq!(
                map.map_event(
                    InputMode::Search(SearchKind::FullText),
                    PaneId::Document,
                    &key(KeyCode::Char(c), KeyModifiers::NONE)
                ),
                Some(Action::SearchInput(TextInputEvent::Insert(c)))
            );
        }
    }

    #[test]
    fn paste_in_search_is_text_and_not_shortcuts() {
        let map = KeyMap::with_defaults();
        let event = Event::Paste("q/\u{1b}".to_owned());
        assert_eq!(
            map.map_event(
                InputMode::Search(SearchKind::FileName),
                PaneId::Document,
                &event
            ),
            Some(Action::SearchInput(TextInputEvent::Paste(
                "q/\u{1b}".to_owned()
            )))
        );
        assert_eq!(
            map.map_event(InputMode::Normal, PaneId::Document, &event),
            None
        );
    }

    #[test]
    fn ctrl_c_quits_in_normal_and_closes_one_layer_elsewhere() {
        let map = KeyMap::with_defaults();
        let event = key(KeyCode::Char('c'), KeyModifiers::CONTROL);
        assert_eq!(
            map.map_event(InputMode::Normal, PaneId::Document, &event),
            Some(Action::Quit)
        );
        assert_eq!(
            map.map_event(InputMode::Help, PaneId::Document, &event),
            Some(Action::CloseOverlay)
        );
        assert_eq!(
            map.map_event(
                InputMode::Search(SearchKind::FullText),
                PaneId::Document,
                &event
            ),
            Some(Action::SearchCancel)
        );
        assert_eq!(
            map.map_event(
                InputMode::Confirm(ConfirmKind::RebuildIndex),
                PaneId::Document,
                &event
            ),
            Some(Action::Confirm(false))
        );
    }

    #[test]
    fn confirm_dialog_answers_yes_and_no() {
        let map = KeyMap::with_defaults();
        let mode = InputMode::Confirm(ConfirmKind::RebuildIndex);
        assert_eq!(
            map.map_event(
                mode,
                PaneId::Document,
                &key(KeyCode::Char('y'), KeyModifiers::NONE)
            ),
            Some(Action::Confirm(true))
        );
        assert_eq!(
            map.map_event(
                mode,
                PaneId::Document,
                &key(KeyCode::Esc, KeyModifiers::NONE)
            ),
            Some(Action::Confirm(false))
        );
    }

    #[test]
    fn resize_and_unknown_events_are_mapped_safely() {
        let map = KeyMap::with_defaults();
        assert_eq!(
            map.map_event(InputMode::Normal, PaneId::Document, &Event::Resize(100, 30)),
            Some(Action::Resize)
        );
        assert_eq!(
            map.map_event(
                InputMode::Normal,
                PaneId::Document,
                &Event::Mouse(crossterm::event::MouseEvent {
                    kind: crossterm::event::MouseEventKind::Moved,
                    column: 1,
                    row: 1,
                    modifiers: KeyModifiers::NONE,
                })
            ),
            None
        );
        assert_eq!(
            map.map_event(
                InputMode::Normal,
                PaneId::Document,
                &Event::Key(KeyEvent::new_with_kind(
                    KeyCode::Char('q'),
                    KeyModifiers::NONE,
                    KeyEventKind::Release
                ))
            ),
            None
        );
    }

    #[test]
    fn duplicate_bindings_are_detected_and_keep_existing_entries() {
        let mut map = KeyMap::with_defaults();
        let before = map.bindings().len();
        assert!(!map.try_add(Binding {
            mode: InputMode::Normal,
            focus: None,
            key: Key::Char('q'),
            action: Action::OpenHelp,
        }));
        assert_eq!(map.bindings().len(), before);
        let mut extra = map.bindings().to_vec();
        extra.push(Binding {
            mode: InputMode::Normal,
            focus: None,
            key: Key::Char('q'),
            action: Action::OpenHelp,
        });
        let check = KeyMap { bindings: extra };
        assert_eq!(
            check.conflicts(),
            vec![KeyConflict {
                mode: InputMode::Normal,
                focus: None,
                key: Key::Char('q')
            }]
        );
    }

    #[test]
    fn text_input_edits_graphemes_and_combining_sequences() {
        let mut input = TextInput::default();
        input.insert_char('a');
        input.paste("e\u{301}界");
        assert_eq!(input.text(), "ae\u{301}界");
        input.move_left();
        input.move_left();
        input.backspace();
        assert_eq!(input.text(), "e\u{301}界");
        input.move_right();
        input.delete();
        assert_eq!(input.text(), "e\u{301}");
        input.move_left();
        input.insert_char('中');
        assert_eq!(input.text(), "中e\u{301}");
    }

    #[test]
    fn text_input_handles_emoji_zwj_clusters_without_splitting() {
        let mut input = TextInput::new("👨\u{200d}👩\u{200d}👧");
        input.backspace();
        assert!(input.text().is_empty());
        input.paste("👨\u{200d}👩\u{200d}👧x");
        input.move_left();
        input.delete();
        assert_eq!(input.text(), "👨\u{200d}👩\u{200d}👧");
    }
}
