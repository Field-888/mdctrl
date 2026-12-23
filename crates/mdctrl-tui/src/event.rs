//! Synchronous event loop, protocol message handling and frame composition.

use std::collections::{BTreeSet, HashMap};
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use crossterm::event::Event;
use mdctrl_protocol::domain::document::{
    self, DocumentListReply, DocumentListRequest, DocumentViewRequest,
};
use mdctrl_protocol::domain::index::{self, IndexState};
use mdctrl_protocol::domain::search::{
    SearchFindReply, SearchFindRequest, SearchQueryReply, SearchQueryRequest,
};
use mdctrl_protocol::domain::workspace;
use mdctrl_protocol::runtime::{JobInfo, ThemeMode};
use mdctrl_protocol::{
    DocumentPath, ErrorInfo, EventScope, EventTopic, JobId, PageRequest, RequestId, Timestamp,
    ViewGeneration, Viewport, Warning,
};
use ratatui::buffer::Buffer as RatatuiBuffer;
use ratatui::layout::Rect as RatatuiRect;
use ratatui::style::{Color as RatatuiColor, Modifier as RatatuiModifier, Style as RatatuiStyle};

use crate::app::{TuiError, TuiOptions, TuiOutcome};
use crate::backend::{
    Backend, BackendError, BackendEvent, BackendMessage, BackendReply, JobEvent, UiRequest,
    UiResponse,
};
use crate::input::{self, Action, ConfirmKind, InputMode, KeyMap, SearchKind};
use crate::pane::{LayoutBounds, PaneLayout, Rect, compute_layout};
use crate::raster::{
    CellGrid, RenderInput, display_width, fit_width, render_view_with_diagnostics, sanitize,
    truncate_to_width,
};
use crate::state::{ContextTab, DirtyFlags, DocumentViewState, PaneId, ViewSession};
use crate::terminal::{TerminalCapabilities, TerminalIo};
use crate::theme::{
    CellStyle, ColorChoice, Modifiers, Theme, ThemeColor, ThemeName, no_color_from_env,
};

const MAX_MESSAGES_PER_FRAME: usize = 32;
const FRAME_BUDGET: Duration = Duration::from_millis(16);
const SEARCH_DEBOUNCE: Duration = Duration::from_millis(150);
const TOAST_LIFETIME: Duration = Duration::from_secs(3);
const FILES_LIMIT: u32 = 100;
const SEARCH_LIMIT: u32 = 50;
const MAX_TREE_DOCUMENTS: usize = 50_000;

#[derive(Clone, Debug)]
enum Pending {
    SubscribeSession,
    SubscribeWorkspace,
    WorkspaceStatus,
    IndexStatus,
    DocumentList {
        offset: u32,
    },
    DocumentView {
        path: DocumentPath,
        generation: ViewGeneration,
        width: u32,
        height: u32,
        start_line: u32,
        latest: bool,
    },
    Search {
        kind: SearchKind,
        sequence: u64,
    },
    JobAccepted,
    JobStatus,
    Other,
}

#[derive(Clone, Debug)]
struct SearchRow {
    path: DocumentPath,
    title: Option<String>,
    snippet: Option<String>,
}

/// Runs the synchronous interface loop. The caller has already entered the
/// terminal and is responsible for restoring it.
pub(crate) fn run_loop(
    backend: &mut dyn Backend,
    terminal: &mut dyn TerminalIo,
    options: &TuiOptions,
) -> Result<TuiOutcome, TuiError> {
    EventLoop::new(backend, terminal, options)?.run()
}

struct EventLoop<'a> {
    backend: &'a mut dyn Backend,
    terminal: &'a mut dyn TerminalIo,
    options: &'a TuiOptions,
    state: ViewSession,
    theme: Theme,
    color: ColorChoice,
    no_color: bool,
    caps: TerminalCapabilities,
    size: (u16, u16),
    pending: HashMap<RequestId, Pending>,
    subscribe_session_done: bool,
    subscribe_workspace_done: bool,
    snapshots_sent: bool,
    search_deadline: Option<Instant>,
    search_sequence: u64,
    search_hits: Vec<SearchRow>,
    search_error: Option<ErrorInfo>,
    search_loading: bool,
    accepted_jobs: BTreeSet<JobId>,
    idempotency_counter: u64,
    scan_updated_at: Option<Timestamp>,
    last_cursor: Option<(u16, u16)>,
}

impl<'a> EventLoop<'a> {
    fn new(
        backend: &'a mut dyn Backend,
        terminal: &'a mut dyn TerminalIo,
        options: &'a TuiOptions,
    ) -> Result<Self, TuiError> {
        let size = terminal.size().map_err(TuiError::Terminal)?;
        let mut caps = terminal.capabilities();
        caps.width = u32::from(size.0);
        caps.height = u32::from(size.1);
        let theme = Theme::new(ThemeName::resolve(options.theme, caps.theme_mode));
        let color = options.color;
        let no_color = no_color_from_env();

        let mut state = ViewSession::new(InputMode::Normal, PaneId::Document, ContextTab::Outline);
        state.path = options.initial_path.clone();
        if let Some(pane) = options.initial_pane
            && pane != PaneId::Document
            && pane != PaneId::Status
        {
            let layout = compute_layout(
                Rect::new(0, 0, size.0, size.1),
                pane,
                state.context_tab,
                LayoutBounds::default(),
            );
            if layout.shows_inline(pane) {
                state.focus = pane;
            } else {
                state.push_mode(InputMode::Panel(pane), Some(pane));
            }
        }

        Ok(Self {
            backend,
            terminal,
            options,
            state,
            theme,
            color,
            no_color,
            caps,
            size,
            pending: HashMap::new(),
            subscribe_session_done: false,
            subscribe_workspace_done: false,
            snapshots_sent: false,
            search_deadline: None,
            search_sequence: 0,
            search_hits: Vec::new(),
            search_error: None,
            search_loading: false,
            accepted_jobs: BTreeSet::new(),
            idempotency_counter: 0,
            scan_updated_at: None,
            last_cursor: None,
        })
    }

    fn run(mut self) -> Result<TuiOutcome, TuiError> {
        if let Some(outcome) = self.send_initial_subscriptions() {
            self.close_backend();
            return Ok(outcome);
        }

        loop {
            if self.options.interrupt.load(Ordering::Relaxed) {
                self.close_backend();
                return Ok(TuiOutcome::Interrupted);
            }
            self.prune_timers(Instant::now());
            if self.state.dirty.any() {
                self.render()?;
                self.state.dirty.clear();
            }

            let timeout = self.next_timeout(Instant::now());
            let event = self.terminal.poll(timeout).map_err(TuiError::Terminal)?;
            let had_event = event.is_some();
            if let Some(event) = event
                && let Some(action) = self.map_terminal_event(&event)
            {
                if let Some(outcome) = self.dispatch_action(action)? {
                    self.close_backend();
                    return Ok(outcome);
                }
                self.normalize_focus();
            }

            let mut received = 0usize;
            let mut outcome = None;
            for _ in 0..MAX_MESSAGES_PER_FRAME {
                match self.backend.poll(Duration::ZERO) {
                    Ok(Some(message)) => {
                        received += 1;
                        outcome = self.handle_backend_message(message);
                        if outcome.is_some() {
                            break;
                        }
                    }
                    Ok(None) => break,
                    Err(error) => {
                        outcome = self.handle_backend_error(error);
                        if outcome.is_some() {
                            break;
                        }
                    }
                }
            }
            self.prune_timers(Instant::now());
            if let Some(outcome) = outcome {
                self.close_backend();
                return Ok(outcome);
            }
            if self.state.dirty.any() {
                self.render()?;
                self.state.dirty.clear();
            }
            if !had_event && received == 0 && !timeout.is_zero() {
                // A custom test terminal may return immediately instead of
                // waiting; keep the loop from spinning at 100% CPU.
                std::thread::sleep(Duration::from_millis(1));
            }
        }
    }

