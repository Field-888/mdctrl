//! Uses the public types of the server and the interface as an outside crate.
//!
//! No server runs here. Calls that need one are checked by signature only.

use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::time::Duration;

use mdctrl_protocol::domain::search::{SearchQueryPrimitive, SearchQueryReply, SearchQueryRequest};
use mdctrl_protocol::runtime::{Hello, JobInfo, Welcome};
use mdctrl_protocol::{
    ErrorInfo, EventScope, EventTopic, JobId, Reply, RequestId, RequestMeta, SubscriptionId,
    WorkspaceId,
};
use mdctrl_server::{
    ClientError, EmbeddedClient, InitItem, InitOptions, ServerHandle, ServerMessage, ServerOptions,
    StartupMode, init_workspace, report_to_error_info, start_embedded,
};
use mdctrl_tui::{
    Backend, BackendError, BackendMessage, ColorChoice, TerminalIo, TuiError, TuiOptions,
    TuiOutcome, UiRequest,
};

type Client = EmbeddedClient;
type SearchReply = Result<Reply<SearchQueryReply>, ClientError>;
type Wait = fn(&mut Client, SearchQueryRequest, RequestMeta, Duration) -> SearchReply;
type Subscription = Result<SubscriptionId, ClientError>;
type SubscribeCall = fn(&mut Client, Vec<EventScope>, Option<Vec<EventTopic>>) -> Subscription;

#[test]
fn the_embedded_client_has_the_agreed_signatures() {
    let _: fn(&mut Client, Hello) -> Result<Welcome, ClientError> = Client::hello;
    let _: fn(&mut Client, SearchQueryRequest, RequestMeta) -> Result<RequestId, ClientError> =
        Client::request::<SearchQueryPrimitive>;
    let _: Wait = Client::request_wait::<SearchQueryPrimitive>;
    let _: fn(&mut Client, Duration) -> Result<Option<ServerMessage>, ClientError> = Client::poll;
    let _: fn(&mut Client, RequestId) -> Result<(), ClientError> = Client::cancel;
    let _: SubscribeCall = Client::subscribe;
    let _: fn(&mut Client, SubscriptionId) -> Result<(), ClientError> = Client::unsubscribe;
    let _: fn(&mut Client, JobId) -> Result<JobInfo, ClientError> = Client::job_status;
    let _: fn(&mut Client, JobId) -> Result<JobInfo, ClientError> = Client::job_cancel;
    let _: fn(Client) -> Result<(), ClientError> = Client::close;
    let _: fn(&ServerHandle) -> &WorkspaceId = ServerHandle::workspace_id;
    let _: fn(ServerHandle) -> Result<(), ErrorInfo> =
        |handle| handle.shutdown().map_err(report_to_error_info);
    fn is_send<T: Send>() {}
    is_send::<Client>();
    is_send::<ServerHandle>();
}

#[test]
fn startup_failures_project_to_protocol_errors() {
    // Never created, so that no call can leave a workspace behind.
    let missing = std::env::temp_dir().join(format!("mdctrl-missing-{}", std::process::id()));
    let started = start_embedded(ServerOptions {
        root_hint: Some(missing.clone()),
        cwd: missing.clone(),
        mode: StartupMode::default(),
    });
    let info: ErrorInfo = report_to_error_info(started.err().unwrap());
    assert_eq!(info.code.as_ref(), "workspace.not_found");

    let created: Result<Vec<InitItem>, ErrorInfo> = init_workspace(InitOptions {
        root_hint: Some(missing.clone()),
        cwd: missing.clone(),
    })
    .map(|report| report.created)
    .map_err(report_to_error_info);
    assert_eq!(created.unwrap_err().code.as_ref(), "workspace.not_found");
    assert!(!missing.exists());
}

/// Adapter written against public types only.
struct Adapter<'a>(&'a mut Client);

impl Backend for Adapter<'_> {
    fn send(&mut self, request: UiRequest) -> Result<RequestId, BackendError> {
        match request {
            UiRequest::SearchQuery { request } => self
                .0
                .request::<SearchQueryPrimitive>(request, RequestMeta::default())
                .map_err(|_| BackendError::Disconnected),
            _ => Err(BackendError::InvalidState),
        }
    }

    fn poll(&mut self, timeout: Duration) -> Result<Option<BackendMessage>, BackendError> {
        match self.0.poll(timeout) {
            Ok(Some(ServerMessage::Closed { reason })) => {
                Ok(Some(BackendMessage::Closed { error: reason }))
            }
            Ok(_) => Ok(None),
            Err(_) => Err(BackendError::Disconnected),
        }
    }

    fn cancel(&mut self, id: RequestId) -> Result<(), BackendError> {
        self.0.cancel(id).map_err(|_| BackendError::Disconnected)
    }

    fn close(&mut self) -> Result<(), BackendError> {
        Ok(())
    }
}

/// Backend without a server.
struct Offline;

impl Backend for Offline {
    fn send(&mut self, _request: UiRequest) -> Result<RequestId, BackendError> {
        Err(BackendError::Disconnected)
    }

    fn poll(&mut self, _timeout: Duration) -> Result<Option<BackendMessage>, BackendError> {
        Err(BackendError::Disconnected)
    }

    fn cancel(&mut self, _id: RequestId) -> Result<(), BackendError> {
        Err(BackendError::Disconnected)
    }

    fn close(&mut self) -> Result<(), BackendError> {
        Ok(())
    }
}

#[derive(Default)]
struct TestTerminal {
    entered: bool,
    restored: bool,
}

impl TerminalIo for TestTerminal {
    fn enter(&mut self) -> std::io::Result<()> {
        self.entered = true;
        Ok(())
    }

    fn restore(&mut self) -> std::io::Result<()> {
        self.restored = true;
        Ok(())
    }

    fn size(&self) -> std::io::Result<(u16, u16)> {
        Ok((80, 24))
    }
}

#[test]
fn the_interface_runs_on_an_outside_backend() {
    let _: fn(&mut Client, TuiOptions) -> Result<TuiOutcome, TuiError> =
        |client, options| mdctrl_tui::run(&mut Adapter(client), options);

    let options = |interrupted| TuiOptions {
        initial_path: None,
        initial_pane: None,
        color: ColorChoice::Auto,
        theme: None,
        interrupt: Arc::new(AtomicBool::new(interrupted)),
    };
    let mut terminal = TestTerminal::default();
    let outcome = mdctrl_tui::run_with_terminal(&mut Offline, &mut terminal, options(false))
        .expect("the offline backend closes the session cleanly");
    assert_eq!(outcome, TuiOutcome::ServerClosed);
    assert!(terminal.entered);
    assert!(terminal.restored);
    let outcome = mdctrl_tui::run(&mut Offline, options(true));
    assert_eq!(outcome.unwrap(), TuiOutcome::Interrupted);
}
