//! `open` command.

use std::io::Write;
use std::sync::atomic::Ordering;

use mdctrl_protocol::Primitive;
use mdctrl_protocol::domain::document::{
    DocumentBacklinksPrimitive, DocumentLinksPrimitive, DocumentListPrimitive,
    DocumentMetadataPrimitive, DocumentOutlinePrimitive, DocumentViewPrimitive,
};
use mdctrl_protocol::domain::index::{
    IndexRebuildPrimitive, IndexStatusPrimitive, IndexUpdatePrimitive,
};
use mdctrl_protocol::domain::search::{SearchFindPrimitive, SearchQueryPrimitive};
use mdctrl_protocol::domain::workspace::WorkspaceStatusPrimitive;
use mdctrl_server::{ServerOptions, StartupMode};
use mdctrl_tui::{ColorChoice, PaneId, TuiOptions, TuiOutcome};

use crate::CliIo;
use crate::app::{ServerSession, cli_hello};
use crate::cli::{GlobalOptions, OpenArgs, PaneArg};
use crate::commands::finish_session;
use crate::error::{CliFailure, internal, session_closed};
use crate::path;

/// Executes `open`: starts a full server, hands the terminal to the TUI and
/// finishes the session and lock before returning the exit status.
pub(crate) fn run(
    global: &GlobalOptions,
    io: &mut CliIo,
    args: &OpenArgs,
) -> Result<(), CliFailure> {
    if io.interrupt.load(Ordering::Relaxed) {
        return Err(CliFailure::Interrupted);
    }
    let path = path::document_path(&args.path)?;
    if global.verbose {
        let _ = writeln!(io.err, "verbose: open pane={:?}", args.pane);
    }
    let options = ServerOptions {
        root_hint: global.workspace.clone(),
        cwd: io.cwd.clone(),
        mode: StartupMode::Full,
    };
    let mut session = ServerSession::start(options, cli_hello(required_primitives()))?;
    let color = if global.no_color || io.env.no_color {
        ColorChoice::Never
    } else {
        ColorChoice::Auto
    };
    let tui_options = TuiOptions {
        initial_path: Some(path),
        initial_pane: Some(pane_id(args.pane)),
        color,
        theme: None,
        interrupt: io.interrupt.clone(),
    };
    let result = match session.run_tui(tui_options) {
        Ok(TuiOutcome::Exited) => Ok(()),
        Ok(TuiOutcome::ServerClosed) => Err(CliFailure::from_error(session_closed())),
        Ok(TuiOutcome::Interrupted) => Err(CliFailure::Interrupted),
        Err(error) => Err(CliFailure::from_error(internal(format!(
            "terminal interface failed: {error}"
        )))),
    };
    finish_session(session, result)
}

fn pane_id(pane: PaneArg) -> PaneId {
    match pane {
        PaneArg::Nav => PaneId::FileTree,
        PaneArg::Document => PaneId::Document,
        PaneArg::Context => PaneId::Context,
    }
}