    fn close_backend(&mut self) {
        let _ = self.backend.close();
    }

    fn map_terminal_event(&self, event: &Event) -> Option<Action> {
        let focus = match self.state.mode {
            InputMode::Panel(pane) => pane,
            _ => self.state.focus,
        };
        input::map_event(self.state.mode, focus, event)
    }

    fn send_initial_subscriptions(&mut self) -> Option<TuiOutcome> {
        let session_request = UiRequest::Subscribe {
            scopes: vec![EventScope::Session],
            topics: None,
        };
        if let Some(outcome) = self.send_request(session_request, Pending::SubscribeSession) {
            return Some(outcome);
        }
        let topics: Vec<EventTopic> = vec![
            workspace::topics::SCAN_UPDATED.clone(),
            workspace::topics::CONFIG_CHANGED.clone(),
            index::topics::UPDATED.clone(),
            index::topics::FAILED.clone(),
        ];
        let workspace_request = UiRequest::Subscribe {
            scopes: vec![EventScope::Workspace],
            topics: Some(topics),
        };
        self.send_request(workspace_request, Pending::SubscribeWorkspace)
    }

    fn send_request(&mut self, request: UiRequest, pending: Pending) -> Option<TuiOutcome> {
        match self.backend.send(request) {
            Ok(id) => {
                self.pending.insert(id, pending);
                None
            }
            Err(BackendError::Disconnected | BackendError::InvalidState) => {
                Some(TuiOutcome::ServerClosed)
            }
            Err(BackendError::Protocol(error)) => {
                self.state.set_error(&error);
                None
            }
            Err(BackendError::Busy) => {
                self.state.set_status("server busy; retry shortly");
                None
            }
        }
    }

    fn handle_backend_error(&mut self, error: BackendError) -> Option<TuiOutcome> {
        match error {
            BackendError::Disconnected | BackendError::InvalidState => {
                Some(TuiOutcome::ServerClosed)
            }
            BackendError::Protocol(error) => {
                self.state.set_error(&error);
                None
            }
            BackendError::Busy => {
                self.state.set_status("server busy; retry shortly");
                None
            }
        }
    }

    fn maybe_send_snapshots(&mut self) {
        if self.snapshots_sent || !self.subscribe_session_done || !self.subscribe_workspace_done {
            return;
        }
        self.snapshots_sent = true;
        if self.send_request(UiRequest::WorkspaceStatus, Pending::WorkspaceStatus)
            == Some(TuiOutcome::ServerClosed)
        {
            return;
        }
        let _ = self.send_request(UiRequest::IndexStatus, Pending::IndexStatus);
        let _ = self.send_request(
            UiRequest::DocumentList {
                request: DocumentListRequest {
                    prefix: None,
                    page: PageRequest {
                        offset: 0,
                        limit: FILES_LIMIT,
                    },
                },
            },
            Pending::DocumentList { offset: 0 },
        );
        if let Some(path) = self.options.initial_path.clone() {
            let _ = self.open_path(path, false);
        }
    }

    fn handle_backend_message(&mut self, message: BackendMessage) -> Option<TuiOutcome> {
        match message {
            BackendMessage::Response {
                id,
                generation,
                response,
            } => self.handle_response(id, generation, response),
            BackendMessage::Event(event) => self.handle_event(event),
            BackendMessage::Closed { error } => {
                if let Some(error) = error {
                    self.state.set_error(&error);
                }
                Some(TuiOutcome::ServerClosed)
            }
        }
    }

    fn handle_response(
        &mut self,
        id: RequestId,
        generation: Option<ViewGeneration>,
        response: UiResponse,
    ) -> Option<TuiOutcome> {
        let pending = self.pending.remove(&id);
        match response {
            UiResponse::Subscribed(reply) => {
                self.store_subscription_warnings(&reply);
                if let Some(subscription_id) =
                    reply.data.as_ref().map(|data| data.subscription_id.clone())
                {
                    self.state.subscriptions.push(subscription_id);
                }
                if let Some(error) = &reply.error {
                    self.state.set_error(error);
                }
                match pending {
                    Some(Pending::SubscribeSession) => self.subscribe_session_done = true,
                    Some(Pending::SubscribeWorkspace) => self.subscribe_workspace_done = true,
                    _ => {
                        self.subscribe_session_done = true;
                        self.subscribe_workspace_done = true;
                    }
                }
                self.maybe_send_snapshots();
                None
            }
            UiResponse::WorkspaceStatus(reply) => {
                self.apply_reply_metadata(&reply);
                match reply.data {
                    Some(status) => {
                        self.state.workspace_status = Some(status);
                        self.state.dirty.set(DirtyFlags::STATUS);
                    }
                    None => {
                        if let Some(error) = reply.error {
                            self.state.set_error(&error);
                        }
                    }
                }
                None
            }
            UiResponse::IndexStatus(reply) => {
                self.apply_reply_metadata(&reply);
                match reply.data {
                    Some(status) => {
                        self.state.index_status = Some(status);
                        self.state.dirty.set(DirtyFlags::STATUS);
                    }
                    None => {
                        if let Some(error) = reply.error {
                            self.state.set_error(&error);
                        }
                    }
                }
                None
            }
            UiResponse::DocumentList(reply) => {
                self.handle_document_list(pending, reply);
                None
            }
            UiResponse::DocumentView(reply) => {
                self.handle_document_view(pending, generation, reply);
                None
            }
            UiResponse::SearchQuery(reply) => {
                self.handle_search_query(pending, reply);
                None
            }
            UiResponse::SearchFind(reply) => {
                self.handle_search_find(pending, reply);
                None
            }
            UiResponse::JobAccepted(reply) => {
                self.apply_reply_metadata(&reply);
                if let Some(accepted) = reply.data {
                    let job_id = accepted.job_id;
                    self.accepted_jobs.insert(job_id.clone());
                    let _ = self.send_request(
                        UiRequest::Subscribe {
                            scopes: vec![EventScope::Job(job_id)],
                            topics: None,
                        },
                        Pending::Other,
                    );
                }
                None
            }
            UiResponse::JobInfo(reply) => {
                self.apply_reply_metadata(&reply);
                let _was_status = matches!(pending, Some(Pending::JobStatus));
                if let Some(info) = reply.data {
                    self.apply_job_info(info);
                }
                None
            }
            UiResponse::DocumentMetadata(reply) => {
                self.finish_generic_reply(&reply);
                None
            }
            UiResponse::DocumentOutline(reply) => {
                self.finish_generic_reply(&reply);
                None
            }
            UiResponse::DocumentLinks(reply) => {
                self.finish_generic_reply(&reply);
                None
            }
            UiResponse::DocumentBacklinks(reply) => {
                self.finish_generic_reply(&reply);
                None
            }
            UiResponse::Unsubscribed(reply) => {
                self.finish_generic_reply(&reply);
                None
            }
        }
    }

    fn store_subscription_warnings(
        &mut self,
        reply: &BackendReply<mdctrl_protocol::runtime::Subscribed>,
    ) {
        if !reply.warnings.is_empty() {
            self.store_warnings(&reply.warnings);
        }
    }

    fn apply_reply_metadata<T>(&mut self, reply: &BackendReply<T>) {
        if !reply.warnings.is_empty() {
            self.store_warnings(&reply.warnings);
        }
    }

    fn push_toast(&mut self, message: impl Into<String>) {
        self.state
            .add_toast(message, Instant::now() + TOAST_LIFETIME);
    }

    fn finish_generic_reply<T>(&mut self, reply: &BackendReply<T>) {
        self.apply_reply_metadata(reply);
        if let Some(error) = &reply.error {
            self.state.set_error(error);
        }
    }

