//! Startup sequence.

use mdctrl_core::ErrorReport;
use mdctrl_protocol::PrimitiveRegistry;

use super::catalog::build_catalog;
use super::options::{InitOptions, InitReport, ServerOptions};
use super::shutdown::{RunningServer, ServerHandle};
use crate::dispatch::{ServerCore, internal};
use crate::transport::{self, EmbeddedClient};
use crate::workspace::{Host, initialize};

/// Creates or completes a workspace, then releases its lock.
///
/// The workspace is the directory given by [`InitOptions`] itself. Directories above it are not
/// searched. Files that exist already are kept byte for byte, except that `.gitignore` gains one
/// line when it does not cover `.mdctrl/` yet. An interrupted call can be repeated.
pub fn init_workspace(options: InitOptions) -> Result<InitReport, ErrorReport> {
    initialize(&Host::default(), &options)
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
