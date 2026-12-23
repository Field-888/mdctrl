//! Terminal user interface client for mdctrl.
//!
//! The interface talks to a server through the [`Backend`] trait only, so it depends on the
//! protocol types but not on the server crate. The command line provides the implementation.

#![forbid(unsafe_code)]

mod app;
mod backend;
mod state;
mod terminal;
#[cfg(test)]
mod testkit;
mod theme;

pub use app::{TuiError, TuiOptions, TuiOutcome, run, run_with_terminal};
pub use backend::{
    Backend, BackendError, BackendEvent, BackendMessage, BackendReply, JobEvent, UiRequest,
    UiResponse,
};
pub use state::PaneId;
pub use terminal::TerminalIo;
pub use theme::{ColorChoice, ThemeName};