    fn store_warnings(&mut self, warnings: &[Warning]) {
        for warning in warnings {
            if self.state.warnings.len() < 64 {
                self.state.warnings.push(warning.clone());
            }
        }
        if let Some(warning) = warnings.first() {
            self.push_toast(format!("{}: {}", warning.code, warning.message));
        }
        self.state.dirty.set(DirtyFlags::STATUS);
    }

    fn handle_document_list(
        &mut self,
        pending: Option<Pending>,
        reply: BackendReply<DocumentListReply>,
    ) {
        self.apply_reply_metadata(&reply);
        if let Some(error) = reply.error {
            self.state.set_error(&error);
            return;
        }
        let Some(data) = reply.data else {
            return;
        };
        let offset = match pending {
            Some(Pending::DocumentList { offset }) => offset,
            _ => 0,
        };
        if offset == 0 {
            self.state.documents.clear();
        }
        self.scan_updated_at = Some(data.scan_updated_at.clone());
        self.state.documents.extend(data.documents);
        if self.state.documents.len() > MAX_TREE_DOCUMENTS {
            self.state.documents.truncate(MAX_TREE_DOCUMENTS);
        }
        self.state.dirty.set(DirtyFlags::TREE);
        if data.page.truncated && self.state.documents.len() < MAX_TREE_DOCUMENTS {
            let next_offset = offset.saturating_add(FILES_LIMIT);
            let _ = self.send_request(
                UiRequest::DocumentList {
                    request: DocumentListRequest {
                        prefix: None,
                        page: PageRequest {
                            offset: next_offset,
                            limit: FILES_LIMIT,
                        },
                    },
                },
                Pending::DocumentList {
                    offset: next_offset,
                },
            );
        }
    }

    fn handle_document_view(
        &mut self,
        pending: Option<Pending>,
        generation: Option<ViewGeneration>,
        reply: BackendReply<mdctrl_protocol::domain::view::View>,
    ) {
        self.apply_reply_metadata(&reply);
        let Some(Pending::DocumentView {
            path,
            generation: expected_generation,
            width,
            height,
            start_line,
            latest,
        }) = pending
        else {
            return;
        };
        if generation.is_some_and(|value| value != expected_generation) {
            return;
        }
        if let Some(error) = reply.error {
            let is_current = self.state.document.as_ref().is_some_and(|document| {
                document.path == path && document.requested_generation == expected_generation
            });
            if !is_current {
                return;
            }
            if error.code == document::errors::VERSION_MISMATCH && !latest {
                let _ = self.send_document_view(true);
            } else {
                self.state.set_error(&error);
                if let Some(document) = self.state.document.as_mut() {
                    document.pending = false;
                }
            }
            return;
        }
        let Some(view) = reply.data else {
            return;
        };
        let _ = height;
        if view.document != path {
            return;
        }
        if view.viewport.width != width {
            let is_current = self.state.document.as_ref().is_some_and(|document| {
                document.path == path && document.requested_generation == expected_generation
            });
            if is_current {
                if let Some(document) = self.state.document.as_mut() {
                    document.pending = false;
                }
                let _ = self.send_document_view(false);
            }
            return;
        }
        let desired_scroll = match self.state.document.as_mut() {
            Some(document)
                if document.path == path
                    && document.requested_generation == expected_generation =>
            {
                document.pending = false;
                document.stale = false;
                document.selected_link = None;
                document.view = Some(view);
                if document.scroll == start_line {
                    document.scroll = document
                        .view
                        .as_ref()
                        .map_or(0, |view| view.viewport.start_line);
                }
                document.scroll
            }
            _ => return,
        };
        let visible_start = self
            .state
            .document
            .as_ref()
            .and_then(|document| document.view.as_ref())
            .map_or(start_line, |view| view.viewport.start_line);
        if desired_scroll != visible_start {
            let _ = self.send_document_view(false);
        }
        self.state
            .dirty
            .set(DirtyFlags::DOCUMENT | DirtyFlags::STATUS | DirtyFlags::CONTEXT);
    }

    fn handle_search_query(
        &mut self,
        pending: Option<Pending>,
        reply: BackendReply<SearchQueryReply>,
    ) {
        let Some(Pending::Search { kind, sequence }) = pending else {
            return;
        };
        if kind != SearchKind::FullText || sequence != self.search_sequence {
            return;
        }
        self.search_loading = false;
        self.apply_reply_metadata(&reply);
        if let Some(error) = reply.error {
            self.search_error = Some(error);
            self.search_hits.clear();
        } else if let Some(data) = reply.data {
            self.search_error = None;
            self.search_hits = data
                .hits
                .into_iter()
                .map(|hit| SearchRow {
                    path: hit.path,
                    title: hit.title,
                    snippet: Some(hit.snippet.text),
                })
                .collect();
            self.state.search_selection = 0;
        }
        self.state
            .dirty
            .set(DirtyFlags::OVERLAY | DirtyFlags::STATUS);
    }

    fn handle_search_find(
        &mut self,
        pending: Option<Pending>,
        reply: BackendReply<SearchFindReply>,
    ) {
        let Some(Pending::Search { kind, sequence }) = pending else {
            return;
        };
        if kind != SearchKind::FileName || sequence != self.search_sequence {
            return;
        }
        self.search_loading = false;
        self.apply_reply_metadata(&reply);
        if let Some(error) = reply.error {
            self.search_error = Some(error);
            self.search_hits.clear();
        } else if let Some(data) = reply.data {
            self.search_error = None;
            self.search_hits = data
                .hits
                .into_iter()
                .map(|hit| SearchRow {
                    path: hit.path,
                    title: hit.title,
                    snippet: None,
                })
                .collect();
            self.state.search_selection = 0;
        }
        self.state
            .dirty
            .set(DirtyFlags::OVERLAY | DirtyFlags::STATUS);
    }

    fn apply_job_info(&mut self, info: JobInfo) {
        let job_id = info.job_id.clone();
        let terminal = info.state.is_terminal();
        if terminal {
            self.state.manual_jobs.remove(&job_id);
            self.accepted_jobs.remove(&job_id);
        } else {
            self.state.manual_jobs.insert(job_id.clone(), info);
        }
        if terminal {
            let _ = self.send_request(UiRequest::IndexStatus, Pending::IndexStatus);
        }
        self.state
            .dirty
            .set(DirtyFlags::STATUS | DirtyFlags::OVERLAY);
    }

