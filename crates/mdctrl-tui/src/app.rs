//! Entry points and terminal life cycle.

use std::io::{self, IsTerminal};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use mdctrl_protocol::DocumentPath;

use crate::backend::Backend;
use crate::event;
use crate::state::PaneId;
use crate::terminal::{CrosstermTerminal, TerminalIo};
use crate::theme::{ColorChoice, ThemeName};

/// Options of [`run`].
#[derive(Clone, Debug)]
pub struct TuiOptions {
    /// Document to open at start.
    pub initial_path: Option<DocumentPath>,
    /// Pane that gets the focus at start.
    pub initial_pane: Option<PaneId>,
    /// Use of colors.
    pub color: ColorChoice,
    /// Theme, or `None` to follow the terminal background.
    pub theme: Option<ThemeName>,
    /// Set by the signal handler of the caller. Checked once per loop iteration.
    pub interrupt: Arc<AtomicBool>,
}

/// Why the interface ended without an error.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum TuiOutcome {
    /// The user quit.
    Exited,
    /// The server ended the session.
    ServerClosed,
    /// The interrupt flag was set.
    Interrupted,
}

/// Fatal failure of the interface. Business errors are shown instead.
#[derive(Debug, thiserror::Error)]
pub enum TuiError {
    /// The terminal could not be prepared or drawn to.
    #[error("terminal error: {0}")]
    Terminal(#[from] io::Error),
}

/// Runs the interface on the terminal of the process.
pub fn run(backend: &mut dyn Backend, options: TuiOptions) -> Result<TuiOutcome, TuiError> {
    if options.interrupt.load(Ordering::Relaxed) {
        return Ok(TuiOutcome::Interrupted);
    }
    if !io::stdin().is_terminal() || !io::stdout().is_terminal() {
        return Err(TuiError::Terminal(io::Error::new(
            io::ErrorKind::NotConnected,
            "the interface needs an interactive terminal",
        )));
    }
    let mut terminal = CrosstermTerminal::new();
    run_with_terminal(backend, &mut terminal, options)
}

/// Runs the interface on the given terminal.
///
/// The terminal is always restored after entering it, including when the
/// backend ends the session or returns an error.
pub fn run_with_terminal(
    backend: &mut dyn Backend,
    terminal: &mut dyn TerminalIo,
    options: TuiOptions,
) -> Result<TuiOutcome, TuiError> {
    if options.interrupt.load(Ordering::Relaxed) {
        return Ok(TuiOutcome::Interrupted);
    }
    terminal.enter()?;
    let result = event::run_loop(backend, terminal, &options);
    let restore = terminal.restore();
    if options.interrupt.load(Ordering::Relaxed) {
        // The terminal may have vanished because of a hangup while a frame was
        // being drawn. External interruption has priority so the caller can
        // still finish its session cleanup and map the exit code to 130.
        let _ = restore;
        return Ok(TuiOutcome::Interrupted);
    }
    match result {
        Err(error) => Err(error),
        Ok(outcome) => match restore {
            Ok(()) => Ok(outcome),
            Err(error) => Err(TuiError::Terminal(error)),
        },
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;
    use crossterm::event::{Event, KeyCode, KeyEvent, KeyModifiers};
    use mdctrl_protocol::runtime::Subscribed;
    use mdctrl_protocol::{EventScope, SubscriptionId};
    use ratatui::buffer::Buffer;

    use crate::backend::{BackendMessage, BackendReply, UiRequest, UiResponse};
    use crate::testkit::{MemoryTerminal, ScriptedBackend};

    fn options(interrupted: bool) -> TuiOptions {
        TuiOptions {
            initial_path: Some("docs/a.md".parse().unwrap()),
            initial_pane: Some(PaneId::Document),
            color: ColorChoice::Never,
            theme: Some(ThemeName::Dark),
            interrupt: Arc::new(AtomicBool::new(interrupted)),
        }
    }

    fn quit_event() -> Event {
        Event::Key(KeyEvent::new(KeyCode::Char('q'), KeyModifiers::NONE))
    }

    fn buffer_rows(buffer: &Buffer) -> Vec<String> {
        let area = buffer.area;
        (0..area.height)
            .map(|y| {
                (0..area.width)
                    .filter_map(|x| buffer.cell((x, y)).map(|cell| cell.symbol().to_owned()))
                    .collect::<String>()
            })
            .collect()
    }

    #[test]
    fn a_quit_key_exits_and_restores_the_terminal() {
        let mut backend = ScriptedBackend::default();
        let mut terminal = MemoryTerminal::default();
        terminal.push_event(quit_event());
        let outcome = run_with_terminal(&mut backend, &mut terminal, options(false)).unwrap();
        assert_eq!(outcome, TuiOutcome::Exited);
        assert_eq!(terminal.entered, 1);
        assert_eq!(terminal.restored, 1);
        assert!(backend.closed);
        assert_eq!(backend.sent.len(), 2);
        assert!(matches!(backend.sent[0], UiRequest::Subscribe { .. }));
        let rows = buffer_rows(terminal.drawn.last().unwrap());
        assert!(rows.iter().any(|row| row.contains("Files")));
        assert!(rows.iter().any(|row| row.contains("docs/a.md")));
    }

    #[test]
    fn an_interrupt_ends_the_interface_before_touching_the_terminal() {
        let mut backend = ScriptedBackend::default();
        let mut terminal = MemoryTerminal::default();
        let outcome = run_with_terminal(&mut backend, &mut terminal, options(true));
        assert_eq!(outcome.unwrap(), TuiOutcome::Interrupted);
        let outcome = run(&mut backend, options(true));
        assert_eq!(outcome.unwrap(), TuiOutcome::Interrupted);
        assert_eq!(terminal.entered, 0);
        assert_eq!(terminal.restored, 0);
        assert!(backend.sent.is_empty());
    }

    #[test]
    fn an_enter_failure_is_reported_without_using_the_backend() {
        let mut backend = ScriptedBackend::default();
        let mut terminal = MemoryTerminal {
            fail_enter: true,
            ..MemoryTerminal::default()
        };
        let result = run_with_terminal(&mut backend, &mut terminal, options(false));
        assert!(matches!(result, Err(TuiError::Terminal(_))));
        assert_eq!(terminal.restored, 0);
        assert!(backend.sent.is_empty());
    }

    #[test]
    fn a_closed_session_restores_the_terminal_and_maps_to_server_closed() {
        let mut backend = ScriptedBackend::default();
        backend
            .incoming
            .push_back(BackendMessage::Closed { error: None });
        let mut terminal = MemoryTerminal::default();
        let outcome = run_with_terminal(&mut backend, &mut terminal, options(false)).unwrap();
        assert_eq!(outcome, TuiOutcome::ServerClosed);
        assert_eq!(terminal.restored, 1);
        assert!(backend.closed);
    }

    #[test]
    fn a_session_closing_event_maps_to_server_closed() {
        let mut backend = ScriptedBackend::default();
        backend.incoming.push_back(BackendMessage::Event(
            crate::backend::BackendEvent::SessionClosing,
        ));
        let mut terminal = MemoryTerminal::default();
        let outcome = run_with_terminal(&mut backend, &mut terminal, options(false)).unwrap();
        assert_eq!(outcome, TuiOutcome::ServerClosed);
        assert_eq!(terminal.restored, 1);
    }

    #[test]
    fn subscriptions_precede_snapshot_queries() {
        let mut backend = ScriptedBackend::default();
        let subscribed = |scope: EventScope, id: &str| {
            UiResponse::Subscribed(BackendReply::from(mdctrl_protocol::Reply::success(
                Subscribed {
                    subscription_id: SubscriptionId::new(id).unwrap(),
                    scopes: vec![scope],
                    topics: Vec::new(),
                },
            )))
        };
        backend.incoming.push_back(BackendMessage::Response {
            id: mdctrl_protocol::RequestId::new("r-1").unwrap(),
            generation: None,
            response: subscribed(EventScope::Session, "s-1"),
        });
        backend.incoming.push_back(BackendMessage::Response {
            id: mdctrl_protocol::RequestId::new("r-2").unwrap(),
            generation: None,
            response: subscribed(EventScope::Workspace, "s-2"),
        });
        backend.incoming.push_back(BackendMessage::Response {
            id: mdctrl_protocol::RequestId::new("r-6").unwrap(),
            generation: None,
            response: subscribed(EventScope::Document("docs/a.md".parse().unwrap()), "s-3"),
        });
        backend
            .incoming
            .push_back(BackendMessage::Closed { error: None });
        let mut terminal = MemoryTerminal::default();
        let outcome = run_with_terminal(&mut backend, &mut terminal, options(false)).unwrap();
        assert_eq!(outcome, TuiOutcome::ServerClosed);
        let kinds: Vec<&'static str> = backend
            .sent
            .iter()
            .map(|request| match request {
                UiRequest::Subscribe { .. } => "subscribe",
                UiRequest::WorkspaceStatus => "workspace",
                UiRequest::IndexStatus => "index",
                UiRequest::DocumentList { .. } => "list",
                UiRequest::DocumentView { .. } => "view",
                UiRequest::DocumentOutline { .. } => "outline",
                UiRequest::DocumentBacklinks { .. } => "backlinks",
                UiRequest::DocumentMetadata { .. } => "metadata",
                _ => "other",
            })
            .collect();
        assert_eq!(
            kinds,
            [
                "subscribe",
                "subscribe",
                "workspace",
                "index",
                "list",
                "subscribe",
                "outline",
                "backlinks",
                "metadata",
                "view"
            ]
        );
    }

    #[test]
    fn a_restore_error_is_reported_as_a_terminal_error() {
        let mut backend = ScriptedBackend::default();
        let mut terminal = MemoryTerminal {
            fail_restore: true,
            ..MemoryTerminal::default()
        };
        terminal.push_event(quit_event());
        let result = run_with_terminal(&mut backend, &mut terminal, options(false));
        assert!(matches!(result, Err(TuiError::Terminal(_))));
    }

    struct InterruptingTerminal {
        interrupt: Arc<AtomicBool>,
    }

    impl TerminalIo for InterruptingTerminal {
        fn enter(&mut self) -> io::Result<()> {
            Ok(())
        }

        fn restore(&mut self) -> io::Result<()> {
            Err(io::Error::other("terminal disappeared"))
        }

        fn size(&self) -> io::Result<(u16, u16)> {
            Ok((80, 24))
        }

        fn poll(&mut self, _timeout: Duration) -> io::Result<Option<Event>> {
            self.interrupt.store(true, Ordering::Relaxed);
            Ok(None)
        }
    }

    #[test]
    fn an_interrupt_wins_when_the_terminal_cannot_be_restored() {
        let mut backend = ScriptedBackend::default();
        let interrupt = Arc::new(AtomicBool::new(false));
        let mut terminal = InterruptingTerminal {
            interrupt: Arc::clone(&interrupt),
        };
        let mut opts = options(false);
        opts.interrupt = interrupt;
        let outcome = run_with_terminal(&mut backend, &mut terminal, opts).unwrap();
        assert_eq!(outcome, TuiOutcome::Interrupted);
    }

    #[test]
    fn hidden_initial_pane_opens_as_an_overlay_in_a_narrow_terminal() {
        let mut backend = ScriptedBackend::default();
        let mut terminal = MemoryTerminal::with_size(50, 12);
        terminal.push_event(quit_event());
        let mut narrow = options(false);
        narrow.initial_pane = Some(PaneId::FileTree);
        let outcome = run_with_terminal(&mut backend, &mut terminal, narrow).unwrap();
        assert_eq!(outcome, TuiOutcome::Exited);
        assert!(!terminal.drawn.is_empty());
        let rows = buffer_rows(terminal.drawn.last().unwrap());
        assert!(rows.iter().any(|row| row.contains("Files")));
        assert!(rows.iter().any(|row| row.contains("No documents yet")));
    }

    #[test]
    fn search_mode_receives_characters_as_text_until_escape() {
        let mut backend = ScriptedBackend::default();
        let mut terminal = MemoryTerminal::with_size(100, 24);
        for code in [
            KeyCode::Char('/'),
            KeyCode::Char('q'),
            KeyCode::Esc,
            KeyCode::Char('q'),
        ] {
            terminal.push_event(Event::Key(KeyEvent::new(code, KeyModifiers::NONE)));
        }
        let outcome = run_with_terminal(&mut backend, &mut terminal, options(false)).unwrap();
        assert_eq!(outcome, TuiOutcome::Exited);
        // Only the two subscriptions were sent: the query was cancelled before
        // the debounce expired and q in search mode was plain text.
        assert_eq!(backend.sent.len(), 2);
        let rendered_query = terminal
            .drawn
            .iter()
            .any(|buffer| buffer_rows(buffer).iter().any(|row| row.contains("> q")));
        assert!(rendered_query);
    }

    #[test]
    fn search_input_debounces_and_sends_one_query() {
        let mut backend = ScriptedBackend::default();
        let mut terminal = MemoryTerminal::default();
        terminal.push_event(Event::Key(KeyEvent::new(
            KeyCode::Char('/'),
            KeyModifiers::NONE,
        )));
        terminal.push_event(Event::Key(KeyEvent::new(
            KeyCode::Char('a'),
            KeyModifiers::NONE,
        )));
        let interrupt = Arc::new(AtomicBool::new(false));
        let signal = Arc::clone(&interrupt);
        let handle = std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(250));
            signal.store(true, Ordering::Relaxed);
        });
        let mut opts = options(false);
        opts.initial_path = None;
        opts.interrupt = interrupt;
        let outcome = run_with_terminal(&mut backend, &mut terminal, opts).unwrap();
        handle.join().unwrap();
        assert_eq!(outcome, TuiOutcome::Interrupted);
        assert_eq!(terminal.restored, 1);
        let queries = backend
            .sent
            .iter()
            .filter(|request| matches!(request, UiRequest::SearchQuery { .. }))
            .count();
        assert_eq!(queries, 1);
    }
}
