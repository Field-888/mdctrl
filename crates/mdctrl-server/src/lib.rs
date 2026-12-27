//! Server composition for mdctrl services, hosts, and transport.
//!
//! The exports below are the whole public API. The command line creates workspaces with
//! [`init_workspace`], starts a server inside its own process with [`start_embedded`], and talks to
//! it through [`EmbeddedClient`].

#![forbid(unsafe_code)]

mod assembly;
mod dispatch;
mod document;
mod history;
mod index;
mod logging;
mod media;
mod model;
mod policy;
mod transport;
mod util;
mod view;
mod workspace;

pub use assembly::{
    InitItem, InitOptions, InitReport, ServerHandle, ServerOptions, StartupMode, init_workspace,
    start_embedded,
};
pub use dispatch::report_to_error_info;
pub use transport::{ClientError, EmbeddedClient, ServerMessage};