    fn handle_event(&mut self, event: BackendEvent) -> Option<TuiOutcome> {
        match event {
            BackendEvent::DocumentChanged(changed) => {
                let matches_current = self
                    .state
                    .path
                    .as_ref()
                    .is_some_and(|path| path == &changed.path);
                if matches_current {
                    if let Some(document) = self.state.document.as_mut() {
                        document.stale = true;
                        document.selected_link = None;
                    }
                    let _ = self.send_document_view(true);
                    self.state
                        .dirty
                        .set(DirtyFlags::DOCUMENT | DirtyFlags::STATUS | DirtyFlags::CONTEXT);
                }
                let changed_version = changed.version.clone();
                for summary in &mut self.state.documents {
                    if summary.path == changed.path {
                        summary.state = changed.state;
                        if changed_version.is_some() {
                            summary.version = changed_version.clone();
                        }
                    }
                }
                self.state.dirty.set(DirtyFlags::TREE);
            }
            BackendEvent::WorkspaceScanUpdated(updated) => {
                let needs_reload = self
                    .scan_updated_at
                    .as_ref()
                    .is_none_or(|current| updated.updated_at > *current);
                if needs_reload {
                    self.scan_updated_at = Some(updated.updated_at);
                    let _ = self.send_request(
                        UiRequest::DocumentList {
                            request: DocumentListRequest {
                                prefix: None,
                                page: PageRequest {
                                    offset: 0,
                                    limit: FILES_LIMIT,
                                },
                            },
                        },
                        Pending::DocumentList { offset: 0 },
                    );
                }
                self.state.dirty.set(DirtyFlags::TREE | DirtyFlags::STATUS);
            }
            BackendEvent::WorkspaceConfigChanged(_) => {
                let _ = self.send_request(UiRequest::WorkspaceStatus, Pending::WorkspaceStatus);
                self.state.dirty.set(DirtyFlags::STATUS);
            }
            BackendEvent::IndexUpdated(_) => {
                let _ = self.send_request(UiRequest::IndexStatus, Pending::IndexStatus);
                self.state.dirty.set(DirtyFlags::STATUS);
            }
            BackendEvent::IndexFailed(failed) => {
                self.state.set_error(&failed.error);
                let _ = self.send_request(UiRequest::IndexStatus, Pending::IndexStatus);
            }
            BackendEvent::Job(job) => {
                let info = match job {
                    JobEvent::Queued(info)
                    | JobEvent::Progress(info)
                    | JobEvent::Cancelling(info)
                    | JobEvent::Completed(info)
                    | JobEvent::Failed(info)
                    | JobEvent::Cancelled(info) => info,
                };
                self.apply_job_info(info);
            }
            BackendEvent::ResyncRequired { scopes } => {
                for scope in &scopes {
                    if let EventScope::Job(job_id) = scope {
                        let _ = self.send_request(
                            UiRequest::JobStatus {
                                job_id: job_id.clone(),
                            },
                            Pending::JobStatus,
                        );
                    }
                }
                let _ = self.send_request(UiRequest::WorkspaceStatus, Pending::WorkspaceStatus);
                let _ = self.send_request(UiRequest::IndexStatus, Pending::IndexStatus);
                let _ = self.send_request(
                    UiRequest::DocumentList {
                        request: DocumentListRequest {
                            prefix: None,
                            page: PageRequest {
                                offset: 0,
                                limit: FILES_LIMIT,
                            },
                        },
                    },
                    Pending::DocumentList { offset: 0 },
                );
                if scopes.iter().any(|scope| match scope {
                    EventScope::Document(path) => self
                        .state
                        .path
                        .as_ref()
                        .is_some_and(|current| current == path),
                    _ => true,
                }) && self.state.document.is_some()
                {
                    let _ = self.send_document_view(true);
                }
                self.state.dirty.set(DirtyFlags::ALL);
            }
            BackendEvent::SessionClosing => return Some(TuiOutcome::ServerClosed),
        }
        None
    }

    fn dispatch_action(&mut self, action: Action) -> Result<Option<TuiOutcome>, TuiError> {
        match action {
            Action::Quit => {
                if self.has_running_manual_job() {
                    self.state
                        .push_mode(InputMode::Confirm(ConfirmKind::QuitWithJob), None);
                    self.state.dirty.set(DirtyFlags::OVERLAY);
                    Ok(None)
                } else {
                    Ok(Some(TuiOutcome::Exited))
                }
            }
            Action::CloseOverlay => {
                self.state.close_overlay();
                if self.state.mode == InputMode::Normal {
                    self.normalize_focus();
                }
                self.state
                    .dirty
                    .set(DirtyFlags::OVERLAY | DirtyFlags::STATUS);
                Ok(None)
            }
            Action::Confirm(answer) => {
                let kind = match self.state.mode {
                    InputMode::Confirm(kind) => kind,
                    _ => return Ok(None),
                };
                self.state.close_overlay();
                if answer {
                    match kind {
                        ConfirmKind::RebuildIndex => {
                            let key = self.next_idempotency_key("rebuild");
                            let _ = self.send_request(
                                UiRequest::IndexRebuild {
                                    idempotency_key: key,
                                },
                                Pending::JobAccepted,
                            );
                            self.state.set_status("index rebuild requested");
                        }
                        ConfirmKind::QuitWithJob => return Ok(Some(TuiOutcome::Exited)),
                    }
                }
                self.state
                    .dirty
                    .set(DirtyFlags::OVERLAY | DirtyFlags::STATUS);
                Ok(None)
            }
            Action::FocusNext => {
                self.cycle_focus(true);
                Ok(None)
            }
            Action::FocusPrev => {
                self.cycle_focus(false);
                Ok(None)
            }
            Action::FocusPane(pane) => {
                self.show_pane(pane);
                Ok(None)
            }
            Action::ShowContextTab(tab) => {
                self.state.context_tab = tab;
                self.show_pane(PaneId::Context);
                self.state
                    .dirty
                    .set(DirtyFlags::CONTEXT | DirtyFlags::OVERLAY);
                Ok(None)
            }
            Action::Scroll { pane, delta } => {
                if pane == PaneId::Document || self.state.focus == PaneId::Document {
                    self.scroll_document(delta);
                } else {
                    let current = i64::try_from(self.state.scroll_offset).unwrap_or(0);
                    self.state.scroll_offset = (current + i64::from(delta)).max(0) as usize;
                    self.state.dirty.set(DirtyFlags::TREE | DirtyFlags::CONTEXT);
                }
                Ok(None)
            }
            Action::MoveSelection { delta } => {
                match self.state.mode {
                    InputMode::Help | InputMode::Health | InputMode::IndexPanel => {
                        let current = i64::try_from(self.state.scroll_offset).unwrap_or(0);
                        self.state.scroll_offset = (current + i64::from(delta)).max(0) as usize;
                        self.state.dirty.set(DirtyFlags::OVERLAY);
                    }
                    InputMode::Search(_) => {
                        self.move_search_selection(delta);
                    }
                    _ => match self.state.focus {
                        PaneId::Document => {
                            if delta.abs() >= 1_000_000 {
                                self.scroll_document_edge(delta > 0);
                            } else {
                                self.scroll_document(delta);
                            }
                        }
                        PaneId::FileTree | PaneId::Context => {
                            let current = i64::try_from(self.state.scroll_offset).unwrap_or(0);
                            let next = (current + i64::from(delta)).max(0) as usize;
                            let len = self.state.documents.len();
                            self.state.scroll_offset = if len == 0 { 0 } else { next.min(len - 1) };
                            self.state.dirty.set(DirtyFlags::TREE | DirtyFlags::CONTEXT);
                        }
                        PaneId::Status => {}
                    },
                }
                Ok(None)
            }
            Action::ExpandSelected => {
                self.state
                    .set_status("directory expansion arrives with the workspace tree");
                Ok(None)
            }
            Action::CollapseSelected => {
                self.state
                    .set_status("directory collapse arrives with the workspace tree");
                Ok(None)
            }
            Action::OpenSelected => {
                if self.state.focus == PaneId::FileTree {
                    if let Some(path) = self.selected_tree_path() {
                        let _ = self.open_path(path, true);
                    }
                } else if self.state.focus == PaneId::Context {
                    // Outline and backlinks are populated in later tasks.
                }
                Ok(None)
            }
            Action::SelectLink { delta } => {
                if let Some(document) = self.state.document.as_mut() {
                    document.select_link(delta);
                }
                self.state.dirty.set(DirtyFlags::DOCUMENT);
                Ok(None)
            }
            Action::ActivateLink => {
                let path = self
                    .state
                    .document
                    .as_ref()
                    .and_then(|document| self.selected_link_path(document));
                if let Some(path) = path {
                    let _ = self.open_path(path, true);
                }
                Ok(None)
            }
            Action::StartSearch(kind) => {
                self.state.search_input.clear();
                self.state.search_selection = 0;
                self.search_hits.clear();
                self.search_error = None;
                self.search_loading = false;
                self.search_deadline = None;
                self.state.push_mode(InputMode::Search(kind), None);
                self.state
                    .dirty
                    .set(DirtyFlags::OVERLAY | DirtyFlags::STATUS);
                Ok(None)
            }
            Action::SearchInput(event) => {
                self.state.search_input.apply(&event);
                self.state.search_selection = 0;
                self.search_error = None;
                self.search_deadline = Some(Instant::now() + SEARCH_DEBOUNCE);
                self.state.dirty.set(DirtyFlags::OVERLAY);
                Ok(None)
            }
            Action::SearchSelect { delta } => {
                self.move_search_selection(delta);
                Ok(None)
            }
            Action::SearchPage { .. } => {
                self.state.dirty.set(DirtyFlags::OVERLAY);
                Ok(None)
            }
            Action::SearchPreview => {
                self.open_selected_search(false);
                Ok(None)
            }
            Action::SearchConfirm => {
                self.open_selected_search(true);
                Ok(None)
            }
            Action::SearchCancel => {
                self.search_deadline = None;
                self.search_loading = false;
                self.state.close_overlay();
                self.state
                    .dirty
                    .set(DirtyFlags::OVERLAY | DirtyFlags::STATUS);
                Ok(None)
            }
            Action::OpenIndexPanel => {
                self.state.push_mode(InputMode::IndexPanel, None);
                self.state.dirty.set(DirtyFlags::OVERLAY);
                Ok(None)
            }
            Action::IndexUpdate => {
                let key = self.next_idempotency_key("update");
                let outcome = self.send_request(
                    UiRequest::IndexUpdate {
                        paths: None,
                        idempotency_key: key,
                    },
                    Pending::JobAccepted,
                );
                self.state.set_status("index update requested");
                Ok(outcome)
            }
            Action::IndexRebuildRequest => {
                self.state
                    .push_mode(InputMode::Confirm(ConfirmKind::RebuildIndex), None);
                self.state.dirty.set(DirtyFlags::OVERLAY);
                Ok(None)
            }
            Action::IndexCancelJob => {
                if let Some(job) = self.state.active_manual_job().cloned() {
                    let _ = self.send_request(
                        UiRequest::JobCancel {
                            job_id: job.job_id.clone(),
                        },
                        Pending::Other,
                    );
                    self.state.set_status("cancelling index job");
                } else {
                    self.state.set_status("no cancellable index job");
                }
                Ok(None)
            }
            Action::OpenHealthPlaceholder => {
                self.state.push_mode(InputMode::Health, None);
                self.state.scroll_offset = 0;
                self.state.dirty.set(DirtyFlags::OVERLAY);
                Ok(None)
            }
            Action::OpenHelp => {
                self.state.push_mode(InputMode::Help, None);
                self.state.scroll_offset = 0;
                self.state.dirty.set(DirtyFlags::OVERLAY);
                Ok(None)
            }
            Action::NavigateBack => {
                self.navigate_back();
                Ok(None)
            }
            Action::NavigateForward => {
                self.navigate_forward();
                Ok(None)
            }
            Action::Resize => {
                self.handle_resize()?;
                Ok(None)
            }
        }
    }