/// Every MVP1 service primitive required by `open`, as listed in the clients
/// interface table.
fn required_primitives() -> Vec<mdctrl_protocol::PrimitiveId> {
    vec![
        WorkspaceStatusPrimitive::descriptor().id.clone(),
        DocumentListPrimitive::descriptor().id.clone(),
        DocumentViewPrimitive::descriptor().id.clone(),
        DocumentMetadataPrimitive::descriptor().id.clone(),
        DocumentOutlinePrimitive::descriptor().id.clone(),
        DocumentLinksPrimitive::descriptor().id.clone(),
        DocumentBacklinksPrimitive::descriptor().id.clone(),
        SearchQueryPrimitive::descriptor().id.clone(),
        SearchFindPrimitive::descriptor().id.clone(),
        IndexStatusPrimitive::descriptor().id.clone(),
        IndexUpdatePrimitive::descriptor().id.clone(),
        IndexRebuildPrimitive::descriptor().id.clone(),
    ]
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;
    use std::io;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::time::{Duration, Instant};

    use mdctrl_protocol::DocumentPath;
    use mdctrl_server::{InitOptions, init_workspace};
    use mdctrl_tui::{
        Backend, BackendMessage, TerminalIo, UiRequest, UiResponse, run_with_terminal,
    };

    use super::*;
    use crate::tui_backend::CliBackend;

    struct HeadlessTerminal;

    impl TerminalIo for HeadlessTerminal {
        fn enter(&mut self) -> io::Result<()> {
            Ok(())
        }

        fn restore(&mut self) -> io::Result<()> {
            Ok(())
        }

        fn size(&self) -> io::Result<(u16, u16)> {
            Ok((80, 24))
        }
    }

    #[test]
    fn open_requires_every_service_primitive_once() {
        let primitives = required_primitives();
        assert_eq!(primitives.len(), 12);
        let unique: BTreeSet<_> = primitives.iter().collect();
        assert_eq!(unique.len(), primitives.len());
        assert_eq!(
            primitives[0].as_ref(),
            "workspace.status",
            "the list starts with workspace.status"
        );
        assert!(primitives.iter().any(|id| id.as_ref() == "index.rebuild"));
    }

    #[test]
    fn pane_arguments_map_to_tui_panes() {
        assert_eq!(pane_id(PaneArg::Nav), PaneId::FileTree);
        assert_eq!(pane_id(PaneArg::Document), PaneId::Document);
        assert_eq!(pane_id(PaneArg::Context), PaneId::Context);
    }

    #[test]
    fn real_session_serves_cli_backend_and_tui_then_releases_the_lock() {
        let directory =
            std::env::temp_dir().join(format!("mdctrl-open-real-session-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&directory);
        std::fs::create_dir_all(directory.join("docs")).unwrap();
        std::fs::write(
            directory.join("docs/alpha.md"),
            "# Alpha\n\nBody text for the reader.\n",
        )
        .unwrap();
        init_workspace(InitOptions {
            root_hint: Some(directory.clone()),
            cwd: directory.clone(),
        })
        .unwrap();

        let options = ServerOptions {
            root_hint: Some(directory.clone()),
            cwd: directory.clone(),
            mode: StartupMode::Full,
        };
        let mut session =
            ServerSession::start(options.clone(), cli_hello(required_primitives())).unwrap();

        // A real request/response proves that the backend decodes server replies.
        let mut backend = CliBackend::new(&mut session.client);
        let id = backend.send(UiRequest::WorkspaceStatus).unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        let mut got_status = false;
        while Instant::now() < deadline {
            match backend.poll(Duration::from_millis(50)).unwrap() {
                Some(BackendMessage::Response {
                    id: response_id,
                    response: UiResponse::WorkspaceStatus(reply),
                    ..
                }) => {
                    assert_eq!(response_id, id);
                    assert!(reply.error.is_none(), "{:?}", reply.error);
                    assert!(reply.data.is_some());
                    got_status = true;
                    break;
                }
                Some(BackendMessage::Closed { error }) => panic!("session closed: {error:?}"),
                Some(_) => {}
                None => {}
            }
        }
        assert!(got_status, "no workspace.status response");
        backend.close().unwrap();

        // The event loop drives the real server with initial subscriptions and document reads.
        let interrupt = Arc::new(AtomicBool::new(false));
        let signal = Arc::clone(&interrupt);
        let timer = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(300));
            signal.store(true, Ordering::Relaxed);
        });
        let tui_options = TuiOptions {
            initial_path: Some(DocumentPath::new("docs/alpha.md").unwrap()),
            initial_pane: Some(PaneId::Document),
            color: ColorChoice::Never,
            theme: None,
            interrupt,
        };
        let mut terminal = HeadlessTerminal;
        let outcome = run_with_terminal(
            &mut CliBackend::new(&mut session.client),
            &mut terminal,
            tui_options,
        )
        .unwrap();
        timer.join().unwrap();
        assert_eq!(outcome, TuiOutcome::Interrupted);
        session.finish().unwrap();

        // The lock is free again, so another full session can start immediately.
        let reopened = ServerSession::start(options, cli_hello(required_primitives())).unwrap();
        reopened.finish().unwrap();
        std::fs::remove_dir_all(&directory).unwrap();
    }
}
