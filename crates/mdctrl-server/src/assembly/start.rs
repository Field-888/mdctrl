//! Startup sequence.

use mdctrl_core::ErrorReport;
use mdctrl_protocol::PrimitiveRegistry;

use super::catalog::build_catalog;
use super::options::{InitOptions, InitReport, ServerOptions};
use super::shutdown::{RunningServer, ServerHandle};
use crate::dispatch::{ServerCore, internal};
use crate::transport::{self, EmbeddedClient};

/// Creates or completes a workspace, then releases its lock.
///
/// Not available yet: always fails with `internal` and changes nothing.
pub fn init_workspace(options: InitOptions) -> Result<InitReport, ErrorReport> {
    // Placeholder (SV-02): root resolution, locking and file creation are not implemented.
    let InitOptions { root_hint, cwd } = options;
    let _ = root_hint.unwrap_or(cwd);
    Err(internal("workspace initialization is not implemented"))
}

/// Starts a server inside this process and returns a client that has not shaken hands yet.
///
/// Close the client first and then call [`ServerHandle::shutdown`].
///
/// Not available yet: always fails with `internal`, before any file, lock or thread is touched.
pub fn start_embedded(
    options: ServerOptions,
) -> Result<(ServerHandle, EmbeddedClient), ErrorReport> {
    let catalog = build_catalog(options.mode)?;
    let core = open_core(options, catalog)?;
    let workspace_id = core.workspace_info().workspace_id;
    let (transport, client) = transport::start(core)?;
    let handle = ServerHandle::new(workspace_id, RunningServer { transport });
    Ok((handle, client))
}

/// Opens the workspace and starts the dispatcher.
fn open_core(
    options: ServerOptions,
    catalog: PrimitiveRegistry,
) -> Result<ServerCore, ErrorReport> {
    // Placeholder (SV-02, SV-03): opening the workspace, taking its lock and starting the
    // dispatcher thread are not implemented. The result will come from `ServerCore::new`.
    drop((options, catalog));
    Err(internal("the embedded server is not implemented"))
}