    fn has_running_manual_job(&self) -> bool {
        !self.accepted_jobs.is_empty()
            || self
                .state
                .manual_jobs
                .values()
                .any(|job| !job.state.is_terminal())
    }

    fn next_idempotency_key(&mut self, prefix: &str) -> String {
        self.idempotency_counter = self.idempotency_counter.saturating_add(1);
        format!("tui-{prefix}-{}", self.idempotency_counter)
    }

    fn current_layout(&self) -> PaneLayout {
        compute_layout(
            Rect::new(0, 0, self.size.0, self.size.1),
            self.state.focus,
            self.state.context_tab,
            LayoutBounds::default(),
        )
    }

    fn layout_for_focus(&self, focus: PaneId) -> PaneLayout {
        compute_layout(
            Rect::new(0, 0, self.size.0, self.size.1),
            focus,
            self.state.context_tab,
            LayoutBounds::default(),
        )
    }

    fn show_pane(&mut self, pane: PaneId) {
        if pane == PaneId::Status {
            return;
        }
        let layout = self.layout_for_focus(pane);
        if layout.shows_inline(pane) && pane != PaneId::Document {
            let return_focus = if self.state.focus == pane {
                PaneId::Document
            } else {
                self.state.focus
            };
            self.state.reset_mode();
            self.state.focus = return_focus;
            self.state.focus = pane;
        } else if pane == PaneId::Document {
            self.state.reset_mode();
            self.state.focus = PaneId::Document;
        } else if layout.overlay.is_some() || !layout.shows_inline(pane) {
            let return_focus = if self.state.focus == pane || self.state.focus == PaneId::Status {
                PaneId::Document
            } else {
                self.state.focus
            };
            self.state.reset_mode();
            self.state.focus = return_focus;
            self.state.push_mode(InputMode::Panel(pane), Some(pane));
        }
        self.state.dirty.set(
            DirtyFlags::TREE | DirtyFlags::CONTEXT | DirtyFlags::DOCUMENT | DirtyFlags::STATUS,
        );
    }

    fn cycle_focus(&mut self, forward: bool) {
        let layout = self.current_layout();
        if layout.visible_tabs.is_empty() {
            return;
        }
        let current = layout
            .visible_tabs
            .iter()
            .position(|pane| *pane == self.state.focus)
            .unwrap_or(0);
        let len = layout.visible_tabs.len();
        let next = if forward {
            (current + 1) % len
        } else {
            (current + len - 1) % len
        };
        let pane = layout.visible_tabs[next];
        self.show_pane(pane);
    }

    fn open_selected_search(&mut self, confirm: bool) {
        let path = self
            .search_hits
            .get(self.state.search_selection)
            .map(|row| row.path.clone());
        if let Some(path) = path {
            if confirm {
                self.state.reset_mode();
            }
            let _ = self.open_path(path, confirm);
        } else {
            self.state.dirty.set(DirtyFlags::OVERLAY);
        }
    }

    fn normalize_focus(&mut self) {
        if self.state.mode == InputMode::Normal {
            let layout = self.current_layout();
            if self.state.focus == PaneId::Status || !layout.shows_inline(self.state.focus) {
                self.state.focus = PaneId::Document;
                self.state.dirty.set(DirtyFlags::ALL);
            }
        }
    }

    fn handle_resize(&mut self) -> Result<(), TuiError> {
        let new_size = self.terminal.size().map_err(TuiError::Terminal)?;
        let changed = new_size != self.size;
        self.size = new_size;
        self.caps.width = u32::from(new_size.0);
        self.caps.height = u32::from(new_size.1);
        if !changed {
            self.state.dirty.set(DirtyFlags::ALL);
            return Ok(());
        }
        if let InputMode::Panel(pane) = self.state.mode {
            let layout = self.layout_for_focus(pane);
            if layout.shows_inline(pane) {
                self.state.close_overlay();
                self.state.reset_mode();
                self.state.focus = pane;
            }
        }
        self.normalize_focus();
        if let Some(document) = self.state.document.as_ref()
            && document.view.is_some()
        {
            let _ = self.send_document_view(false);
        }
        self.state.dirty.set(DirtyFlags::ALL);
        Ok(())
    }

    fn open_path(&mut self, path: DocumentPath, push_history: bool) -> Option<TuiOutcome> {
        if push_history
            && let Some(current) = self.state.path.clone()
            && current != path
        {
            self.state.navigation_back.push(current);
            self.state.navigation_forward.clear();
        }
        self.state.open_document(path, ViewGeneration(0));
        self.send_document_view(true)
    }

