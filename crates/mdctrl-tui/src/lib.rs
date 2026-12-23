//! Terminal user interface client for mdctrl.
//!
//! The interface talks to a server through the [`Backend`] trait only, so it depends on the
//! protocol types but not on the server crate. The command line provides the implementation.

#![forbid(unsafe_code)]

mod app;
pub mod backend;
mod event;
pub mod input;
pub mod pane;
pub mod raster;
pub mod state;
pub mod terminal;
#[cfg(test)]
mod testkit;
pub mod theme;

pub use app::{TuiError, TuiOptions, TuiOutcome, run, run_with_terminal};
pub use backend::{
    Backend, BackendError, BackendEvent, BackendMessage, BackendReply, JobEvent, UiRequest,
    UiResponse,
};
pub use input::{
    Action, Binding, ConfirmKind, Key, KeyConflict, KeyMap, SearchKind, TextInput, TextInputEvent,
};
pub use pane::{LayoutBounds, LayoutMode, PaneLayout, Rect, compute_layout};
pub use raster::{
    Cell, CellGrid, RenderDiagnostic, RenderDiagnosticKind, RenderHighlight, RenderInput,
    covered_range, display_width, fit_width, render_view, render_view_with_diagnostics, sanitize,
    truncate_to_width,
};
pub use state::{ContextTab, PaneId};
pub use terminal::{CrosstermTerminal, TerminalCapabilities, TerminalIo};
pub use theme::{CellStyle, ColorChoice, Modifiers, Theme, ThemeColor, ThemeName};
