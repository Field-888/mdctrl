//! Startup, shutdown and the primitive catalog.

#[cfg_attr(
    not(test),
    expect(dead_code, reason = "the first service arrives with SV-04")
)]
mod catalog;
mod options;
#[cfg_attr(
    not(test),
    expect(dead_code, reason = "the first service arrives with SV-04")
)]
mod route;
mod runtime;
mod services;
mod shutdown;
mod start;
mod subscriptions;
mod threads;

#[cfg(test)]
mod tests;

#[cfg(test)]
pub(crate) use catalog::build_catalog;
pub use options::{InitItem, InitOptions, InitReport, ServerOptions, StartupMode};
pub use shutdown::ServerHandle;
pub use start::{init_workspace, start_embedded};