    fn send_document_view(&mut self, latest: bool) -> Option<TuiOutcome> {
        let path = self.state.document.as_ref()?.path.clone();
        let layout = self.current_layout();
        let width = u32::from(layout.document.width.saturating_sub(2).max(1));
        let height = u32::from(layout.document.height.saturating_sub(2).max(1));
        let start_line = self
            .state
            .document
            .as_ref()
            .map_or(0, |document| document.scroll);
        let version = if latest {
            None
        } else {
            self.state
                .document
                .as_ref()
                .and_then(|document| document.view.as_ref())
                .map(|view| view.version.clone())
        };
        let generation = self.state.next_generation();
        if let Some(document) = self.state.document.as_mut() {
            document.requested_generation = generation;
            document.pending = true;
            document.stale = document.view.is_some();
        }
        let request = DocumentViewRequest {
            path: path.clone(),
            viewport: Viewport {
                start_line,
                height,
                width,
            },
            version,
            theme_mode: Some(ThemeMode::from(self.theme.name())),
            source_position: None,
            source_span: None,
        };
        self.send_request(
            UiRequest::DocumentView {
                request,
                generation,
            },
            Pending::DocumentView {
                path,
                generation,
                width,
                height,
                start_line,
                latest,
            },
        )
    }

    fn scroll_document(&mut self, delta: i32) {
        let Some(document) = self.state.document.as_mut() else {
            return;
        };
        document.scroll_by(delta);
        let should_request = document.view.is_some() && !document.pending;
        self.state
            .dirty
            .set(DirtyFlags::DOCUMENT | DirtyFlags::STATUS);
        if should_request {
            let _ = self.send_document_view(false);
        }
    }

    fn scroll_document_edge(&mut self, end: bool) {
        let Some(document) = self.state.document.as_mut() else {
            return;
        };
        document.scroll_to_edge(end);
        let should_request = document.view.is_some() && !document.pending;
        self.state
            .dirty
            .set(DirtyFlags::DOCUMENT | DirtyFlags::STATUS);
        if should_request {
            let _ = self.send_document_view(false);
        }
    }

    fn selected_tree_path(&self) -> Option<DocumentPath> {
        if self.state.documents.is_empty() {
            return None;
        }
        let index = self
            .state
            .scroll_offset
            .min(self.state.documents.len().saturating_sub(1));
        self.state
            .documents
            .get(index)
            .map(|summary| summary.path.clone())
    }

    fn selected_link_path(&self, document: &DocumentViewState) -> Option<DocumentPath> {
        let selected = document.selected_link?;
        let link = document
            .view
            .as_ref()?
            .lines
            .iter()
            .flat_map(|line| line.spans.iter())
            .filter_map(|span| span.link.as_ref())
            .nth(selected)?;
        link.resolved_path.clone()
    }

    fn move_search_selection(&mut self, delta: i32) {
        if self.search_hits.is_empty() {
            self.state.search_selection = 0;
        } else {
            let current = i64::try_from(self.state.search_selection).unwrap_or(0);
            let max = i64::try_from(self.search_hits.len() - 1).unwrap_or(0);
            self.state.search_selection = (current + i64::from(delta)).clamp(0, max) as usize;
        }
        self.state.dirty.set(DirtyFlags::OVERLAY);
    }

    fn navigate_back(&mut self) {
        if let Some(previous) = self.state.navigation_back.pop() {
            if let Some(current) = self.state.path.clone() {
                self.state.navigation_forward.push(current);
            }
            let _ = self.open_path_without_history(previous);
        }
    }

    fn navigate_forward(&mut self) {
        if let Some(next) = self.state.navigation_forward.pop() {
            if let Some(current) = self.state.path.clone() {
                self.state.navigation_back.push(current);
            }
            let _ = self.open_path_without_history(next);
        }
    }

    fn open_path_without_history(&mut self, path: DocumentPath) -> Option<TuiOutcome> {
        self.state.open_document(path, ViewGeneration(0));
        self.send_document_view(true)
    }

    fn next_timeout(&self, now: Instant) -> Duration {
        let mut timeout = FRAME_BUDGET;
        if let Some(deadline) = self.search_deadline {
            let until = deadline.saturating_duration_since(now);
            timeout = timeout.min(until);
        }
        if let Some(expiry) = self.state.toasts.iter().map(|toast| toast.expires_at).min() {
            let until = expiry.saturating_duration_since(now);
            timeout = timeout.min(until);
        }
        timeout
    }

    fn prune_timers(&mut self, now: Instant) {
        self.state.prune_toasts(now);
        if self.search_deadline.is_some_and(|deadline| now >= deadline) {
            self.search_deadline = None;
            self.send_search_request();
        }
    }

    fn send_search_request(&mut self) {
        let InputMode::Search(kind) = self.state.mode else {
            return;
        };
        let query = self.state.search_input.text().to_owned();
        if query.is_empty() {
            self.search_hits.clear();
            self.search_error = None;
            self.search_loading = false;
            return;
        }
        self.search_sequence = self.search_sequence.saturating_add(1);
        let sequence = self.search_sequence;
        self.search_loading = true;
        self.search_error = None;
        let page = PageRequest {
            offset: 0,
            limit: SEARCH_LIMIT,
        };
        let request = match kind {
            SearchKind::FileName => UiRequest::SearchFind {
                request: SearchFindRequest {
                    pattern: query,
                    path: None,
                    page,
                },
            },
            SearchKind::FullText => UiRequest::SearchQuery {
                request: SearchQueryRequest {
                    query,
                    path: None,
                    page,
                },
            },
        };
        let _ = self.send_request(request, Pending::Search { kind, sequence });
        self.state.dirty.set(DirtyFlags::OVERLAY);
    }

    fn render(&mut self) -> Result<(), TuiError> {
        let (width, height) = self.size;
        if width == 0 || height == 0 {
            return Ok(());
        }
        let layout = self.current_layout();
        let mut grid = CellGrid::new(width, height);
        let body = self.text_style();
        let muted = self.token_style(&mdctrl_protocol::domain::view::tokens::MUTED);
        let accent = self.token_style(&mdctrl_protocol::domain::view::tokens::ACCENT);
        let danger = self.token_style(&mdctrl_protocol::domain::view::tokens::DANGER);

        if let Some(rect) = layout.file_tree {
            draw_box(
                &mut grid,
                rect,
                "Files",
                self.state.focus == PaneId::FileTree,
                muted,
            );
            self.draw_tree_content(&mut grid, rect.inner(), body, accent);
        }
        draw_box(
            &mut grid,
            layout.document,
            &self.document_title(),
            self.state.focus == PaneId::Document,
            muted,
        );
        self.draw_document_content(&mut grid, layout.document, muted, accent);

        if let Some(rect) = layout.context {
            draw_box(
                &mut grid,
                rect,
                self.state.context_tab.label(),
                self.state.focus == PaneId::Context,
                muted,
            );
            self.draw_context_content(&mut grid, rect.inner(), body, muted);
        }

        if let Some(rect) = layout.status {
            self.draw_status(&mut grid, rect, muted);
        }

        let overlay = layout.overlay.or_else(|| match self.state.mode {
            InputMode::Normal => None,
            _ => Some(centered_overlay(self.size)),
        });
        let mut cursor = None;
        if let Some(rect) = overlay {
            cursor = self.draw_overlay(&mut grid, rect, body, muted, accent, danger);
        }

        let mut buffer = RatatuiBuffer::empty(RatatuiRect::new(0, 0, width, height));
        for y in 0..height {
            for x in 0..width {
                let Some(cell) = grid.cell(x, y) else {
                    continue;
                };
                let Some(target) = buffer.cell_mut((x, y)) else {
                    continue;
                };
                if cell.continuation {
                    target.set_symbol(" ");
                    target.set_diff_option(ratatui::buffer::CellDiffOption::Skip);
                    continue;
                }
                let symbol = if cell.grapheme.is_empty() {
                    " "
                } else {
                    cell.grapheme.as_str()
                };
                target.set_symbol(symbol);
                target.set_style(ratatui_style(cell.style));
            }
        }
        self.terminal.draw(&buffer).map_err(TuiError::Terminal)?;
        if self.last_cursor != cursor {
            self.terminal
                .set_cursor(cursor)
                .map_err(TuiError::Terminal)?;
            self.last_cursor = cursor;
        }
        Ok(())
    }

