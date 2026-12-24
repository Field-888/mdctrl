//! Startup, shutdown and the primitive catalog.

mod catalog;
mod options;
mod route;
mod runtime;
mod services;
mod shutdown;
mod start;
mod subscriptions;
mod threads;

#[cfg(test)]
mod session_tests;
#[cfg(test)]
mod tests;
#[cfg(test)]
mod workspace_tests;

pub(crate) use catalog::ServiceSpec;
#[cfg(test)]
pub(crate) use catalog::build_catalog;
pub use options::{InitItem, InitOptions, InitReport, ServerOptions, StartupMode};
pub(crate) use runtime::ServiceLinks;
pub use shutdown::ServerHandle;
pub(crate) use start::ServiceContext;
pub use start::{init_workspace, start_embedded};
pub(crate) use threads::{WorkerPool, report_end};
