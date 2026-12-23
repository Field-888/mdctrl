//! Entry points and terminal life cycle.

use std::io;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use mdctrl_protocol::DocumentPath;

use crate::backend::Backend;
use crate::state::PaneId;
use crate::terminal::TerminalIo;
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
///
/// Not available yet: fails with [`TuiError::Terminal`] unless the interrupt flag is set.
pub fn run(backend: &mut dyn Backend, options: TuiOptions) -> Result<TuiOutcome, TuiError> {
    // Placeholder (clients task 5): open the process terminal and call `run_with_terminal`.
    let _ = backend;
    start(&options)
}

/// Runs the interface on the given terminal.
///
/// Not available yet: fails like [`run`], without using the backend or the terminal.
pub fn run_with_terminal(
    backend: &mut dyn Backend,
    terminal: &mut dyn TerminalIo,
    options: TuiOptions,
) -> Result<TuiOutcome, TuiError> {
    // Placeholder (clients task 5): enter the terminal, run the event loop, always restore.
    let _ = (backend, terminal);
    start(&options)
}

fn start(options: &TuiOptions) -> Result<TuiOutcome, TuiError> {
    if options.interrupt.load(Ordering::Relaxed) {
        return Ok(TuiOutcome::Interrupted);
    }
    Err(TuiError::Terminal(io::Error::new(
        io::ErrorKind::Unsupported,
        "the terminal interface is not implemented",
    )))
}

#[cfg(test)]
mod tests {
    use super::*;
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

    #[test]
    fn the_unavailable_interface_never_reports_a_normal_exit() {
        let mut backend = ScriptedBackend::default();
        let mut terminal = MemoryTerminal::default();
        let results = [
            run(&mut backend, options(false)),
            run_with_terminal(&mut backend, &mut terminal, options(false)),
        ];
        for result in results {
            let Err(TuiError::Terminal(error)) = result else {
                panic!("expected a terminal error");
            };
            assert_eq!(error.kind(), io::ErrorKind::Unsupported);
        }
        assert!(backend.sent.is_empty());
        assert_eq!(terminal, MemoryTerminal::default());
    }

    #[test]
    fn an_interrupt_ends_the_interface() {
        let mut backend = ScriptedBackend::default();
        let mut terminal = MemoryTerminal::default();
        let outcome = run_with_terminal(&mut backend, &mut terminal, options(true));
        assert_eq!(outcome.unwrap(), TuiOutcome::Interrupted);
        let outcome = run(&mut backend, options(true));
        assert_eq!(outcome.unwrap(), TuiOutcome::Interrupted);
    }
}