    fn text_style(&self) -> CellStyle {
        self.token_style(&mdctrl_protocol::domain::view::tokens::TEXT)
    }

    fn token_style(&self, token: &mdctrl_protocol::ids::StyleToken) -> CellStyle {
        let resolved = self.theme.resolve_token(token);
        self.theme.reduce_style(
            resolved.style,
            self.caps.color_depth,
            self.color,
            self.no_color,
        )
    }

    fn document_title(&self) -> String {
        match self.state.path.as_ref() {
            Some(path) => format!(" {} ", truncate_to_width(path.as_ref(), 60, "…")),
            None => " Document ".to_owned(),
        }
    }

    fn draw_tree_content(
        &self,
        grid: &mut CellGrid,
        inner: Rect,
        body: CellStyle,
        accent: CellStyle,
    ) {
        if inner.is_empty() {
            return;
        }
        if self.state.documents.is_empty() {
            let _ = grid.put_text(
                inner.x,
                inner.y,
                "No documents yet",
                body,
                usize::from(inner.width),
            );
            return;
        }
        let start = self
            .state
            .scroll_offset
            .min(self.state.documents.len().saturating_sub(1));
        for (row, summary) in self
            .state
            .documents
            .iter()
            .skip(start)
            .take(usize::from(inner.height))
            .enumerate()
        {
            let y = inner.y + u16::try_from(row).unwrap_or(0);
            let path = if summary.path.as_ref().is_empty() {
                "(document)"
            } else {
                summary.path.as_ref()
            };
            let label = truncate_to_width(path, usize::from(inner.width), "…");
            let selected = start + row == self.state.scroll_offset;
            let style = if selected { focused(accent) } else { body };
            let _ = grid.put_text(inner.x, y, &label, style, usize::from(inner.width));
        }
    }

    fn draw_document_content(
        &mut self,
        grid: &mut CellGrid,
        rect: Rect,
        muted: CellStyle,
        _accent: CellStyle,
    ) {
        let inner = rect.inner();
        if inner.is_empty() {
            return;
        }
        let Some(document) = self.state.document.as_ref() else {
            let message = self.state.path.as_ref().map_or_else(
                || "No document open".to_owned(),
                |path| format!("Loading {}…", path.as_ref()),
            );
            let _ = grid.put_text(inner.x, inner.y, &message, muted, usize::from(inner.width));
            return;
        };
        let Some(view) = document.view.as_ref() else {
            let message = if document.pending {
                format!("Loading {}…", document.path.as_ref())
            } else {
                "Document view unavailable".to_owned()
            };
            let _ = grid.put_text(inner.x, inner.y, &message, muted, usize::from(inner.width));
            return;
        };
        let mut input =
            RenderInput::new(view, Rect::new(0, 0, inner.width, inner.height), self.theme);
        input.color_depth = self.caps.color_depth;
        input.color_choice = self.color;
        input.no_color = self.no_color;
        input.selected_link = document.selected_link;
        let (source_grid, _diagnostics) = render_view_with_diagnostics(&input);
        for y in 0..inner.height.min(source_grid.height) {
            for x in 0..inner.width.min(source_grid.width) {
                if let Some(source) = source_grid.cell(x, y).cloned()
                    && let Some(target) = grid.cell_mut(inner.x + x, inner.y + y)
                {
                    *target = source;
                }
            }
        }
        if document.stale {
            let label = " updating ";
            let label_width = u16::try_from(display_width(label)).unwrap_or(0);
            if label_width <= inner.width {
                let x = inner.right().saturating_sub(label_width);
                let _ = grid.put_text(x, inner.y, label, muted, usize::from(inner.width));
            }
        }
    }

    fn draw_context_content(
        &self,
        grid: &mut CellGrid,
        inner: Rect,
        body: CellStyle,
        muted: CellStyle,
    ) {
        if inner.is_empty() {
            return;
        }
        let message = match self.state.context_tab {
            ContextTab::Outline => "Outline is not loaded yet",
            ContextTab::Backlinks => "Backlinks are not loaded yet",
            ContextTab::Metadata => "Metadata is not loaded yet",
        };
        let _ = grid.put_text(inner.x, inner.y, message, muted, usize::from(inner.width));
        if self.state.context_tab == ContextTab::Metadata
            && let Some(path) = &self.state.path
            && inner.height >= 2
        {
            let _ = grid.put_text(
                inner.x,
                inner.y + 1,
                path.as_ref(),
                body,
                usize::from(inner.width),
            );
        }
    }

    fn draw_status(&self, grid: &mut CellGrid, rect: Rect, style: CellStyle) {
        let path = self.state.path.as_ref().map_or_else(
            || "(no document)".to_owned(),
            |path| path.as_ref().to_owned(),
        );
        let line = self
            .state
            .document
            .as_ref()
            .map_or(0, |document| document.scroll.saturating_add(1));
        let total = self
            .state
            .document
            .as_ref()
            .map_or(0, |document| document.total_lines());
        let mode = mode_label(self.state.mode);
        let version = self
            .state
            .document
            .as_ref()
            .and_then(|document| document.view.as_ref())
            .map_or_else(String::new, |view| format!(" v{}", view.version.revision.0));
        let index = index_label(self.state.index_status.as_ref());
        let mut text = format!("{path} {line}/{total} {mode}{version} idx:{index}");
        if !self.state.warnings.is_empty() {
            text.push_str(" [warn]");
        }
        if let Some(message) = self
            .state
            .status_message
            .as_ref()
            .or_else(|| self.state.toasts.last().map(|toast| &toast.message))
        {
            text.push_str(" | ");
            text.push_str(message);
        }
        let fitted = fit_width(&text, usize::from(rect.width));
        let _ = grid.put_text(rect.x, rect.y, &fitted, style, usize::from(rect.width));
    }

