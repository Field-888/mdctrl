//! Startup, shutdown and the primitive catalog.

mod catalog;
mod options;
mod pipeline;
mod route;
mod runtime;
mod services;
mod shutdown;
mod start;
mod subscriptions;
mod threads;

#[cfg(test)]
mod failure_tests;
#[cfg(test)]
mod history_tests;
#[cfg(test)]
mod index_tests;
#[cfg(test)]
mod link_tests;
#[cfg(test)]
mod rebuild_tests;
#[cfg(test)]
mod search_tests;
#[cfg(test)]
mod session_tests;
#[cfg(test)]
mod tests;
#[cfg(test)]
mod update_tests;
#[cfg(test)]
mod view_tests;
#[cfg(test)]
mod watch_tests;
#[cfg(test)]
mod workspace_tests;

#[cfg(test)]
pub(crate) use catalog::build_catalog;
pub(crate) use catalog::{RegistrationScope, ServiceSpec};
pub use options::{InitItem, InitOptions, InitReport, ServerOptions, StartupMode};
pub(crate) use pipeline::{DocumentChanged, Pipeline};
pub(crate) use runtime::ServiceLinks;
pub use shutdown::ServerHandle;
pub(crate) use start::ServiceContext;
pub use start::{init_workspace, start_embedded};
pub(crate) use threads::{
    Priority, PriorityPool, QUERY_THREADS, READ_THREADS, Threads, WorkerPool, report_end,
};
