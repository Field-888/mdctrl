//! Server life cycle of a command.

use std::time::Instant;

use mdctrl_protocol::runtime::{ColorDepth, ImageProtocol, TerminalProfile, ThemeMode};
use mdctrl_protocol::{ClientKind, Primitive, PrimitiveId, Reply};
use mdctrl_server::{
    ClientError, ServerHandle, ServerOptions, report_to_error_info, start_embedded,
};
use mdctrl_tui::{TuiError, TuiOptions, TuiOutcome};

use crate::client::{EmbeddedClientAdapter, HelloProfile};
use crate::error::{CliFailure, internal};
use crate::tui_backend::CliBackend;

/// Builds the CLI handshake profile for one command.
pub(crate) fn cli_hello(required: Vec<PrimitiveId>) -> HelloProfile {
    HelloProfile {
        kind: ClientKind::Cli,
        required,
        optional: Vec::new(),
        terminal: TerminalProfile {
            width: 80,
            height: 24,
            cell_width_px: None,
            cell_height_px: None,
            color_depth: ColorDepth::Mono,
            image_protocol: ImageProtocol::None,
            theme_mode: ThemeMode::Unknown,
        },
    }
}

/// Server and session of one command.
///
/// Field order matters: the client is dropped before the handle.
pub(crate) struct ServerSession {
    client: EmbeddedClientAdapter,
    handle: ServerHandle,
}

#[cfg_attr(
    not(test),
    expect(dead_code, reason = "called by commands, clients tasks 4 and 8")
)]
impl ServerSession {
    /// Starts a server and opens the session.
    pub(crate) fn start(options: ServerOptions, hello: HelloProfile) -> Result<Self, CliFailure> {
        let (handle, client) = start_embedded(options)
            .map_err(|report| CliFailure::from_error(report_to_error_info(report)))?;
        match EmbeddedClientAdapter::handshake(client, hello) {
            Ok(client) => Ok(Self { client, handle }),
            Err(error) => {
                stop(handle)?;
                Err(CliFailure::from_client(error, Vec::new()))
            }
        }
    }

    /// Sends a request and waits until `deadline`.
    pub(crate) fn wait<P: Primitive>(
        &mut self,
        request: P::Request,
        deadline: Instant,
    ) -> Result<Reply<P::Reply>, ClientError> {
        self.client.wait::<P>(request, deadline)
    }

    /// Largest number of results the server allows in one page.
    pub(crate) fn max_results(&self) -> u32 {
        self.client.max_results()
    }

    /// Runs the terminal interface on this session. Call [`finish`](Self::finish) afterwards.
    pub(crate) fn run_tui(&mut self, options: TuiOptions) -> Result<TuiOutcome, TuiError> {
        mdctrl_tui::run(&mut CliBackend::new(&mut self.client), options)
    }

    /// Closes the session, then stops the server and releases the lock.
    pub(crate) fn finish(self) -> Result<(), CliFailure> {
        let Self { client, handle } = self;
        let closed = client.close();
        if handle.shutdown().is_err() {
            return Err(CliFailure::from_error(internal(
                "failed to stop the server",
            )));
        }
        closed.map_err(|_| CliFailure::from_error(internal("failed to close the session")))
    }
}

fn stop(handle: ServerHandle) -> Result<(), CliFailure> {
    handle
        .shutdown()
        .map_err(|report| CliFailure::from_error(report_to_error_info(report)))
}

#[cfg(test)]
mod tests {
    use mdctrl_protocol::domain::index::IndexStatusPrimitive;
    use mdctrl_protocol::domain::workspace::WorkspaceStatusPrimitive;
    use mdctrl_protocol::runtime::{ColorDepth, ImageProtocol, TerminalProfile, ThemeMode};
    use mdctrl_protocol::{ClientKind, Primitive};
    use mdctrl_server::StartupMode;

    use super::*;

    #[test]
    fn a_session_reports_why_the_server_does_not_start() {
        let name = format!("mdctrl-session-{}", std::process::id());
        let directory = std::env::temp_dir().join(name);
        std::fs::create_dir(&directory).unwrap();
        // Ends the search for a workspace here, whatever the directories above contain.
        std::fs::write(directory.join("mdctrl.toml"), "").unwrap();
        let options = ServerOptions {
            root_hint: None,
            cwd: directory.clone(),
            mode: StartupMode::Inspect,
        };
        let hello = HelloProfile {
            kind: ClientKind::Cli,
            required: vec![
                WorkspaceStatusPrimitive::descriptor().id.clone(),
                IndexStatusPrimitive::descriptor().id.clone(),
            ],
            optional: Vec::new(),
            terminal: TerminalProfile {
                width: 80,
                height: 24,
                cell_width_px: None,
                cell_height_px: None,
                color_depth: ColorDepth::Mono,
                image_protocol: ImageProtocol::None,
                theme_mode: ThemeMode::Unknown,
            },
        };
        let started = ServerSession::start(options, hello);
        std::fs::remove_dir_all(directory).unwrap();
        let Err(CliFailure::Failed { error, .. }) = started else {
            panic!("expected a startup failure");
        };
        assert_eq!(error.code.as_ref(), "workspace.not_initialized");

        // The rest of the life cycle needs a running server. Only the signatures are checked.
        let _: fn(ServerSession) -> Result<(), CliFailure> = ServerSession::finish;
        let _: fn(&mut ServerSession, TuiOptions) -> Result<TuiOutcome, TuiError> =
            ServerSession::run_tui;
    }
}