    fn draw_overlay(
        &mut self,
        grid: &mut CellGrid,
        rect: Rect,
        body: CellStyle,
        muted: CellStyle,
        accent: CellStyle,
        danger: CellStyle,
    ) -> Option<(u16, u16)> {
        let title = match self.state.mode {
            InputMode::Search(SearchKind::FileName) => " Find ",
            InputMode::Search(SearchKind::FullText) => " Search ",
            InputMode::IndexPanel => " Index ",
            InputMode::Health => " Health ",
            InputMode::Help => " Help ",
            InputMode::Confirm(ConfirmKind::RebuildIndex) => " Confirm rebuild ",
            InputMode::Confirm(ConfirmKind::QuitWithJob) => " Quit with job ",
            InputMode::Panel(pane) => match pane {
                PaneId::FileTree => " Files ",
                PaneId::Document => " Document ",
                PaneId::Context => " Context ",
                PaneId::Status => " Status ",
            },
            InputMode::Normal => " Overlay ",
        };
        draw_box(grid, rect, title, true, accent);
        let inner = rect.inner();
        if inner.is_empty() {
            return None;
        }
        let width = usize::from(inner.width);
        match self.state.mode {
            InputMode::Search(_) => {
                let query = self.state.search_input.text();
                let display = format!("> {}", sanitize(query));
                let _ = grid.put_text(inner.x, inner.y, &display, body, width);
                let mut cursor = None;
                let prefix = &query[..self.state.search_input.cursor().min(query.len())];
                let cursor_x = inner
                    .x
                    .saturating_add(2)
                    .saturating_add(u16::try_from(display_width(&sanitize(prefix))).unwrap_or(0));
                if cursor_x < inner.right() && inner.height > 0 {
                    cursor = Some((cursor_x, inner.y));
                }
                let list_y = inner.y.saturating_add(1);
                if inner.height > 1 {
                    if self.search_loading {
                        let _ = grid.put_text(inner.x, list_y, "Searching…", muted, width);
                    } else if let Some(error) = &self.search_error {
                        let message = format!("{}: {}", error.code, error.message);
                        let _ = grid.put_text(inner.x, list_y, &message, danger, width);
                    } else if self.search_hits.is_empty() && !query.is_empty() {
                        let _ = grid.put_text(inner.x, list_y, "No results", muted, width);
                    } else {
                        for (row, hit) in self
                            .search_hits
                            .iter()
                            .enumerate()
                            .skip(self.state.search_selection)
                            .take(usize::from(inner.height.saturating_sub(1)))
                        {
                            let y = inner.y.saturating_add(1 + u16::try_from(row).unwrap_or(0));
                            if y >= inner.bottom() {
                                break;
                            }
                            let label = match (&hit.title, &hit.snippet) {
                                (_, Some(snippet)) => {
                                    format!("{} — {}", hit.path.as_ref(), snippet)
                                }
                                (Some(title), None) => {
                                    format!("{} ({})", hit.path.as_ref(), title)
                                }
                                (None, None) => hit.path.as_ref().to_owned(),
                            };
                            let selected = row == self.state.search_selection;
                            let style = if selected { focused(accent) } else { body };
                            let label = truncate_to_width(&label, width, "…");
                            let _ = grid.put_text(inner.x, y, &label, style, width);
                        }
                    }
                }
                cursor
            }
            InputMode::Confirm(kind) => {
                let message = match kind {
                    ConfirmKind::RebuildIndex => "Rebuild the search index?",
                    ConfirmKind::QuitWithJob => "Quit and cancel the running index job?",
                };
                let _ = grid.put_text(inner.x, inner.y, message, body, width);
                if inner.height > 1 {
                    let _ = grid.put_text(
                        inner.x,
                        inner.y + 1,
                        "[y/Enter] confirm   [n/Esc] cancel",
                        muted,
                        width,
                    );
                }
                None
            }
            InputMode::Health => {
                let _ = grid.put_text(
                    inner.x,
                    inner.y,
                    "Health checks are not part of MVP1.",
                    body,
                    width,
                );
                None
            }
            InputMode::IndexPanel => {
                let lines = [
                    format!("State: {}", index_label(self.state.index_status.as_ref())),
                    "u  update index".to_owned(),
                    "r  rebuild index (confirm)".to_owned(),
                    "c  cancel this session's manual job".to_owned(),
                    "Esc close".to_owned(),
                ];
                for (row, line) in lines
                    .iter()
                    .skip(self.state.scroll_offset)
                    .take(usize::from(inner.height))
                    .enumerate()
                {
                    let y = inner.y + u16::try_from(row).unwrap_or(0);
                    let _ = grid.put_text(inner.x, y, line, body, width);
                }
                None
            }
            InputMode::Help => {
                let bindings = KeyMap::with_defaults();
                let lines: Vec<String> = bindings
                    .bindings()
                    .iter()
                    .map(|binding| {
                        format!("{:?} {:?}: {:?}", binding.mode, binding.key, binding.action)
                    })
                    .collect();
                for (row, line) in lines
                    .iter()
                    .skip(self.state.scroll_offset)
                    .take(usize::from(inner.height))
                    .enumerate()
                {
                    let y = inner.y + u16::try_from(row).unwrap_or(0);
                    let label = truncate_to_width(line, width, "…");
                    let _ = grid.put_text(inner.x, y, &label, body, width);
                }
                None
            }
            InputMode::Panel(PaneId::FileTree) => {
                self.draw_tree_content(grid, inner, body, accent);
                None
            }
            InputMode::Panel(_) => {
                let _ = grid.put_text(
                    inner.x,
                    inner.y,
                    "Pane content is available in the full layout.",
                    muted,
                    width,
                );
                None
            }
            InputMode::Normal => None,
        }
    }
}

fn ratatui_style(style: CellStyle) -> RatatuiStyle {
    let mut result = RatatuiStyle::default();
    if let Some(fg) = style.fg {
        result = result.fg(ratatui_color(fg));
    }
    if let Some(bg) = style.bg {
        result = result.bg(ratatui_color(bg));
    }
    let mut modifiers = RatatuiModifier::empty();
    modifiers.set(RatatuiModifier::BOLD, style.modifiers.bold);
    modifiers.set(RatatuiModifier::DIM, style.modifiers.dim);
    modifiers.set(RatatuiModifier::ITALIC, style.modifiers.italic);
    modifiers.set(RatatuiModifier::UNDERLINED, style.modifiers.underline);
    modifiers.set(RatatuiModifier::CROSSED_OUT, style.modifiers.strikethrough);
    modifiers.set(RatatuiModifier::REVERSED, style.modifiers.reverse);
    result.add_modifier(modifiers)
}

fn ratatui_color(color: ThemeColor) -> RatatuiColor {
    match color {
        ThemeColor::Default => RatatuiColor::Reset,
        ThemeColor::Indexed(index) => RatatuiColor::Indexed(index),
        ThemeColor::Rgb(r, g, b) => RatatuiColor::Rgb(r, g, b),
    }
}

fn focused(style: CellStyle) -> CellStyle {
    style.with_modifiers(Modifiers {
        reverse: true,
        ..Modifiers::NONE
    })
}

fn mode_label(mode: InputMode) -> &'static str {
    match mode {
        InputMode::Normal => "normal",
        InputMode::Search(SearchKind::FileName) => "find",
        InputMode::Search(SearchKind::FullText) => "search",
        InputMode::Panel(_) => "panel",
        InputMode::IndexPanel => "index",
        InputMode::Health => "health",
        InputMode::Help => "help",
        InputMode::Confirm(_) => "confirm",
    }
}

fn index_label(status: Option<&mdctrl_protocol::domain::index::IndexStatus>) -> &'static str {
    match status.map(|status| status.state) {
        Some(IndexState::Missing) => "missing",
        Some(IndexState::Ready) => "ready",
        Some(IndexState::Stale) => "stale",
        Some(IndexState::Error) => "error",
        None => "unknown",
    }
}

fn centered_overlay(size: (u16, u16)) -> Rect {
    let width = size.0.clamp(1, 64);
    let height = size.1.clamp(1, 18);
    let x = (size.0 - width) / 2;
    let y = (size.1 - height) / 2;
    Rect::new(x, y, width, height)
}

fn draw_box(grid: &mut CellGrid, rect: Rect, title: &str, active: bool, muted: CellStyle) {
    if rect.is_empty() {
        return;
    }
    let style = if active { focused(muted) } else { muted };
    let x0 = rect.x;
    let y0 = rect.y;
    let x1 = rect.right().saturating_sub(1);
    let y1 = rect.bottom().saturating_sub(1);
    if rect.height == 1 {
        for x in x0..=x1 {
            let glyph = if x == x0 {
                "┌"
            } else if x == x1 {
                "┐"
            } else {
                "─"
            };
            let _ = grid.set_cell(x, y0, glyph, style);
        }
        return;
    }
    for x in x0..=x1 {
        let left = if x == x0 {
            "┌"
        } else if x == x1 {
            "┐"
        } else {
            "─"
        };
        let right = if x == x0 {
            "└"
        } else if x == x1 {
            "┘"
        } else {
            "─"
        };
        let _ = grid.set_cell(x, y0, left, style);
        let _ = grid.set_cell(x, y1, right, style);
    }
    if rect.width >= 2 {
        for y in y0 + 1..y1 {
            let _ = grid.set_cell(x0, y, "│", style);
            let _ = grid.set_cell(x1, y, "│", style);
        }
    } else {
        for y in y0 + 1..y1 {
            let _ = grid.set_cell(x0, y, "│", style);
        }
    }
    if rect.width >= 4 && rect.height >= 2 {
        let label = fit_width(title, usize::from(rect.width - 2));
        grid.put_text(
            x0 + 1,
            y0,
            label.trim_end(),
            style,
            usize::from(rect.width - 2),
        );
    }
}
