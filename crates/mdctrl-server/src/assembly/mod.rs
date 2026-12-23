//! Startup, shutdown and the primitive catalog.
//!
//! SV-03 adds the dispatcher loop, routes, cross-service subscriptions and thread bookkeeping.

mod catalog;
mod options;
mod shutdown;
mod start;

#[cfg(test)]
pub(crate) use catalog::build_catalog;
pub use options::{InitItem, InitOptions, InitReport, ServerOptions, StartupMode};
pub use shutdown::ServerHandle;
pub use start::{init_workspace, start_embedded};
