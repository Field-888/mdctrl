//! Synchronous event loop, protocol message handling and frame composition.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use crossterm::event::Event;
use mdctrl_protocol::domain::common::{HistoryState, LinkKind};
use mdctrl_protocol::domain::document::{
    self, DocumentBacklinks, DocumentListReply, DocumentListRequest, DocumentMetadata,
    DocumentOutline, DocumentSummary, DocumentViewRequest,
};
use mdctrl_protocol::domain::history::warnings::LAGGED as HISTORY_LAGGED;
use mdctrl_protocol::domain::index::{
    self, IndexRebuildPrimitive, IndexState, IndexUpdatePrimitive,
};
use mdctrl_protocol::domain::search::{
    SearchFindReply, SearchFindRequest, SearchQueryReply, SearchQueryRequest, SearchSnippet,
};
use mdctrl_protocol::domain::view::View;
use mdctrl_protocol::domain::workspace;
use mdctrl_protocol::runtime::{JobInfo, JobState, ThemeMode};
use mdctrl_protocol::{
    AnchorId, DocumentPath, DocumentVersion, ErrorInfo, EventScope, EventTopic, JobId, PageRequest,
    Primitive, RequestId, SourceSpan, SubscriptionId, Timestamp, ViewGeneration, Viewport, Warning,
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
    CellGrid, RenderHighlight, RenderInput, display_width, fit_width, render_view_with_diagnostics,
    sanitize, truncate_to_width,
};
use crate::state::jump::{JumpCheck, JumpObservation, JumpVerdict, MetadataJumpInfo};
use crate::state::search::SEARCH_PAGE_SIZE;
use crate::state::{ContextTab, DirtyFlags, DocumentViewState, Location, PaneId, ViewSession};
use crate::terminal::{TerminalCapabilities, TerminalIo};
use crate::theme::{
    CellStyle, ColorChoice, Modifiers, Theme, ThemeColor, ThemeName, no_color_from_env,
};

const MAX_MESSAGES_PER_FRAME: usize = 32;
const FRAME_BUDGET: Duration = Duration::from_millis(16);
const SEARCH_DEBOUNCE: Duration = Duration::from_millis(150);
const TOAST_LIFETIME: Duration = Duration::from_secs(3);
const FILES_LIMIT: u32 = 100;
const BACKLINKS_LIMIT: u32 = 50;
const MAX_TREE_DOCUMENTS: usize = 50_000;
const MAX_TREE_RESTARTS: u8 = 3;
const INDEX_PANEL_POLL: Duration = Duration::from_millis(500);
const INDEX_IDLE_POLL: Duration = Duration::from_secs(2);
const INDEX_RETRY_DELAY: Duration = Duration::from_secs(1);
const MAX_INDEX_RETRIES: u8 = 5;
const READ_RETRY_DELAY: Duration = Duration::from_millis(200);
const RESIZE_DEBOUNCE: Duration = Duration::from_millis(50);
const HISTORY_LAGGED_POLL: Duration = Duration::from_secs(5);

#[derive(Clone, Debug)]
enum Pending {
    SubscribeSession,
    SubscribeWorkspace,
    SubscribeDocument {
        path: DocumentPath,
    },
    WorkspaceStatus,
    IndexStatus,
    DocumentList {
        load_id: u64,
        offset: u32,
    },
    DocumentView {
        path: DocumentPath,
        generation: ViewGeneration,
        width: u32,
        height: u32,
        start_line: u32,
        latest: bool,
        anchor: Option<AnchorId>,
        version: Option<DocumentVersion>,
        source_span: Option<SourceSpan>,
        attempt: u8,
    },
    DocumentOutline {
        path: DocumentPath,
    },
    DocumentBacklinks {
        path: DocumentPath,
    },
    DocumentMetadata {
        path: DocumentPath,
    },
    Search {
        kind: SearchKind,
        sequence: u64,
        offset: u32,
        attempt: u8,
    },
    JobAccepted {
        rebuild: bool,
        idempotency_key: String,
        attempt: u8,
    },
    SubscribeJob {
        job_id: JobId,
    },
    JobStatus {
        job_id: JobId,
    },
    JobCancel {
        job_id: JobId,
    },
    Other,
}

#[derive(Clone, Debug)]
struct TreeLoad {
    id: u64,
    documents: Vec<DocumentSummary>,
    offset: u32,
    scan_updated_at: Option<Timestamp>,
    restarts: u8,
    scan_complete: bool,
    truncated: bool,
}

#[derive(Clone, Debug)]
struct IndexRetry {
    at: Instant,
    rebuild: bool,
    idempotency_key: String,
    attempt: u8,
}

#[derive(Clone, Debug)]
struct ViewRetry {
    at: Instant,
    latest: bool,
    version: Option<DocumentVersion>,
    source_span: Option<SourceSpan>,
    start_line: u32,
    anchor: Option<AnchorId>,
    attempt: u8,
}

#[derive(Clone, Debug)]
struct SearchRetry {
    at: Instant,
    kind: SearchKind,
    offset: u32,
    attempt: u8,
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

struct EventLoop<'a, B: Backend + ?Sized, Io: TerminalIo + ?Sized> {
    backend: &'a mut B,
    terminal: &'a mut Io,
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
    accepted_jobs: BTreeSet<JobId>,
    finished_jobs: BTreeSet<JobId>,
    job_subscriptions: BTreeMap<JobId, SubscriptionId>,
    index_poll_at: Option<Instant>,
    history_poll_at: Option<Instant>,
    index_retry: Option<IndexRetry>,
    view_retry: Option<ViewRetry>,
    search_retry: Option<SearchRetry>,
    resize_debounce: Option<Instant>,
    idempotency_counter: u64,
    tree_load: Option<TreeLoad>,
    tree_load_counter: u64,
    tree_last_load_started: Option<Instant>,
    tree_retry_at: Option<Instant>,
    document_subscription: Option<(DocumentPath, SubscriptionId)>,
    anchor_to_resolve: Option<(DocumentPath, AnchorId)>,
    anchor_retry_used: bool,
    pending_open_span: Option<(DocumentPath, SourceSpan)>,
    pending_open_start: Option<(DocumentPath, u32)>,
    pending_link_select: Option<i32>,
    view_height_limit: Option<u32>,
    last_cursor: Option<(u16, u16)>,
}

impl<'a, B: Backend + ?Sized, Io: TerminalIo + ?Sized> EventLoop<'a, B, Io> {
    fn new(
        backend: &'a mut B,
        terminal: &'a mut Io,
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
            accepted_jobs: BTreeSet::new(),
            finished_jobs: BTreeSet::new(),
            job_subscriptions: BTreeMap::new(),
            index_poll_at: None,
            history_poll_at: None,
            index_retry: None,
            view_retry: None,
            search_retry: None,
            resize_debounce: None,
            idempotency_counter: 0,
            tree_load: None,
            tree_load_counter: 0,
            tree_last_load_started: None,
            tree_retry_at: None,
            document_subscription: None,
            anchor_to_resolve: None,
            anchor_retry_used: false,
            pending_open_span: None,
            pending_open_start: None,
            pending_link_select: None,
            view_height_limit: None,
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

    fn send_request_result(
        &mut self,
        request: UiRequest,
        pending: Pending,
    ) -> Result<(), BackendError> {
        let id = self.backend.send(request)?;
        self.pending.insert(id, pending);
        Ok(())
    }

    fn send_request(&mut self, request: UiRequest, pending: Pending) -> Option<TuiOutcome> {
        match self.send_request_result(request, pending) {
            Ok(()) => None,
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

    fn overloaded_error() -> ErrorInfo {
        ErrorInfo {
            code: mdctrl_protocol::runtime::errors::OVERLOADED.clone(),
            message: "too many open requests".to_owned(),
            retryable: true,
            details: None,
            hint: None,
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
        self.send_index_status();
        self.start_tree_load();
        if let Some(path) = self.options.initial_path.clone() {
            let _ = self.open_path(path, false);
        }
    }

    fn send_index_status(&mut self) {
        if self
            .pending
            .values()
            .any(|pending| matches!(pending, Pending::IndexStatus))
        {
            return;
        }
        self.state.index.begin_status();
        let _ = self.send_request(UiRequest::IndexStatus, Pending::IndexStatus);
    }

    fn start_tree_load(&mut self) {
        if self.tree_load.is_some() {
            return;
        }
        let now = Instant::now();
        if !self.state.tree.scan_complete
            && let Some(started) = self.tree_last_load_started
            && now.duration_since(started) < Duration::from_secs(1)
        {
            self.tree_retry_at = Some(started + Duration::from_secs(1));
            return;
        }
        self.tree_load_counter = self.tree_load_counter.saturating_add(1);
        let id = self.tree_load_counter;
        self.tree_load = Some(TreeLoad {
            id,
            documents: Vec::new(),
            offset: 0,
            scan_updated_at: None,
            restarts: 0,
            scan_complete: false,
            truncated: false,
        });
        self.tree_last_load_started = Some(now);
        self.tree_retry_at = None;
        self.state.tree.refresh_pending = false;
        self.request_tree_page(id, 0);
    }

    fn request_tree_page(&mut self, load_id: u64, offset: u32) {
        let _ = self.send_request(
            UiRequest::DocumentList {
                request: DocumentListRequest {
                    prefix: None,
                    page: PageRequest {
                        offset,
                        limit: FILES_LIMIT,
                    },
                },
            },
            Pending::DocumentList { load_id, offset },
        );
    }

    fn maybe_refresh_tree(&mut self) {
        if self.tree_load.is_some() {
            return;
        }
        let newer_event = self.state.tree.latest_event.as_ref().is_some_and(|latest| {
            self.state
                .tree
                .scan_updated_at
                .as_ref()
                .is_none_or(|shown| latest > shown)
        });
        if self.state.tree.refresh_pending || newer_event {
            self.start_tree_load();
        } else {
            self.tree_retry_at = None;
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
                let subscription_id = reply.data.as_ref().map(|data| data.subscription_id.clone());
                if let Some(error) = &reply.error {
                    self.state.set_error(error);
                }
                match pending {
                    Some(Pending::SubscribeSession) => {
                        if let Some(id) = subscription_id {
                            self.state.subscriptions.push(id);
                        }
                        self.subscribe_session_done = true;
                        self.maybe_send_snapshots();
                    }
                    Some(Pending::SubscribeWorkspace) => {
                        if let Some(id) = subscription_id {
                            self.state.subscriptions.push(id);
                        }
                        self.subscribe_workspace_done = true;
                        self.maybe_send_snapshots();
                    }
                    Some(Pending::SubscribeDocument { path }) => {
                        let is_current = self.state.path.as_ref() == Some(&path);
                        if is_current && reply.error.is_none() {
                            if let Some(id) = subscription_id.clone() {
                                self.state.subscriptions.push(id.clone());
                                self.document_subscription = Some((path.clone(), id));
                            }
                        } else if let Some(id) = subscription_id {
                            let _ = self.send_request(
                                UiRequest::Unsubscribe {
                                    subscription_id: id,
                                },
                                Pending::Other,
                            );
                        }
                        if is_current {
                            let _ = self.start_document_queries(&path);
                        }
                    }
                    Some(Pending::SubscribeJob { job_id }) => {
                        if self.finished_jobs.contains(&job_id)
                            || !self.accepted_jobs.contains(&job_id)
                        {
                            if let Some(subscription_id) = subscription_id {
                                let _ = self.send_request(
                                    UiRequest::Unsubscribe { subscription_id },
                                    Pending::Other,
                                );
                            }
                        } else {
                            if reply.error.is_none()
                                && let Some(id) = subscription_id
                            {
                                self.state.subscriptions.push(id.clone());
                                self.job_subscriptions.insert(job_id.clone(), id);
                            }
                            let _ = self.send_request(
                                UiRequest::JobStatus {
                                    job_id: job_id.clone(),
                                },
                                Pending::JobStatus { job_id },
                            );
                        }
                    }
                    _ => {
                        if let Some(id) = subscription_id {
                            self.state.subscriptions.push(id);
                        }
                    }
                }
                None
            }
            UiResponse::WorkspaceStatus(reply) => {
                let has_history_lag = reply
                    .warnings
                    .iter()
                    .any(|warning| warning.code == HISTORY_LAGGED);
                let has_error = reply.error.is_some();
                self.apply_reply_metadata(&reply);
                if !has_error {
                    if has_history_lag {
                        self.history_poll_at = Some(Instant::now() + HISTORY_LAGGED_POLL);
                    } else {
                        self.clear_history_lag_warning();
                    }
                } else {
                    self.schedule_history_lag_poll();
                }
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
                if let Some(error) = reply.error {
                    self.state.index.fail_status(error.clone());
                    self.state.set_error(&error);
                    self.index_poll_at = None;
                } else if let Some(status) = reply.data {
                    if matches!(status.state, IndexState::Ready | IndexState::Stale) {
                        self.state.clear_error(&index::errors::UNAVAILABLE);
                    }
                    let has_task = status.task.is_some();
                    let ready =
                        matches!(status.state, IndexState::Ready | IndexState::Stale) && !has_task;
                    self.state.index.apply_status(status);
                    if ready {
                        self.retry_search_if_ready();
                    }
                    self.schedule_index_poll(has_task);
                }
                self.state
                    .dirty
                    .set(DirtyFlags::STATUS | DirtyFlags::OVERLAY);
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
                let request = match pending {
                    Some(Pending::JobAccepted {
                        rebuild,
                        idempotency_key,
                        attempt,
                    }) => Some((rebuild, idempotency_key, attempt)),
                    _ => None,
                };
                if let Some(error) = reply.error {
                    if let Some((rebuild, key, attempt)) = request {
                        self.handle_index_operation_error(error, rebuild, key, attempt);
                    } else {
                        self.state.set_error(&error);
                    }
                } else if let (Some(accepted), Some((rebuild, _, _))) = (reply.data, request) {
                    let job_id = accepted.job_id;
                    let primitive = if rebuild {
                        IndexRebuildPrimitive::descriptor().id.clone()
                    } else {
                        IndexUpdatePrimitive::descriptor().id.clone()
                    };
                    self.accepted_jobs.insert(job_id.clone());
                    self.finished_jobs.remove(&job_id);
                    self.state.index.accepted_job(job_id.clone(), primitive);
                    self.index_retry = None;
                    self.state.set_status(if rebuild {
                        "index rebuild accepted"
                    } else {
                        "index update accepted"
                    });
                    let _ = self.send_request(
                        UiRequest::Subscribe {
                            scopes: vec![EventScope::Job(job_id.clone())],
                            topics: None,
                        },
                        Pending::SubscribeJob { job_id },
                    );
                    self.state
                        .dirty
                        .set(DirtyFlags::STATUS | DirtyFlags::OVERLAY);
                }
                None
            }
            UiResponse::JobInfo(reply) => {
                self.apply_reply_metadata(&reply);
                let job_id = match pending {
                    Some(Pending::JobStatus { job_id } | Pending::JobCancel { job_id }) => {
                        Some(job_id)
                    }
                    _ => None,
                };
                if let Some(error) = reply.error {
                    if let Some(job_id) = &job_id
                        && error.code == mdctrl_protocol::runtime::errors::JOB_NOT_FOUND
                    {
                        self.forget_manual_job(job_id);
                        self.send_index_status();
                    }
                    self.state.index.fail_operation(error.clone());
                    self.state.set_error(&error);
                } else if let Some(info) = reply.data {
                    self.apply_job_info(info);
                }
                self.state
                    .dirty
                    .set(DirtyFlags::STATUS | DirtyFlags::OVERLAY);
                None
            }
            UiResponse::DocumentMetadata(reply) => {
                self.handle_document_metadata(pending, reply);
                None
            }
            UiResponse::DocumentOutline(reply) => {
                self.handle_document_outline(pending, reply);
                None
            }
            UiResponse::DocumentLinks(reply) => {
                self.finish_generic_reply(&reply);
                None
            }
            UiResponse::DocumentBacklinks(reply) => {
                self.handle_document_backlinks(pending, reply);
                None
            }
            UiResponse::Unsubscribed(reply) => {
                if let Some(data) = &reply.data {
                    self.state
                        .subscriptions
                        .retain(|id| id != &data.subscription_id);
                }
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

    fn handle_document_metadata(
        &mut self,
        pending: Option<Pending>,
        reply: BackendReply<DocumentMetadata>,
    ) {
        self.apply_reply_metadata(&reply);
        let Some(Pending::DocumentMetadata { path }) = pending else {
            return;
        };
        if self.state.path.as_ref() != Some(&path) {
            return;
        }
        if let Some(error) = reply.error {
            self.state.set_error(&error);
            self.state.context.metadata.fail(&path, error);
            self.state
                .dirty
                .set(DirtyFlags::CONTEXT | DirtyFlags::STATUS);
            self.refresh_jump_from_document();
            return;
        }
        if let Some(metadata) = reply.data {
            let summary = metadata.summary.clone();
            self.state.context.metadata.apply(&path, metadata);
            if self.state.tree.reconcile_summary(summary) {
                self.state.dirty.set(DirtyFlags::TREE);
            }
            self.state
                .dirty
                .set(DirtyFlags::CONTEXT | DirtyFlags::STATUS);
            self.refresh_jump_from_document();
        }
    }

    /// Checks the jump again after new metadata. While a view is on its way,
    /// the shown one may lie elsewhere in the document and proves nothing.
    fn refresh_jump_from_document(&mut self) {
        let view = self
            .state
            .document
            .as_ref()
            .filter(|document| !document.pending)
            .and_then(|document| document.view.clone());
        if let Some(view) = view {
            self.refresh_jump(&view);
        }
    }

    fn refresh_jump(&mut self, view: &View) {
        if self.state.path.as_ref() != Some(&view.document) {
            return;
        }
        let metadata = {
            let metadata = &self.state.context.metadata;
            if metadata.error.is_some() {
                MetadataJumpInfo {
                    unavailable: true,
                    ..MetadataJumpInfo::default()
                }
            } else {
                MetadataJumpInfo {
                    path: metadata
                        .summary
                        .as_ref()
                        .map(|summary| summary.path.clone()),
                    version: metadata
                        .summary
                        .as_ref()
                        .and_then(|summary| summary.version.clone()),
                    frontmatter_present: metadata
                        .frontmatter
                        .as_ref()
                        .is_some_and(|frontmatter| !frontmatter.is_empty()),
                    unavailable: false,
                }
            }
        };
        let observation = {
            let Some(document) = self.state.document.as_mut() else {
                return;
            };
            let Some(jump) = document.jump.as_mut() else {
                return;
            };
            jump.observe(view, &metadata)
        };
        self.apply_jump_observation(observation);
    }

    fn apply_jump_observation(&mut self, observation: JumpObservation) {
        if observation.metadata_hit {
            if observation.metadata_changed {
                self.state.context_tab = ContextTab::Metadata;
                let narrow = !self.current_layout().shows_inline(PaneId::Context);
                let message = if narrow {
                    "hit may be in metadata; press m to view"
                } else {
                    "hit may be in metadata"
                };
                self.push_toast(message);
                self.state
                    .dirty
                    .set(DirtyFlags::CONTEXT | DirtyFlags::DOCUMENT | DirtyFlags::STATUS);
            }
            return;
        }
        if observation.verdict_changed {
            match observation.verdict {
                JumpVerdict::Match => {}
                JumpVerdict::Mismatch => self.push_toast("position may have changed"),
                JumpVerdict::Unknown => self.push_toast("cannot confirm hit position"),
            }
        }
    }

    fn clear_jump(&mut self) {
        if let Some(document) = self.state.document.as_mut() {
            document.jump = None;
        }
    }

    fn handle_document_outline(
        &mut self,
        pending: Option<Pending>,
        reply: BackendReply<DocumentOutline>,
    ) {
        self.apply_reply_metadata(&reply);
        let Some(Pending::DocumentOutline { path }) = pending else {
            return;
        };
        if self.state.path.as_ref() != Some(&path) {
            return;
        }
        if let Some(error) = reply.error {
            self.state.set_error(&error);
            self.state.context.outline.fail(&path, error);
            if self
                .anchor_to_resolve
                .as_ref()
                .is_some_and(|(pending_path, _)| pending_path == &path)
            {
                self.anchor_to_resolve = None;
                self.anchor_retry_used = false;
                if let Some(document) = self.state.document.as_mut() {
                    document.scroll = 0;
                }
                self.push_toast("anchor not found");
                let _ = self.send_document_view_with(true, None, None, 0, None);
            }
            self.state
                .dirty
                .set(DirtyFlags::CONTEXT | DirtyFlags::STATUS);
            return;
        }
        let Some(outline) = reply.data else {
            return;
        };
        let version = outline.version.clone();
        let anchor = self
            .anchor_to_resolve
            .as_ref()
            .filter(|(pending_path, _)| pending_path == &path)
            .map(|(_, anchor)| anchor.clone());
        self.state.context.outline.apply(&path, outline);
        let resolved = anchor.as_ref().and_then(|anchor| {
            self.state
                .context
                .outline
                .find_anchor(anchor)
                .map(|node| (node.source_span, version.clone(), anchor.clone()))
        });
        self.state.dirty.set(DirtyFlags::CONTEXT);
        if let Some((source_span, version, anchor)) = resolved {
            self.anchor_to_resolve = None;
            if self
                .state
                .document
                .as_ref()
                .is_some_and(|doc| doc.path == path)
            {
                if let Some(document) = self.state.document.as_mut() {
                    document.scroll = 0;
                }
                let _ = self.send_document_view_with(
                    false,
                    Some(version),
                    Some(source_span),
                    0,
                    Some(anchor),
                );
            }
        } else if anchor.is_some() {
            self.anchor_to_resolve = None;
            self.anchor_retry_used = false;
            if let Some(document) = self.state.document.as_mut() {
                document.scroll = 0;
            }
            self.push_toast("anchor not found");
            let _ = self.send_document_view_with(true, None, None, 0, None);
        }
    }

    fn handle_document_backlinks(
        &mut self,
        pending: Option<Pending>,
        reply: BackendReply<DocumentBacklinks>,
    ) {
        self.apply_reply_metadata(&reply);
        let Some(Pending::DocumentBacklinks { path }) = pending else {
            return;
        };
        if self.state.path.as_ref() != Some(&path) {
            return;
        }
        if let Some(error) = reply.error {
            // The backlinks request runs in the background, so its index error
            // stays in the context panel and does not replace the status line.
            if error.code != index::errors::UNAVAILABLE {
                self.state.set_error(&error);
            }
            self.state.context.backlinks.fail(&path, error);
            self.state
                .dirty
                .set(DirtyFlags::CONTEXT | DirtyFlags::STATUS);
            return;
        }
        if let Some(data) = reply.data {
            self.state.context.backlinks.apply(&path, data);
            self.state
                .dirty
                .set(DirtyFlags::CONTEXT | DirtyFlags::STATUS);
        }
    }

    fn history_lag_active(&self) -> bool {
        self.state
            .warnings
            .iter()
            .any(|warning| warning.code == HISTORY_LAGGED)
    }

    fn schedule_history_lag_poll(&mut self) {
        if self.history_lag_active()
            && self.history_poll_at.is_none()
            && !self
                .pending
                .values()
                .any(|pending| matches!(pending, Pending::WorkspaceStatus))
        {
            self.history_poll_at = Some(Instant::now() + HISTORY_LAGGED_POLL);
        }
    }

    fn clear_history_lag_warning(&mut self) {
        let had_warning = self.history_lag_active();
        self.state
            .warnings
            .retain(|warning| warning.code != HISTORY_LAGGED);
        self.history_poll_at = None;
        if had_warning {
            self.state.dirty.set(DirtyFlags::STATUS);
        }
    }

    fn store_warnings(&mut self, warnings: &[Warning]) {
        let mut toast: Option<Warning> = None;
        let mut has_history_lag = false;
        for warning in warnings {
            if warning.code == HISTORY_LAGGED {
                let was_active = self.history_lag_active();
                self.state
                    .warnings
                    .retain(|existing| existing.code != HISTORY_LAGGED);
                self.state.warnings.push(warning.clone());
                if !was_active {
                    toast.get_or_insert_with(|| warning.clone());
                }
                has_history_lag = true;
            } else if !self
                .state
                .warnings
                .iter()
                .any(|existing| existing.code == warning.code)
            {
                if self.state.warnings.len() < 64 {
                    self.state.warnings.push(warning.clone());
                }
                if toast.is_none() {
                    toast = Some(warning.clone());
                }
            }
        }
        if has_history_lag {
            self.schedule_history_lag_poll();
        }
        if let Some(warning) = toast {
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
        let Some(Pending::DocumentList { load_id, offset }) = pending else {
            return;
        };
        if self
            .tree_load
            .as_ref()
            .is_none_or(|load| load.id != load_id)
        {
            return;
        }
        if let Some(error) = reply.error {
            self.tree_load = None;
            let internal = error.code == mdctrl_protocol::runtime::errors::INTERNAL;
            if internal {
                self.state.tree.refresh_pending = false;
                self.tree_retry_at = None;
                if self.state.tree.roots.is_empty() {
                    self.state.tree.roots.clear();
                }
                self.state.set_status("document list version is exhausted");
            } else {
                self.state.set_error(&error);
            }
            self.state.tree.error = Some(error);
            self.state.dirty.set(DirtyFlags::TREE | DirtyFlags::STATUS);
            return;
        }
        let Some(data) = reply.data else {
            self.tree_load = None;
            let error = internal_error("document list reply has no data");
            self.state.set_error(&error);
            self.state.tree.error = Some(error);
            self.state.dirty.set(DirtyFlags::TREE | DirtyFlags::STATUS);
            return;
        };
        let mut load = match self.tree_load.take() {
            Some(load) => load,
            None => return,
        };
        if load
            .scan_updated_at
            .as_ref()
            .is_some_and(|version| version != &data.scan_updated_at)
        {
            load.restarts = load.restarts.saturating_add(1);
            if load.restarts > MAX_TREE_RESTARTS {
                if self.state.tree.roots.is_empty() {
                    self.state.tree.replace_documents(&load.documents);
                }
                self.state.tree.scan_updated_at = load.scan_updated_at;
                self.state.tree.scan_complete = load.scan_complete;
                self.state.tree.refresh_pending = true;
                self.tree_retry_at = Some(Instant::now() + Duration::from_secs(1));
                self.state
                    .set_status("document list is still changing; retrying");
                self.state.dirty.set(DirtyFlags::TREE | DirtyFlags::STATUS);
                return;
            }
            load.documents.clear();
            load.offset = 0;
            load.scan_updated_at = Some(data.scan_updated_at.clone());
            self.tree_load = Some(load);
            self.state.dirty.set(DirtyFlags::TREE);
            self.request_tree_page(load_id, 0);
            return;
        }
        if load.scan_updated_at.is_none() {
            load.scan_updated_at = Some(data.scan_updated_at.clone());
        }
        let received_len = data.documents.len();
        load.documents.extend(data.documents);
        load.scan_complete = data.scan_complete;
        if load.documents.len() > MAX_TREE_DOCUMENTS {
            load.documents.truncate(MAX_TREE_DOCUMENTS);
            load.truncated = true;
        }
        let next_offset = offset.saturating_add(u32::try_from(received_len).unwrap_or(u32::MAX));
        let has_more = data.page.truncated
            && !load.truncated
            && received_len > 0
            && load.documents.len() < MAX_TREE_DOCUMENTS;
        if has_more {
            load.offset = next_offset;
            if self.state.tree.roots.is_empty() {
                self.state.tree.replace_documents(&load.documents);
            }
            self.tree_load = Some(load);
            self.state.dirty.set(DirtyFlags::TREE | DirtyFlags::STATUS);
            self.request_tree_page(load_id, next_offset);
            return;
        }
        let documents = load.documents;
        let unclear = self
            .state
            .path
            .clone()
            .filter(|path| self.state.tree.has_state_conflict(path, &documents));
        self.state.tree.replace_documents(&documents);
        if let Some(path) = unclear {
            // The list is shown until the reply tells the state. That starts no further load.
            self.request_metadata(&path);
        }
        self.state.tree.scan_updated_at = load.scan_updated_at;
        self.state.tree.scan_complete = load.scan_complete;
        self.state.tree.truncated = load.truncated;
        self.state.tree.error = None;
        self.state.tree.refresh_pending = false;
        self.state.dirty.set(DirtyFlags::TREE | DirtyFlags::STATUS);
        self.maybe_refresh_tree();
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
            anchor,
            version,
            source_span,
            attempt,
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
            if attempt == 0
                && matches!(
                    error.code.as_ref(),
                    "runtime.timeout" | "runtime.overloaded"
                )
            {
                if let Some(document) = self.state.document.as_mut() {
                    document.pending = false;
                    document.stale = false;
                }
                self.view_retry = Some(ViewRetry {
                    at: Instant::now() + READ_RETRY_DELAY,
                    latest,
                    version,
                    source_span,
                    start_line,
                    anchor,
                    attempt: 1,
                });
                self.state
                    .set_status(format!("{}: retrying document view", error.code));
                return;
            }
            if error.code == mdctrl_protocol::base::error::LIMIT_EXCEEDED {
                if height > 1 {
                    self.view_height_limit = Some((height / 2).max(1));
                    let _ = self.send_document_view_with(
                        latest,
                        version,
                        source_span,
                        start_line,
                        anchor,
                    );
                } else {
                    self.state.set_error(&error);
                    if let Some(document) = self.state.document.as_mut() {
                        document.pending = false;
                    }
                }
                return;
            }
            if error.code == document::errors::VERSION_MISMATCH && !latest {
                if let Some(anchor) = anchor {
                    if !self.anchor_retry_used {
                        self.anchor_retry_used = true;
                        self.anchor_to_resolve = Some((path.clone(), anchor));
                        self.request_outline(&path);
                        return;
                    }
                    self.anchor_retry_used = false;
                    self.anchor_to_resolve = None;
                    if let Some(document) = self.state.document.as_mut() {
                        document.scroll = 0;
                    }
                    self.push_toast("anchor not found");
                    let _ = self.send_document_view_with(true, None, None, 0, None);
                    return;
                }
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
                let _ =
                    self.send_document_view_with(latest, version, source_span, start_line, anchor);
            }
            return;
        }
        let jump_view = self
            .state
            .document
            .as_ref()
            .is_some_and(|document| document.jump.is_some())
            .then(|| view.clone());
        let pending_link = self.pending_link_select;
        let mut accepted = false;
        if let Some(document) = self.state.document.as_mut()
            && document.path == path
            && document.requested_generation == expected_generation
        {
            document.pending = false;
            document.stale = false;
            document.selected_link = pending_link.and_then(|direction| {
                let count = crate::links::link_groups(&view).len();
                (count > 0).then(|| if direction >= 0 { 0 } else { count - 1 })
            });
            let version_changed = document
                .view
                .as_ref()
                .is_some_and(|current| current.version != view.version);
            if version_changed {
                document.cache.clear();
            }
            let cached = view.clone();
            document.view = Some(view);
            document.cache_view(cached);
            if document.scroll == start_line {
                document.scroll = document
                    .view
                    .as_ref()
                    .map_or(0, |view| view.viewport.start_line);
            }
            accepted = true;
        }
        if !accepted {
            return;
        }
        if pending_link.is_some() {
            self.pending_link_select = None;
            self.state.clear_messages();
        }
        if let Some(view) = jump_view {
            self.refresh_jump(&view);
        }
        if anchor.is_some() {
            self.anchor_retry_used = false;
            self.anchor_to_resolve = None;
        }
        let desired_scroll = self
            .state
            .document
            .as_ref()
            .map_or(0, |document| document.scroll);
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
        let Some(Pending::Search {
            kind,
            sequence,
            offset,
            attempt,
        }) = pending
        else {
            return;
        };
        if kind != SearchKind::FullText || sequence != self.search_sequence {
            return;
        }
        self.apply_reply_metadata(&reply);
        if self
            .state
            .search
            .as_ref()
            .is_none_or(|session| session.kind != SearchKind::FullText)
        {
            return;
        }
        if let Some(error) = reply.error {
            self.apply_search_failure(kind, offset, attempt, error);
        } else if let Some(data) = reply.data {
            if let Some(session) = self.state.search.as_mut() {
                session.apply_query(data, offset);
            }
            self.search_retry = None;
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
        let Some(Pending::Search {
            kind,
            sequence,
            offset,
            attempt,
        }) = pending
        else {
            return;
        };
        if kind != SearchKind::FileName || sequence != self.search_sequence {
            return;
        }
        self.apply_reply_metadata(&reply);
        if self
            .state
            .search
            .as_ref()
            .is_none_or(|session| session.kind != SearchKind::FileName)
        {
            return;
        }
        if let Some(error) = reply.error {
            self.apply_search_failure(kind, offset, attempt, error);
        } else if let Some(data) = reply.data {
            if let Some(session) = self.state.search.as_mut() {
                session.apply_find(data, offset);
            }
            self.search_retry = None;
        }
        self.state
            .dirty
            .set(DirtyFlags::OVERLAY | DirtyFlags::STATUS);
    }

    fn apply_search_failure(
        &mut self,
        kind: SearchKind,
        offset: u32,
        attempt: u8,
        error: ErrorInfo,
    ) {
        let transient = matches!(
            error.code.as_ref(),
            "runtime.timeout" | "runtime.overloaded"
        );
        let mut retry = None;
        if let Some(session) = self.state.search.as_mut() {
            let limit_reduced = error.code == mdctrl_protocol::base::error::LIMIT_EXCEEDED
                && session.reduce_page_limit();
            session.fail(error.clone());
            if limit_reduced {
                session.offset = 0;
                retry = Some((0u32, 0u8));
            } else if transient && attempt == 0 {
                retry = Some((offset, 1u8));
            }
        }
        if let Some((offset, attempt)) = retry {
            self.search_retry = Some(SearchRetry {
                at: Instant::now() + READ_RETRY_DELAY,
                kind,
                offset,
                attempt,
            });
            self.state
                .set_status(format!("{}: retrying search", error.code));
        } else {
            self.search_retry = None;
        }
    }

    fn cancel_pending_search(&mut self) {
        self.search_retry = None;
        self.search_sequence = self.search_sequence.saturating_add(1);
        let ids: Vec<RequestId> = self
            .pending
            .iter()
            .filter(|(_, pending)| matches!(pending, Pending::Search { .. }))
            .map(|(id, _)| id.clone())
            .collect();
        for id in ids {
            self.pending.remove(&id);
            let _ = self.backend.cancel(id);
        }
    }

    fn retry_search_if_ready(&mut self) {
        let InputMode::Search(kind) = self.state.mode else {
            return;
        };
        if self.state.search_input.text().is_empty() || self.search_deadline.is_some() {
            return;
        }
        if !self
            .state
            .search
            .as_ref()
            .is_some_and(|session| session.kind == kind && session.retry_on_index)
        {
            return;
        }
        if let Some(session) = self.state.search.as_mut() {
            session.retry_on_index = false;
        }
        self.send_search_request(kind, 0);
    }

    fn requery_search_on_index_change(&mut self) {
        let InputMode::Search(kind) = self.state.mode else {
            return;
        };
        if self.state.search_input.text().is_empty() || self.search_deadline.is_some() {
            return;
        }
        if let Some(session) = self.state.search.as_mut()
            && session.kind == kind
        {
            session.mark_stale();
        }
        self.send_search_request(kind, 0);
    }

    fn apply_job_info(&mut self, info: JobInfo) {
        let job_id = info.job_id.clone();
        if self.finished_jobs.contains(&job_id) {
            return;
        }
        if !self.accepted_jobs.contains(&job_id)
            && !self.state.index.manual_jobs.contains_key(&job_id)
        {
            return;
        }
        let terminal_state = info.state;
        let terminal = self.state.index.apply_job(info);
        if terminal {
            self.finished_jobs.insert(job_id.clone());
            self.accepted_jobs.remove(&job_id);
            if let Some(subscription_id) = self.job_subscriptions.remove(&job_id) {
                self.state.subscriptions.retain(|id| id != &subscription_id);
                let _ =
                    self.send_request(UiRequest::Unsubscribe { subscription_id }, Pending::Other);
            }
            let message = match terminal_state {
                JobState::Succeeded => "index job completed",
                JobState::Failed => "index job failed",
                JobState::Cancelled => "index job cancelled",
                JobState::Queued | JobState::Running | JobState::Cancelling => "index job updated",
            };
            self.state.set_status(message);
            if terminal_state == JobState::Succeeded {
                if let Some(session) = self.state.search.as_mut() {
                    session.mark_stale();
                }
                self.requery_search_on_index_change();
                self.state.context.backlinks.mark_stale();
                if let Some(path) = self.state.path.clone() {
                    self.request_backlinks(&path);
                }
            } else if terminal_state == JobState::Failed
                && let Some(session) = self.state.search.as_mut()
            {
                session.mark_stale();
            }
            self.send_index_status();
        }
        self.state
            .dirty
            .set(DirtyFlags::STATUS | DirtyFlags::OVERLAY);
    }

    fn forget_manual_job(&mut self, job_id: &JobId) {
        self.state.index.remove_job(job_id);
        self.accepted_jobs.remove(job_id);
        self.finished_jobs.insert(job_id.clone());
        if let Some(subscription_id) = self.job_subscriptions.remove(job_id) {
            self.state.subscriptions.retain(|id| id != &subscription_id);
            let _ = self.send_request(UiRequest::Unsubscribe { subscription_id }, Pending::Other);
        }
    }

    fn handle_index_operation_error(
        &mut self,
        error: ErrorInfo,
        rebuild: bool,
        idempotency_key: String,
        attempt: u8,
    ) {
        if error.code == mdctrl_protocol::runtime::errors::REQUEST_IN_PROGRESS
            && attempt < MAX_INDEX_RETRIES
        {
            self.index_retry = Some(IndexRetry {
                at: Instant::now() + INDEX_RETRY_DELAY,
                rebuild,
                idempotency_key,
                attempt: attempt.saturating_add(1),
            });
            self.state.set_status("index request in progress; retrying");
            self.state
                .dirty
                .set(DirtyFlags::STATUS | DirtyFlags::OVERLAY);
            return;
        }
        self.index_retry = None;
        self.state.index.fail_operation(error.clone());
        self.state.set_error(&error);
        if error.code == index::errors::BUSY {
            self.send_index_status();
        }
        self.state
            .dirty
            .set(DirtyFlags::STATUS | DirtyFlags::OVERLAY);
    }

    fn send_index_operation(&mut self, rebuild: bool) -> Option<TuiOutcome> {
        if self.state.index.has_running_manual_job() || !self.accepted_jobs.is_empty() {
            self.state.set_status("index task already running");
            self.state
                .dirty
                .set(DirtyFlags::STATUS | DirtyFlags::OVERLAY);
            return None;
        }
        self.index_retry = None;
        let key = self.next_idempotency_key(if rebuild { "rebuild" } else { "update" });
        self.send_index_operation_with_key(rebuild, key, 0)
    }

    fn send_index_operation_with_key(
        &mut self,
        rebuild: bool,
        idempotency_key: String,
        attempt: u8,
    ) -> Option<TuiOutcome> {
        let request = if rebuild {
            UiRequest::IndexRebuild {
                idempotency_key: idempotency_key.clone(),
            }
        } else {
            UiRequest::IndexUpdate {
                paths: None,
                idempotency_key: idempotency_key.clone(),
            }
        };
        let pending = Pending::JobAccepted {
            rebuild,
            idempotency_key: idempotency_key.clone(),
            attempt,
        };
        match self.backend.send(request) {
            Ok(id) => {
                self.pending.insert(id, pending);
                self.state.set_status(if rebuild {
                    "index rebuild requested"
                } else {
                    "index update requested"
                });
                self.state
                    .dirty
                    .set(DirtyFlags::STATUS | DirtyFlags::OVERLAY);
                None
            }
            Err(BackendError::Disconnected | BackendError::InvalidState) => {
                Some(TuiOutcome::ServerClosed)
            }
            Err(BackendError::Protocol(error))
                if error.code == mdctrl_protocol::runtime::errors::TIMEOUT && attempt == 0 =>
            {
                self.send_index_operation_with_key(rebuild, idempotency_key, 1)
            }
            Err(BackendError::Protocol(error)) => {
                self.state.index.fail_operation(error.clone());
                self.state.set_error(&error);
                self.state
                    .dirty
                    .set(DirtyFlags::STATUS | DirtyFlags::OVERLAY);
                None
            }
            Err(BackendError::Busy) => {
                self.state.set_status("server busy; retry shortly");
                self.state
                    .dirty
                    .set(DirtyFlags::STATUS | DirtyFlags::OVERLAY);
                None
            }
        }
    }

    fn schedule_index_poll(&mut self, has_task: bool) {
        if has_task {
            let interval = if matches!(self.state.mode, InputMode::IndexPanel) {
                INDEX_PANEL_POLL
            } else {
                INDEX_IDLE_POLL
            };
            self.index_poll_at = Some(Instant::now() + interval);
        } else {
            self.index_poll_at = None;
        }
    }

    fn handle_event(&mut self, event: BackendEvent) -> Option<TuiOutcome> {
        match event {
            BackendEvent::DocumentChanged(changed) => {
                let matches_current = self
                    .state
                    .path
                    .as_ref()
                    .is_some_and(|path| path == &changed.path);
                let tree_changed = self.state.tree.update_document_state(
                    &changed.path,
                    changed.state,
                    changed.version.as_ref(),
                );
                if tree_changed {
                    self.state.dirty.set(DirtyFlags::TREE);
                }
                if matches_current {
                    if let Some(document) = self.state.document.as_mut() {
                        document.stale = true;
                        document.selected_link = None;
                    }
                    let path = changed.path.clone();
                    self.request_outline(&path);
                    self.request_backlinks(&path);
                    self.request_metadata(&path);
                    let _ = self.send_document_view(true);
                    if changed.history_state == HistoryState::Lagged {
                        self.store_warnings(&[Warning {
                            code: HISTORY_LAGGED,
                            message: "some changes are not recorded in the history yet".to_owned(),
                            details: None,
                        }]);
                    }
                    self.state
                        .dirty
                        .set(DirtyFlags::DOCUMENT | DirtyFlags::STATUS | DirtyFlags::CONTEXT);
                }
            }
            BackendEvent::WorkspaceScanUpdated(updated) => {
                if self
                    .state
                    .tree
                    .latest_event
                    .as_ref()
                    .is_none_or(|current| updated.updated_at > *current)
                {
                    self.state.tree.latest_event = Some(updated.updated_at.clone());
                }
                self.state.tree.scan_complete = updated.complete;
                let needs_reload = self
                    .state
                    .tree
                    .scan_updated_at
                    .as_ref()
                    .is_none_or(|current| updated.updated_at > *current);
                if needs_reload {
                    self.state.tree.refresh_pending = true;
                    self.maybe_refresh_tree();
                }
                self.send_index_status();
                self.state.dirty.set(DirtyFlags::TREE | DirtyFlags::STATUS);
            }
            BackendEvent::WorkspaceConfigChanged(_) => {
                if !self
                    .pending
                    .values()
                    .any(|pending| matches!(pending, Pending::WorkspaceStatus))
                {
                    let _ = self.send_request(UiRequest::WorkspaceStatus, Pending::WorkspaceStatus);
                }
                self.state.dirty.set(DirtyFlags::STATUS);
            }
            BackendEvent::IndexUpdated(_) => {
                self.send_index_status();
                self.clear_jump();
                self.state.context.backlinks.mark_stale();
                if let Some(path) = self.state.path.clone() {
                    self.request_backlinks(&path);
                }
                if let Some(session) = self.state.search.as_mut() {
                    session.invalidate_after_index_update();
                }
                self.requery_search_on_index_change();
                self.state
                    .dirty
                    .set(DirtyFlags::CONTEXT | DirtyFlags::STATUS | DirtyFlags::OVERLAY);
            }
            BackendEvent::IndexFailed(failed) => {
                self.state.set_error(&failed.error);
                self.state.index.fail_operation(failed.error.clone());
                self.state.context.backlinks.mark_stale();
                if let Some(session) = self.state.search.as_mut() {
                    session.mark_stale();
                }
                self.send_index_status();
                if let Some(path) = self.state.path.clone() {
                    self.request_backlinks(&path);
                }
                self.state
                    .dirty
                    .set(DirtyFlags::CONTEXT | DirtyFlags::STATUS | DirtyFlags::OVERLAY);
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
                let manual_ids: Vec<JobId> = self
                    .state
                    .index
                    .manual_jobs
                    .values()
                    .filter(|job| !job.state.is_terminal())
                    .map(|job| job.job_id.clone())
                    .collect();
                for job_id in manual_ids {
                    let _ = self.send_request(
                        UiRequest::JobStatus {
                            job_id: job_id.clone(),
                        },
                        Pending::JobStatus { job_id },
                    );
                }
                let _ = self.send_request(UiRequest::WorkspaceStatus, Pending::WorkspaceStatus);
                self.send_index_status();
                self.state.tree.refresh_pending = true;
                self.maybe_refresh_tree();
                let refresh_document = scopes.iter().any(|scope| match scope {
                    EventScope::Document(path) => self
                        .state
                        .path
                        .as_ref()
                        .is_some_and(|current| current == path),
                    _ => true,
                });
                if refresh_document && let Some(path) = self.state.path.clone() {
                    self.request_outline(&path);
                    self.request_backlinks(&path);
                    self.request_metadata(&path);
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
                let was_index_panel = matches!(self.state.mode, InputMode::IndexPanel);
                self.state.close_overlay();
                if was_index_panel {
                    self.schedule_index_poll(self.state.index.active_task().is_some());
                }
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
                            if let Some(outcome) = self.send_index_operation(true) {
                                return Ok(Some(outcome));
                            }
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
                let target = if pane == PaneId::Document {
                    self.state.focus
                } else {
                    pane
                };
                match target {
                    PaneId::Document => self.scroll_document(delta),
                    PaneId::FileTree => {
                        let len = self.state.tree.visible_rows().len();
                        let current = i64::try_from(self.state.tree_scroll).unwrap_or(0);
                        let next = (current + i64::from(delta)).max(0) as usize;
                        self.state.tree_scroll = next.min(len.saturating_sub(1));
                    }
                    PaneId::Context => {
                        let current = i64::try_from(self.state.context_scroll).unwrap_or(0);
                        self.state.context_scroll = (current + i64::from(delta)).max(0) as usize;
                    }
                    PaneId::Status => {}
                }
                self.state.dirty.set(DirtyFlags::TREE | DirtyFlags::CONTEXT);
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
                        if let Some(session) = self.state.search.as_mut() {
                            session.move_selection(delta);
                        }
                        self.state.dirty.set(DirtyFlags::OVERLAY);
                    }
                    _ => match self.state.focus {
                        PaneId::Document => {
                            if delta.abs() >= 1_000_000 {
                                self.scroll_document_edge(delta > 0);
                            } else {
                                self.scroll_document(delta);
                            }
                        }
                        PaneId::FileTree => {
                            if delta.abs() >= 1_000_000 {
                                self.state.tree.select_edge(delta > 0);
                            } else {
                                self.state.tree.select_delta(delta);
                            }
                            self.state.dirty.set(DirtyFlags::TREE);
                        }
                        PaneId::Context => {
                            match self.state.context_tab {
                                ContextTab::Outline => {
                                    self.state.context.outline.select_delta(delta)
                                }
                                ContextTab::Backlinks => {
                                    self.state.context.backlinks.select_delta(delta)
                                }
                                ContextTab::Metadata => {
                                    let current =
                                        i64::try_from(self.state.context_scroll).unwrap_or(0);
                                    self.state.context_scroll =
                                        (current + i64::from(delta)).max(0) as usize;
                                }
                            }
                            self.state.dirty.set(DirtyFlags::CONTEXT);
                        }
                        PaneId::Status => {}
                    },
                }
                Ok(None)
            }
            Action::ExpandSelected => {
                if self.state.focus == PaneId::FileTree && self.state.tree.expand_selected() {
                    self.state.dirty.set(DirtyFlags::TREE);
                }
                Ok(None)
            }
            Action::CollapseSelected => {
                if self.state.focus == PaneId::FileTree && self.state.tree.collapse_selected() {
                    self.state.dirty.set(DirtyFlags::TREE);
                }
                Ok(None)
            }
            Action::OpenSelected => {
                match self.state.focus {
                    PaneId::FileTree => {
                        if let Some(path) = self.state.tree.selected_document() {
                            self.close_panel();
                            let _ = self.open_path(path, true);
                        } else if self.state.tree.toggle_selected() {
                            self.state.dirty.set(DirtyFlags::TREE);
                        }
                    }
                    PaneId::Context => self.open_context_selection(),
                    PaneId::Document | PaneId::Status => {}
                }
                Ok(None)
            }
            Action::SelectLink { delta } => {
                self.select_link(delta);
                Ok(None)
            }
            Action::ActivateLink => {
                self.activate_selected_link();
                Ok(None)
            }
            Action::StartSearch(kind) => {
                self.cancel_pending_search();
                self.search_deadline = None;
                self.clear_jump();
                self.state.search_input.clear();
                self.state.search = Some(crate::state::SearchSession::new(kind));
                self.state.push_mode(InputMode::Search(kind), None);
                self.state
                    .dirty
                    .set(DirtyFlags::OVERLAY | DirtyFlags::STATUS);
                Ok(None)
            }
            Action::SearchInput(event) => {
                self.state.search_input.apply(&event);
                self.cancel_pending_search();
                self.clear_jump();
                if let Some(session) = self.state.search.as_mut() {
                    session.loading = false;
                    session.error = None;
                    session.selected = 0;
                    session.retry_on_index = false;
                }
                self.search_deadline = Some(Instant::now() + SEARCH_DEBOUNCE);
                self.state.dirty.set(DirtyFlags::OVERLAY);
                Ok(None)
            }
            Action::SearchSelect { delta } => {
                if let Some(session) = self.state.search.as_mut() {
                    session.move_selection(delta);
                }
                self.state.dirty.set(DirtyFlags::OVERLAY);
                Ok(None)
            }
            Action::SearchPage { delta } => {
                self.change_search_page(delta);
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
                self.cancel_pending_search();
                self.state.search = None;
                self.state.close_overlay();
                self.state
                    .dirty
                    .set(DirtyFlags::OVERLAY | DirtyFlags::STATUS);
                Ok(None)
            }
            Action::OpenIndexPanel => {
                self.state.push_mode(InputMode::IndexPanel, None);
                self.send_index_status();
                self.schedule_index_poll(self.state.index.active_task().is_some());
                self.state.dirty.set(DirtyFlags::OVERLAY);
                Ok(None)
            }
            Action::IndexUpdate => {
                let outcome = self.send_index_operation(false);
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
                        Pending::JobCancel {
                            job_id: job.job_id.clone(),
                        },
                    );
                    self.state.set_status("cancelling index job");
                } else {
                    self.state.set_status("no cancellable index job");
                }
                self.state
                    .dirty
                    .set(DirtyFlags::STATUS | DirtyFlags::OVERLAY);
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
        !self.accepted_jobs.is_empty() || self.state.index.has_running_manual_job()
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
        let hit = self
            .state
            .search
            .as_ref()
            .and_then(|session| session.selected_hit().cloned());
        let Some(hit) = hit else {
            self.state.dirty.set(DirtyFlags::OVERLAY);
            return;
        };
        if confirm {
            self.search_deadline = None;
            self.cancel_pending_search();
            self.state.reset_mode();
        }
        let span = hit.jump_span();
        let jump = hit.snippet.as_ref().and_then(|snippet| {
            JumpCheck::snippet(
                SearchSnippet {
                    text: snippet.text.clone(),
                    source_span: snippet.source_span,
                    highlights: snippet.highlights.clone(),
                },
                true,
            )
        });
        let path = hit.path;
        let _ = match span {
            Some(span) => self.open_path_with_jump_history(path, span, jump, confirm),
            None => self.open_path(path, confirm),
        };
        self.state
            .dirty
            .set(DirtyFlags::OVERLAY | DirtyFlags::DOCUMENT | DirtyFlags::STATUS);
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
        self.view_height_limit = None;
        self.pending_link_select = None;
        if let Some(document) = self.state.document.as_mut() {
            document.selected_link = None;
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
        if self
            .state
            .document
            .as_ref()
            .is_some_and(|document| document.view.is_some())
        {
            self.resize_debounce = Some(Instant::now() + RESIZE_DEBOUNCE);
        }
        self.state.dirty.set(DirtyFlags::ALL);
        Ok(())
    }

    fn current_location(&self) -> Option<Location> {
        let path = self.state.path.clone()?;
        let start_line = self
            .state
            .document
            .as_ref()
            .map_or(0, |document| document.scroll);
        Some(Location::new(path, start_line))
    }

    fn open_path(&mut self, path: DocumentPath, push_history: bool) -> Option<TuiOutcome> {
        if push_history
            && self
                .state
                .path
                .as_ref()
                .is_some_and(|current| current != &path)
            && let Some(current) = self.current_location()
        {
            self.state.navigation.record_jump(current);
        }
        self.pending_open_span = None;
        self.pending_open_start = None;
        self.anchor_to_resolve = None;
        self.anchor_retry_used = false;
        self.open_path_without_history(path, None)
    }

    fn open_path_with_jump_history(
        &mut self,
        path: DocumentPath,
        span: SourceSpan,
        jump: Option<JumpCheck>,
        push_history: bool,
    ) -> Option<TuiOutcome> {
        if push_history
            && self
                .state
                .path
                .as_ref()
                .is_some_and(|current| current != &path)
            && let Some(current) = self.current_location()
        {
            self.state.navigation.record_jump(current);
        }
        self.pending_open_span = Some((path.clone(), span));
        self.pending_open_start = Some((path.clone(), 0));
        self.anchor_to_resolve = None;
        self.anchor_retry_used = false;
        self.open_path_without_history(path, jump)
    }

    fn open_path_without_history(
        &mut self,
        path: DocumentPath,
        jump: Option<JumpCheck>,
    ) -> Option<TuiOutcome> {
        self.view_retry = None;
        let changed = self.state.path.as_ref() != Some(&path);
        if changed {
            self.view_height_limit = None;
            self.state.tree.clear_current_summary();
            self.state.context.clear();
            if let Some((old_path, id)) = self.document_subscription.take() {
                if old_path != path {
                    let _ = self.send_request(
                        UiRequest::Unsubscribe {
                            subscription_id: id.clone(),
                        },
                        Pending::Other,
                    );
                    self.state
                        .subscriptions
                        .retain(|subscription| subscription != &id);
                } else {
                    self.document_subscription = Some((old_path, id));
                }
            }
            self.state.open_document(path.clone(), ViewGeneration(0));
            self.state.tree.select_document(&path);
        } else {
            self.state.open_document(path.clone(), ViewGeneration(0));
        }
        if let Some(document) = self.state.document.as_mut() {
            document.jump = jump;
        }
        if let Some((_, line)) = self
            .pending_open_start
            .take()
            .filter(|(pending, _)| pending == &path)
            && let Some(document) = self.state.document.as_mut()
        {
            document.scroll = line;
        }
        let has_subscription = self
            .document_subscription
            .as_ref()
            .is_some_and(|(current, _)| current == &path);
        if has_subscription {
            self.start_document_queries(&path)
        } else {
            self.send_request(
                UiRequest::Subscribe {
                    scopes: vec![EventScope::Document(path.clone())],
                    topics: None,
                },
                Pending::SubscribeDocument { path },
            )
        }
    }

    fn start_document_queries(&mut self, path: &DocumentPath) -> Option<TuiOutcome> {
        if self.state.path.as_ref() != Some(path) {
            return None;
        }
        self.request_outline(path);
        self.request_backlinks(path);
        self.request_metadata(path);
        let source_span = self
            .pending_open_span
            .take()
            .filter(|(pending, _)| pending == path)
            .map(|(_, span)| span);
        let start_line = self
            .state
            .document
            .as_ref()
            .map_or(0, |document| document.scroll);
        self.send_document_view_with(true, None, source_span, start_line, None)
    }

    fn request_outline(&mut self, path: &DocumentPath) {
        self.state.context.outline.begin(path);
        let _ = self.send_request(
            UiRequest::DocumentOutline { path: path.clone() },
            Pending::DocumentOutline { path: path.clone() },
        );
        self.state.dirty.set(DirtyFlags::CONTEXT);
    }

    fn request_backlinks(&mut self, path: &DocumentPath) {
        self.state.context.backlinks.begin(path);
        let _ = self.send_request(
            UiRequest::DocumentBacklinks {
                path: path.clone(),
                page: PageRequest {
                    offset: 0,
                    limit: BACKLINKS_LIMIT,
                },
            },
            Pending::DocumentBacklinks { path: path.clone() },
        );
        self.state.dirty.set(DirtyFlags::CONTEXT);
    }

    fn request_metadata(&mut self, path: &DocumentPath) {
        self.state.context.metadata.begin(path);
        let _ = self.send_request(
            UiRequest::DocumentMetadata { path: path.clone() },
            Pending::DocumentMetadata { path: path.clone() },
        );
        self.state.dirty.set(DirtyFlags::CONTEXT);
    }

    fn send_document_view(&mut self, latest: bool) -> Option<TuiOutcome> {
        let start_line = self
            .state
            .document
            .as_ref()
            .map_or(0, |document| document.scroll);
        self.send_document_view_with(latest, None, None, start_line, None)
    }

    fn document_viewport_size(&self) -> Option<(u32, u32)> {
        let layout = self.current_layout();
        let inner_width = layout.document.width.saturating_sub(2);
        let inner_height = layout.document.height.saturating_sub(2);
        if inner_width == 0 || inner_height == 0 {
            return None;
        }
        let cap = self.view_height_limit.unwrap_or(u32::MAX);
        Some((u32::from(inner_width), u32::from(inner_height).min(cap)))
    }

    fn send_document_view_with(
        &mut self,
        latest: bool,
        version_override: Option<DocumentVersion>,
        source_span: Option<SourceSpan>,
        start_line: u32,
        anchor: Option<AnchorId>,
    ) -> Option<TuiOutcome> {
        self.view_retry = None;
        self.send_document_view_with_attempt(
            latest,
            version_override,
            source_span,
            start_line,
            anchor,
            0,
        )
    }

    fn send_document_view_with_attempt(
        &mut self,
        latest: bool,
        version_override: Option<DocumentVersion>,
        source_span: Option<SourceSpan>,
        start_line: u32,
        anchor: Option<AnchorId>,
        attempt: u8,
    ) -> Option<TuiOutcome> {
        let path = self.state.document.as_ref()?.path.clone();
        let (width, height) = self.document_viewport_size()?;
        let version = version_override.or_else(|| {
            if latest {
                None
            } else {
                self.state
                    .document
                    .as_ref()
                    .and_then(|document| document.view.as_ref())
                    .map(|view| view.version.clone())
            }
        });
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
            version: version.clone(),
            theme_mode: Some(ThemeMode::from(self.theme.name())),
            source_position: None,
            source_span,
        };
        let result = self.send_request_result(
            UiRequest::DocumentView {
                request,
                generation,
            },
            Pending::DocumentView {
                path: path.clone(),
                generation,
                width,
                height,
                start_line,
                latest,
                anchor: anchor.clone(),
                version: version.clone(),
                source_span,
                attempt,
            },
        );
        let Err(error) = result else {
            return None;
        };
        if let Some(document) = self.state.document.as_mut() {
            document.pending = false;
            document.stale = false;
        }
        let info = match error {
            BackendError::Disconnected | BackendError::InvalidState => {
                return Some(TuiOutcome::ServerClosed);
            }
            BackendError::Busy => Self::overloaded_error(),
            BackendError::Protocol(info) => info,
        };
        if attempt == 0 && matches!(info.code.as_ref(), "runtime.timeout" | "runtime.overloaded") {
            self.view_retry = Some(ViewRetry {
                at: Instant::now() + READ_RETRY_DELAY,
                latest,
                version,
                source_span,
                start_line,
                anchor,
                attempt: 1,
            });
            self.state
                .set_status(format!("{}: retrying document view", info.code));
        } else {
            self.state.set_error(&info);
        }
        None
    }

    fn scroll_document(&mut self, delta: i32) {
        self.pending_link_select = None;
        let Some(document) = self.state.document.as_mut() else {
            return;
        };
        document.scroll_by(delta);
        document.selected_link = None;
        let should_request = document.view.is_some() && !document.pending;
        self.state
            .dirty
            .set(DirtyFlags::DOCUMENT | DirtyFlags::STATUS);
        if should_request {
            self.request_scrolled_view();
        }
    }

    fn scroll_document_edge(&mut self, end: bool) {
        self.pending_link_select = None;
        let Some(document) = self.state.document.as_mut() else {
            return;
        };
        document.scroll_to_edge(end);
        document.selected_link = None;
        let should_request = document.view.is_some() && !document.pending;
        self.state
            .dirty
            .set(DirtyFlags::DOCUMENT | DirtyFlags::STATUS);
        if should_request {
            self.request_scrolled_view();
        }
    }

    fn request_scrolled_view(&mut self) {
        let Some((width, height)) = self.document_viewport_size() else {
            return;
        };
        let cached = {
            let Some(document) = self.state.document.as_ref() else {
                return;
            };
            document.cached_view(Viewport {
                start_line: document.scroll,
                height,
                width,
            })
        };
        if let Some(cached) = cached {
            let selected = self.pending_link_select.take().and_then(|direction| {
                let count = crate::links::link_groups(&cached).len();
                (count > 0).then(|| if direction >= 0 { 0 } else { count - 1 })
            });
            if selected.is_some() {
                self.state.clear_messages();
            }
            if let Some(document) = self.state.document.as_mut() {
                document.view = Some(cached);
                document.selected_link = selected;
            }
            self.state.dirty.set(DirtyFlags::DOCUMENT);
            return;
        }
        let _ = self.send_document_view(false);
    }

    fn select_link(&mut self, delta: i32) {
        if delta == 0 {
            return;
        }
        let Some((count, current, scroll, total_lines, page)) =
            self.state.document.as_ref().and_then(|document| {
                let view = document.view.as_ref()?;
                Some((
                    crate::links::link_groups(view).len(),
                    document.selected_link,
                    document.scroll,
                    view.total_lines,
                    view.viewport.height.max(1),
                ))
            })
        else {
            return;
        };
        if count == 0 {
            return;
        }
        let next = match current {
            None => Some(if delta > 0 { 0 } else { count - 1 }),
            Some(index) => {
                let candidate = i64::try_from(index).unwrap_or(i64::MAX) + i64::from(delta);
                (candidate >= 0 && candidate < i64::try_from(count).unwrap_or(i64::MAX))
                    .then_some(candidate as usize)
            }
        };
        if let Some(next) = next {
            if let Some(document) = self.state.document.as_mut() {
                document.selected_link = Some(next);
            }
            self.state.clear_messages();
            self.state.dirty.set(DirtyFlags::DOCUMENT);
            return;
        }
        let direction = delta.signum();
        let can_scroll = if direction > 0 {
            scroll.saturating_add(page) < total_lines
        } else {
            scroll > 0
        };
        if !can_scroll {
            return;
        }
        self.pending_link_select = Some(direction);
        if let Some(document) = self.state.document.as_mut() {
            document.selected_link = None;
            document.scroll = if direction > 0 {
                document.scroll.saturating_add(page)
            } else {
                document.scroll.saturating_sub(page)
            };
        }
        self.state.dirty.set(DirtyFlags::DOCUMENT);
        self.request_scrolled_view();
    }

    fn selected_link(
        &self,
        document: &DocumentViewState,
    ) -> Option<mdctrl_protocol::domain::view::ViewLink> {
        let selected = document.selected_link?;
        let view = document.view.as_ref()?;
        crate::links::link_groups(view)
            .into_iter()
            .nth(selected)
            .map(|group| group.link)
    }

    fn activate_selected_link(&mut self) {
        let Some(link) = self
            .state
            .document
            .as_ref()
            .and_then(|document| self.selected_link(document))
        else {
            return;
        };
        match link.kind {
            LinkKind::Document => {
                let Some(path) = link.resolved_path else {
                    self.state.set_status("link target is unresolved");
                    return;
                };
                if let Some(anchor) = link.anchor {
                    if self
                        .state
                        .path
                        .as_ref()
                        .is_some_and(|current| current != &path)
                        && let Some(current) = self.current_location()
                    {
                        self.state.navigation.record_jump(current);
                    }
                    self.anchor_to_resolve = Some((path.clone(), anchor));
                    self.anchor_retry_used = false;
                    self.pending_open_span = None;
                    self.pending_open_start = None;
                    if self.state.path.as_ref() == Some(&path) {
                        self.request_outline(&path);
                    } else {
                        let _ = self.open_path_without_history(path, None);
                    }
                } else {
                    let _ = self.open_path(path, true);
                }
            }
            LinkKind::Resource => {
                self.state
                    .set_status(format!("resource link (open externally): {}", link.target));
            }
            LinkKind::External => {
                self.state
                    .set_status(format!("external link (not opened): {}", link.target));
            }
            LinkKind::Unresolved => {
                self.state.set_status("link target does not exist");
            }
        }
    }

    /// Closes a pane that is shown as an overlay, because its target opens.
    fn close_panel(&mut self) {
        if matches!(self.state.mode, InputMode::Panel(_)) {
            self.state.close_overlay();
            self.normalize_focus();
        }
    }

    fn open_context_selection(&mut self) {
        match self.state.context_tab {
            ContextTab::Outline => {
                let Some(node) = self.state.context.outline.selected_node().cloned() else {
                    return;
                };
                let Some(version) = self.state.context.outline.version.clone() else {
                    return;
                };
                self.close_panel();
                if let Some(current) = self.current_location() {
                    self.state.navigation.record_jump(current);
                }
                self.anchor_retry_used = false;
                if let Some(document) = self.state.document.as_mut() {
                    document.scroll = 0;
                }
                let _ = self.send_document_view_with(
                    false,
                    Some(version),
                    Some(node.source_span),
                    0,
                    Some(node.anchor),
                );
            }
            ContextTab::Backlinks => {
                let Some(backlink) = self.state.context.backlinks.selected_backlink().cloned()
                else {
                    return;
                };
                let Some(target) = self.state.path.clone() else {
                    return;
                };
                self.close_panel();
                let jump = JumpCheck::link_to(target, backlink.source_span);
                let _ = self.open_path_with_jump_history(
                    backlink.source,
                    backlink.source_span,
                    Some(jump),
                    true,
                );
            }
            ContextTab::Metadata => {}
        }
    }

    fn change_search_page(&mut self, delta: i32) {
        if !matches!(self.state.mode, InputMode::Search(_)) {
            return;
        }
        let Some(session) = self.state.search.as_ref() else {
            return;
        };
        if session.loading {
            return;
        }
        let kind = session.kind;
        let offset = if delta >= 0 {
            session.next_offset()
        } else {
            session.previous_offset()
        };
        if let Some(offset) = offset {
            self.send_search_request(kind, offset);
        } else {
            self.state.dirty.set(DirtyFlags::OVERLAY);
        }
    }

    fn navigate_back(&mut self) {
        let Some(current) = self.current_location() else {
            return;
        };
        if let Some(previous) = self.state.navigation.back(current) {
            let _ = self.open_location(previous);
        }
    }

    fn navigate_forward(&mut self) {
        let Some(current) = self.current_location() else {
            return;
        };
        if let Some(next) = self.state.navigation.forward(current) {
            let _ = self.open_location(next);
        }
    }

    fn open_location(&mut self, location: Location) -> Option<TuiOutcome> {
        self.pending_open_start = Some((location.path.clone(), location.start_line));
        self.pending_open_span = location
            .source_span
            .map(|span| (location.path.clone(), span));
        self.open_path_without_history(location.path, None)
    }

    fn next_timeout(&self, now: Instant) -> Duration {
        let mut timeout = FRAME_BUDGET;
        if let Some(deadline) = self.search_deadline {
            let until = deadline.saturating_duration_since(now);
            timeout = timeout.min(until);
        }
        if let Some(deadline) = self.tree_retry_at {
            let until = deadline.saturating_duration_since(now);
            timeout = timeout.min(until);
        }
        if let Some(deadline) = self.index_poll_at {
            let until = deadline.saturating_duration_since(now);
            timeout = timeout.min(until);
        }
        if let Some(deadline) = self.history_poll_at {
            let until = deadline.saturating_duration_since(now);
            timeout = timeout.min(until);
        }
        if let Some(retry) = &self.index_retry {
            let until = retry.at.saturating_duration_since(now);
            timeout = timeout.min(until);
        }
        if let Some(retry) = &self.view_retry {
            let until = retry.at.saturating_duration_since(now);
            timeout = timeout.min(until);
        }
        if let Some(retry) = &self.search_retry {
            let until = retry.at.saturating_duration_since(now);
            timeout = timeout.min(until);
        }
        if let Some(deadline) = self.resize_debounce {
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
        if let Some(retry) = self.view_retry.clone()
            && now >= retry.at
        {
            self.view_retry = None;
            let _ = self.send_document_view_with_attempt(
                retry.latest,
                retry.version,
                retry.source_span,
                retry.start_line,
                retry.anchor,
                retry.attempt,
            );
        }
        if let Some(retry) = self.search_retry.clone()
            && now >= retry.at
        {
            self.search_retry = None;
            self.send_search_request_with_attempt(retry.kind, retry.offset, retry.attempt);
        }
        if self.resize_debounce.is_some_and(|deadline| now >= deadline) {
            self.resize_debounce = None;
            if self
                .state
                .document
                .as_ref()
                .is_some_and(|document| document.view.is_some())
            {
                let _ = self.send_document_view(false);
            }
        }
        if self.search_deadline.is_some_and(|deadline| now >= deadline) {
            self.search_deadline = None;
            if let InputMode::Search(kind) = self.state.mode {
                self.send_search_request(kind, 0);
            }
        }
        if self.tree_retry_at.is_some_and(|deadline| now >= deadline) {
            self.tree_retry_at = None;
            self.maybe_refresh_tree();
        }
        if let Some(retry) = self.index_retry.clone()
            && now >= retry.at
        {
            self.index_retry = None;
            let _ = self.send_index_operation_with_key(
                retry.rebuild,
                retry.idempotency_key,
                retry.attempt,
            );
        }
        if self.index_poll_at.is_some_and(|deadline| now >= deadline) {
            self.index_poll_at = None;
            self.send_index_status();
            if self.state.index.active_task().is_some() && self.index_poll_at.is_none() {
                self.schedule_index_poll(true);
            }
        }
        if self.history_poll_at.is_some_and(|deadline| now >= deadline) {
            self.history_poll_at = None;
            if self.history_lag_active()
                && !self
                    .pending
                    .values()
                    .any(|pending| matches!(pending, Pending::WorkspaceStatus))
            {
                let _ = self.send_request(UiRequest::WorkspaceStatus, Pending::WorkspaceStatus);
                self.schedule_history_lag_poll();
            }
        }
        self.maybe_refresh_tree();
    }

    fn send_search_request(&mut self, kind: SearchKind, offset: u32) {
        self.send_search_request_with_attempt(kind, offset, 0);
    }

    fn send_search_request_with_attempt(&mut self, kind: SearchKind, offset: u32, attempt: u8) {
        let query = self.state.search_input.text().to_owned();
        self.cancel_pending_search();
        self.clear_jump();
        if query.is_empty() {
            if let Some(session) = self.state.search.as_mut() {
                session.clear_results();
            }
            self.state
                .dirty
                .set(DirtyFlags::OVERLAY | DirtyFlags::STATUS);
            return;
        }
        if self
            .state
            .search
            .as_ref()
            .is_none_or(|session| session.kind != kind)
        {
            self.state.search = Some(crate::state::SearchSession::new(kind));
        }
        if let Some(session) = self.state.search.as_mut() {
            session.begin_request(offset);
        }
        let sequence = self.search_sequence;
        let limit = self
            .state
            .search
            .as_ref()
            .map_or(SEARCH_PAGE_SIZE, |session| session.page_limit);
        let page = PageRequest { offset, limit };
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
        let result = self.send_request_result(
            request,
            Pending::Search {
                kind,
                sequence,
                offset,
                attempt,
            },
        );
        if let Err(error) = result {
            let info = match error {
                BackendError::Disconnected | BackendError::InvalidState => {
                    if let Some(session) = self.state.search.as_mut() {
                        session.loading = false;
                    }
                    self.state.set_status("session closed");
                    return;
                }
                BackendError::Busy => Self::overloaded_error(),
                BackendError::Protocol(info) => info,
            };
            self.apply_search_failure(kind, offset, attempt, info);
        }
        if !self
            .pending
            .values()
            .any(|pending| matches!(pending, Pending::Search { sequence: sent, .. } if *sent == sequence))
            && let Some(session) = self.state.search.as_mut()
        {
            session.loading = false;
        }
        self.state
            .dirty
            .set(DirtyFlags::OVERLAY | DirtyFlags::STATUS);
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
            self.draw_context_content(&mut grid, rect.inner(), body, muted, accent);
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
        if self.state.tree.roots.is_empty() {
            let message = self.state.tree.error.as_ref().map_or_else(
                || "No documents yet".to_owned(),
                |error| format!("{}: {}", error.code, error.message),
            );
            let _ = grid.put_text(inner.x, inner.y, &message, body, usize::from(inner.width));
            return;
        }
        let mut top = 0u16;
        if self.state.tree.truncated {
            let _ = grid.put_text(
                inner.x,
                inner.y,
                "List truncated; use f to find",
                accent,
                usize::from(inner.width),
            );
            top = 1;
        } else if !self.state.tree.scan_complete {
            let _ = grid.put_text(
                inner.x,
                inner.y,
                "Scanning…",
                accent,
                usize::from(inner.width),
            );
            top = 1;
        }
        let height = usize::from(inner.height.saturating_sub(top));
        if height == 0 {
            return;
        }
        let rows = self.state.tree.visible_rows();
        if rows.is_empty() {
            return;
        }
        let selected_index = self.state.tree.selected_visible_index().unwrap_or(0);
        let mut start = self.state.tree_scroll;
        if selected_index < start {
            start = selected_index;
        } else if selected_index >= start.saturating_add(height) {
            start = selected_index.saturating_add(1).saturating_sub(height);
        }
        start = start.min(rows.len().saturating_sub(height));
        for (row, tree_row) in rows.iter().skip(start).take(height).enumerate() {
            let y = inner.y + top + u16::try_from(row).unwrap_or(0);
            let mut label = String::new();
            for _ in 0..tree_row.depth {
                label.push_str("  ");
            }
            if tree_row.node.is_dir() {
                label.push_str(if tree_row.expanded { "▾ " } else { "▸ " });
            }
            label.push_str(&tree_row.node.name);
            if let Some(document) = &tree_row.node.document {
                label.push_str(crate::state::tree::state_suffix(document.state));
                if let Some(title) = document.title.as_deref()
                    && !title.is_empty()
                    && title != tree_row.node.name
                {
                    label.push_str(" — ");
                    label.push_str(title);
                }
            }
            let label = truncate_to_width(&label, usize::from(inner.width), "…");
            let selected = start + row == selected_index;
            let style = if selected { focused(accent) } else { body };
            let _ = grid.put_text(inner.x, y, &label, style, usize::from(inner.width));
        }
    }

    fn draw_document_content(
        &mut self,
        grid: &mut CellGrid,
        rect: Rect,
        muted: CellStyle,
        accent: CellStyle,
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
        let jump_spans = document
            .jump
            .as_ref()
            .map(JumpCheck::highlight_spans)
            .unwrap_or_default();
        let highlight_style = jump_highlight_style(accent);
        let render_highlights: Vec<RenderHighlight> = jump_spans
            .into_iter()
            .map(|source_span| RenderHighlight {
                source_span,
                style: highlight_style,
            })
            .collect();
        let mut input =
            RenderInput::new(view, Rect::new(0, 0, inner.width, inner.height), self.theme);
        input.color_depth = self.caps.color_depth;
        input.color_choice = self.color;
        input.no_color = self.no_color;
        input.highlights = &render_highlights;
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
        accent: CellStyle,
    ) {
        if inner.is_empty() {
            return;
        }
        let width = usize::from(inner.width);
        match self.state.context_tab {
            ContextTab::Outline => {
                let outline = &self.state.context.outline;
                if let Some(error) = &outline.error {
                    let message = format!("{}: {}", error.code, error.message);
                    let _ = grid.put_text(inner.x, inner.y, &message, muted, width);
                    return;
                }
                if outline.nodes.is_empty() {
                    let message = if outline.loading {
                        "Loading outline…"
                    } else {
                        "No outline"
                    };
                    let _ = grid.put_text(inner.x, inner.y, message, muted, width);
                    return;
                }
                let height = usize::from(inner.height);
                let selected = outline.selected.min(outline.nodes.len() - 1);
                let mut start = self.state.context_scroll;
                if selected < start {
                    start = selected;
                } else if selected >= start.saturating_add(height) {
                    start = selected.saturating_add(1).saturating_sub(height);
                }
                start = start.min(outline.nodes.len().saturating_sub(height));
                for (row, node) in outline.nodes.iter().skip(start).take(height).enumerate() {
                    let y = inner.y + u16::try_from(row).unwrap_or(0);
                    let indent = usize::from(node.level.saturating_sub(1)) * 2;
                    let label = format!("{}{}", " ".repeat(indent), node.title);
                    let label = truncate_to_width(&label, width, "…");
                    let style = if start + row == selected {
                        focused(accent)
                    } else {
                        body
                    };
                    let _ = grid.put_text(inner.x, y, &label, style, width);
                }
            }
            ContextTab::Backlinks => {
                let backlinks = &self.state.context.backlinks;
                if let Some(error) = &backlinks.error {
                    let message =
                        if error.code == mdctrl_protocol::domain::index::errors::UNAVAILABLE {
                            format!("Index unavailable: {}", error.message)
                        } else {
                            format!("{}: {}", error.code, error.message)
                        };
                    let _ = grid.put_text(inner.x, inner.y, &message, muted, width);
                    if backlinks.backlinks.is_empty() {
                        return;
                    }
                }
                if backlinks.backlinks.is_empty() {
                    let message = if backlinks.loading {
                        "Loading backlinks…"
                    } else {
                        "No backlinks"
                    };
                    let _ = grid.put_text(inner.x, inner.y, message, muted, width);
                    return;
                }
                let height = usize::from(inner.height);
                let selected = backlinks.selected.min(backlinks.backlinks.len() - 1);
                let mut start = self.state.context_scroll;
                if selected < start {
                    start = selected;
                } else if selected >= start.saturating_add(height) {
                    start = selected.saturating_add(1).saturating_sub(height);
                }
                start = start.min(backlinks.backlinks.len().saturating_sub(height));
                for (row, backlink) in backlinks
                    .backlinks
                    .iter()
                    .skip(start)
                    .take(height)
                    .enumerate()
                {
                    let y = inner.y + u16::try_from(row).unwrap_or(0);
                    let label = format!(
                        "{}:{}",
                        backlink.source.as_ref(),
                        backlink.source_span.start().line()
                    );
                    let label = truncate_to_width(&label, width, "…");
                    let style = if start + row == selected {
                        focused(accent)
                    } else {
                        body
                    };
                    let _ = grid.put_text(inner.x, y, &label, style, width);
                }
            }
            ContextTab::Metadata => {
                let metadata = &self.state.context.metadata;
                if let Some(error) = &metadata.error {
                    let message = format!("{}: {}", error.code, error.message);
                    let _ = grid.put_text(inner.x, inner.y, &message, muted, width);
                    return;
                }
                let mut lines = Vec::new();
                if let Some(summary) = &metadata.summary {
                    lines.push(format!("path: {}", summary.path.as_ref()));
                    lines.push(format!("state: {:?}", summary.state));
                    if let Some(title) = &summary.title {
                        lines.push(format!("title: {title}"));
                    }
                }
                if let Some(frontmatter) = &metadata.frontmatter {
                    if frontmatter.is_empty() {
                        lines.push("No front matter".to_owned());
                    } else {
                        for (key, value) in frontmatter {
                            lines.push(format!("{key}: {value:?}"));
                        }
                    }
                }
                if lines.is_empty() {
                    let message = if metadata.loading {
                        "Loading metadata…"
                    } else if self.state.path.is_some() {
                        "No metadata"
                    } else {
                        "No document open"
                    };
                    let _ = grid.put_text(inner.x, inner.y, message, muted, width);
                    return;
                }
                for (row, line) in lines
                    .iter()
                    .skip(self.state.context_scroll)
                    .take(usize::from(inner.height))
                    .enumerate()
                {
                    let y = inner.y + u16::try_from(row).unwrap_or(0);
                    let label = truncate_to_width(line, width, "…");
                    let _ = grid.put_text(inner.x, y, &label, body, width);
                }
            }
        }
    }

    fn draw_status(&self, grid: &mut CellGrid, rect: Rect, style: CellStyle) {
        let width = usize::from(rect.width);
        let fitted = fit_width(&self.status_line(width), width);
        let _ = grid.put_text(rect.x, rect.y, &fitted, style, width);
    }

    /// Where the selected link leads, for the status line.
    fn selected_link_label(&self) -> Option<String> {
        if self.state.mode != InputMode::Normal {
            return None;
        }
        let link = self.selected_link(self.state.document.as_ref()?)?;
        Some(match (link.resolved_path, link.anchor) {
            (Some(path), Some(anchor)) => format!("{path}#{anchor}"),
            (Some(path), None) => path.to_string(),
            (None, _) => sanitize(&link.target).to_string(),
        })
    }

    fn status_line(&self, width: usize) -> String {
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
        let index = index_label(self.state.index.status.as_ref());
        let mut base = format!("{path} {line}/{total} {mode}{version} idx:{index}");
        if !self.state.warnings.is_empty() {
            base.push_str(" [warn]");
        }
        let link = self.selected_link_label();
        let Some(message) = self
            .state
            .toasts
            .last()
            .map(|toast| toast.message.as_str())
            .or(self.state.status_message.as_deref())
            .or(link.as_deref())
        else {
            return truncate_to_width(&base, width, "…");
        };
        let message = truncate_to_width(message, width, "…");
        let message_width = display_width(&message);
        if message_width >= width {
            return message;
        }
        let separator = " | ";
        let separator_width = display_width(separator);
        let prefix_width = width.saturating_sub(message_width + separator_width);
        if prefix_width == 0 {
            return message;
        }
        let prefix = truncate_to_width(&base, prefix_width, "…");
        if prefix.is_empty() {
            message
        } else {
            format!("{prefix}{separator}{message}")
        }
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
        // The border first: it cuts wide characters that reach across the edge.
        draw_box(grid, rect, title, true, accent);
        let inner = rect.inner();
        grid.clear_rect(inner, body);
        if inner.is_empty() {
            return None;
        }
        let width = usize::from(inner.width);
        match self.state.mode {
            InputMode::Search(kind) => {
                let query = self.state.search_input.text().to_owned();
                let display = format!("> {}", sanitize(&query));
                let _ = grid.put_text(inner.x, inner.y, &display, body, width);
                let mut cursor = None;
                let cursor_byte = self.state.search_input.cursor().min(query.len());
                let prefix = query.get(..cursor_byte).unwrap_or(&query);
                let cursor_x = inner
                    .x
                    .saturating_add(2)
                    .saturating_add(u16::try_from(display_width(&sanitize(prefix))).unwrap_or(0));
                if cursor_x < inner.right() && inner.height > 0 {
                    cursor = Some((cursor_x, inner.y));
                }
                let list_y = inner.y.saturating_add(1);
                if inner.height > 1 {
                    let footer_rows = if inner.height > 2 { 1 } else { 0 };
                    let list_bottom = inner.bottom().saturating_sub(footer_rows);
                    let mut list_height = usize::from(list_bottom.saturating_sub(list_y));
                    let session = self.state.search.as_ref();
                    if query.is_empty() {
                        let message = match kind {
                            SearchKind::FileName => "Type to find files",
                            SearchKind::FullText => "Type to search full text",
                        };
                        let _ = grid.put_text(inner.x, list_y, message, muted, width);
                    } else if let Some(session) = session {
                        let mut used_rows = 0usize;
                        if let Some(error) = &session.error {
                            let message = if error.code
                                == mdctrl_protocol::domain::index::errors::UNAVAILABLE
                            {
                                if let Some(task) = self.state.index.active_task() {
                                    format!("Index unavailable · {}", index_task_label(task))
                                } else {
                                    "Index unavailable; file tree and documents remain usable"
                                        .to_owned()
                                }
                            } else if error.code == mdctrl_protocol::domain::index::errors::BUSY {
                                if let Some(task) = self.state.index.active_task() {
                                    format!("Index busy · {}", index_task_label(task))
                                } else {
                                    format!("Index busy: {}", sanitize(&error.message))
                                }
                            } else {
                                format!("{}: {}", error.code, sanitize(&error.message))
                            };
                            let message = truncate_to_width(&message, width, "…");
                            let _ = grid.put_text(inner.x, list_y, &message, danger, width);
                            used_rows = 1;
                        }
                        if session.loading && session.hits.is_empty() && used_rows == 0 {
                            let _ = grid.put_text(inner.x, list_y, "Searching…", muted, width);
                            used_rows = 1;
                        } else if session.hits.is_empty()
                            && session.error.is_none()
                            && !session.loading
                        {
                            let _ = grid.put_text(inner.x, list_y, "No results", muted, width);
                            used_rows = 1;
                        }
                        list_height = list_height.saturating_sub(used_rows);
                        if list_height > 0 && !session.hits.is_empty() {
                            let selected = session.selected.min(session.hits.len() - 1);
                            let start = if selected >= list_height {
                                selected.saturating_add(1).saturating_sub(list_height)
                            } else {
                                0
                            };
                            for (offset, hit) in session
                                .hits
                                .iter()
                                .enumerate()
                                .skip(start)
                                .take(list_height)
                            {
                                let y = list_y
                                    .saturating_add(used_rows as u16)
                                    .saturating_add(u16::try_from(offset - start).unwrap_or(0));
                                if y >= list_bottom {
                                    break;
                                }
                                let style = if offset == selected {
                                    focused(accent)
                                } else {
                                    body
                                };
                                draw_search_row(
                                    grid,
                                    SearchRowGeometry {
                                        x: inner.x,
                                        y,
                                        width,
                                        base: style,
                                        accent,
                                        selected: offset == selected,
                                    },
                                    hit,
                                );
                            }
                        }
                        if footer_rows > 0 {
                            let mut parts = Vec::new();
                            if session.loading && !session.hits.is_empty() {
                                parts.push("Searching…".to_owned());
                            }
                            if session.stale {
                                parts.push("stale".to_owned());
                            }
                            let count = session.hits.len();
                            parts.push(format!(
                                "{} result{}",
                                count,
                                if count == 1 { "" } else { "s" }
                            ));
                            if session.offset > 0 {
                                parts.push("PageUp previous".to_owned());
                            }
                            if session.page.as_ref().is_some_and(|page| page.truncated) {
                                parts.push("PageDown more (truncated)".to_owned());
                            }
                            if let Some(version) = session.index_version {
                                parts.push(format!("index v{}", version.0));
                            }
                            if !self.state.warnings.is_empty() {
                                parts.push("warning".to_owned());
                            }
                            let footer = truncate_to_width(&parts.join(" · "), width, "…");
                            let y = inner.bottom().saturating_sub(1);
                            let _ = grid.put_text(inner.x, y, &footer, muted, width);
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
                    "Health checks will be available in MVP2.",
                    body,
                    width,
                );
                None
            }
            InputMode::IndexPanel => {
                let mut lines: Vec<(String, CellStyle)> = Vec::new();
                let loading = self.state.index.loading;
                lines.push((
                    format!(
                        "State: {}{}",
                        index_label(self.state.index.status.as_ref()),
                        if loading { " (loading)" } else { "" }
                    ),
                    body,
                ));
                if let Some(status) = self.state.index.status.as_ref() {
                    lines.push((
                        format!(
                            "Version {} · Documents {}",
                            status.index_version.0, status.documents
                        ),
                        body,
                    ));
                    lines.push((
                        format!(
                            "Coverage: {} · failed regions {}",
                            if status.coverage.complete {
                                "complete"
                            } else {
                                "partial"
                            },
                            status.coverage.failed_regions.len()
                        ),
                        body,
                    ));
                    if let Some(task) = &status.task {
                        lines.push((format!("Task: {}", index_task_label(task)), accent));
                    }
                    if let Some(error) = &status.last_error {
                        lines.push((
                            format!("Last error: {}: {}", error.code, sanitize(&error.message)),
                            danger,
                        ));
                        lines.push(("Press u to retry index update".to_owned(), muted));
                    }
                }
                if let Some(error) = &self.state.index.error {
                    lines.push((
                        format!("Error: {}: {}", error.code, sanitize(&error.message)),
                        danger,
                    ));
                }
                for job in self.state.index.manual_jobs.values() {
                    let progress = format!(
                        "{}/{}",
                        job.progress.done,
                        job.progress
                            .total
                            .map_or_else(|| "?".to_owned(), |total| total.to_string())
                    );
                    let message = job
                        .progress
                        .message
                        .as_ref()
                        .map(|message| format!(" {}", sanitize(message)))
                        .unwrap_or_default();
                    lines.push((
                        format!(
                            "Manual job {} · {} · {:?} · {progress}{message}",
                            job.job_id,
                            job.primitive.as_ref(),
                            job.state
                        ),
                        body,
                    ));
                }
                if let Some(result) = &self.state.index.last_result {
                    lines.push((
                        format!(
                            "Last result: {:?} · version {} · updated {} · skipped {} · errors {}",
                            result.state,
                            result.index_version.0,
                            result.updated,
                            result.skipped,
                            result.errors
                        ),
                        muted,
                    ));
                }
                lines.push(("u  update index".to_owned(), body));
                lines.push(("r  rebuild index (confirm)".to_owned(), body));
                if let Some(job) = self.state.index.cancelable_job() {
                    lines.push((format!("c  cancel manual job {}", job.job_id), body));
                }
                lines.push(("Esc close".to_owned(), muted));
                for (row, (line, style)) in lines
                    .iter()
                    .skip(self.state.scroll_offset)
                    .take(usize::from(inner.height))
                    .enumerate()
                {
                    let y = inner.y + u16::try_from(row).unwrap_or(0);
                    let label = truncate_to_width(line, width, "…");
                    let _ = grid.put_text(inner.x, y, &label, *style, width);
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
            InputMode::Panel(PaneId::Context) => {
                self.draw_context_content(grid, inner, body, muted, accent);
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

fn internal_error(message: &str) -> ErrorInfo {
    ErrorInfo {
        code: mdctrl_protocol::runtime::errors::INTERNAL,
        message: message.to_owned(),
        retryable: false,
        details: None,
        hint: None,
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

fn jump_highlight_style(accent: CellStyle) -> CellStyle {
    accent.with_modifiers(Modifiers {
        bold: true,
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

struct SearchRowGeometry {
    x: u16,
    y: u16,
    width: usize,
    base: CellStyle,
    accent: CellStyle,
    selected: bool,
}

fn draw_search_row(
    grid: &mut CellGrid,
    geometry: SearchRowGeometry,
    hit: &crate::state::search::SearchHitRow,
) {
    let SearchRowGeometry {
        x,
        y,
        width,
        base,
        accent,
        selected,
    } = geometry;
    if width == 0 {
        return;
    }
    let path = sanitize(hit.path.as_ref());
    if let Some(snippet) = &hit.snippet {
        let line = snippet.source_span.start().line();
        let mut prefix = format!("{path}:{line}  ");
        if let Some(title) = &hit.title {
            prefix.push_str(&sanitize(title));
            prefix.push_str(" — ");
        }
        let fitted = truncate_to_width(&prefix, width, "…");
        let prefix_width = display_width(&fitted);
        let _ = grid.put_text(x, y, &fitted, base, width);
        let original_width = display_width(&prefix);
        if original_width > width {
            return;
        }
        let mut remaining = width.saturating_sub(prefix_width);
        let mut cursor = x.saturating_add(u16::try_from(prefix_width).unwrap_or(u16::MAX));
        if remaining == 0 {
            return;
        }
        let highlight_style = if selected {
            focused(accent.with_modifiers(Modifiers {
                underline: true,
                ..Modifiers::NONE
            }))
        } else {
            accent.with_modifiers(Modifiers {
                bold: true,
                underline: true,
                ..Modifiers::NONE
            })
        };
        for (text, highlighted) in snippet_segments(snippet) {
            let sanitized = sanitize(&text);
            if sanitized.is_empty() {
                continue;
            }
            let full_width = display_width(&sanitized);
            let fitted = truncate_to_width(&sanitized, remaining, "…");
            let used = display_width(&fitted);
            let style = if highlighted { highlight_style } else { base };
            let _ = grid.put_text(cursor, y, &fitted, style, remaining);
            remaining = remaining.saturating_sub(used);
            cursor = cursor.saturating_add(u16::try_from(used).unwrap_or(u16::MAX));
            if remaining == 0 || full_width > used {
                break;
            }
        }
    } else {
        let mut label = path.into_owned();
        if let Some(title) = &hit.title {
            label.push_str("  ");
            label.push_str(&sanitize(title));
        }
        let label = truncate_to_width(&label, width, "…");
        let _ = grid.put_text(x, y, &label, base, width);
    }
}

fn snippet_segments(snippet: &crate::state::search::SearchSnippetView) -> Vec<(String, bool)> {
    let mut segments = Vec::new();
    let mut start_byte = 0usize;
    let mut current: Option<bool> = None;
    let mut line = snippet.source_span.start().line();
    let mut column = snippet.source_span.start().column();
    for (index, character) in snippet.text.char_indices() {
        let highlighted = snippet
            .highlights
            .iter()
            .any(|span| source_position_in_span(line, column, *span));
        if let Some(previous) = current
            && previous != highlighted
        {
            segments.push((snippet.text[start_byte..index].to_owned(), previous));
            start_byte = index;
        }
        current = Some(highlighted);
        if character == '\n' {
            line = line.saturating_add(1);
            column = 1;
        } else {
            column = column.saturating_add(1);
        }
    }
    if let Some(previous) = current
        && start_byte < snippet.text.len()
    {
        segments.push((snippet.text[start_byte..].to_owned(), previous));
    }
    segments
}

fn source_position_in_span(line: u32, column: u32, span: SourceSpan) -> bool {
    let start = span.start();
    let end = span.end();
    let after_start = line > start.line() || (line == start.line() && column >= start.column());
    let before_end = line < end.line() || (line == end.line() && column < end.column());
    after_start && before_end
}

fn index_task_label(task: &mdctrl_protocol::domain::index::IndexTask) -> String {
    let kind = match task.kind {
        mdctrl_protocol::domain::index::IndexTaskKind::Building => "building",
        mdctrl_protocol::domain::index::IndexTaskKind::Updating => "updating",
        mdctrl_protocol::domain::index::IndexTaskKind::Rebuilding => "rebuilding",
    };
    let total = task
        .progress
        .total
        .map_or_else(|| "?".to_owned(), |total| total.to_string());
    let phase = task
        .progress
        .phase
        .as_ref()
        .map(|phase| format!(" · {}", sanitize(phase)))
        .unwrap_or_default();
    format!(
        "{kind} · job {} · {}/{total}{phase}",
        task.job_id, task.progress.done
    )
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

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::sync::Arc;
    use std::sync::atomic::AtomicBool;

    use mdctrl_protocol::domain::document::{
        Backlink, DocumentBacklinks, DocumentChangedEvent, DocumentChangedReason,
        DocumentLifecycle, DocumentLifecycleState, DocumentMetadata, DocumentOutline,
        DocumentState, DocumentSummary, OutlineNode,
    };
    use mdctrl_protocol::domain::index::{
        IndexCoverage, IndexJobResult, IndexState, IndexStatus, IndexTask, IndexTaskKind,
        IndexTaskProgress, IndexUpdatedEvent,
    };
    use mdctrl_protocol::domain::search::{FindHit, SearchHit, SearchSnippet};
    use mdctrl_protocol::domain::view::{LineKind, Span, View, ViewLine, ViewLink, tokens};
    use mdctrl_protocol::domain::workspace::{
        ConfigLayerKind, ConfigSummary, ScanState, ScanSummary, WorkspaceConfigChangedEvent,
        WorkspaceScanUpdatedEvent, WorkspaceState, WorkspaceStatus,
    };
    use mdctrl_protocol::runtime::{Accepted, JobProgress, Subscribed};
    use mdctrl_protocol::{
        AnchorId, BlockId, DocumentFingerprint, DocumentRevision, ErrorCode, ErrorInfo,
        IndexVersion, PageInfo, Reply, SourcePosition, Value, Warning, WorkspaceId,
        WorkspaceSchemaVersion,
    };

    use super::*;
    use crate::app::TuiOptions;
    use crate::backend::{
        Backend, BackendError, BackendMessage, BackendReply, JobEvent, UiRequest, UiResponse,
    };
    use crate::input::{Action, TextInputEvent};
    use crate::testkit::{MemoryTerminal, ScriptedBackend};
    use crate::theme::{ColorChoice, ThemeName};

    fn options(initial_path: Option<&str>) -> TuiOptions {
        TuiOptions {
            initial_path: initial_path.map(|path| path.parse().unwrap()),
            initial_pane: None,
            color: ColorChoice::Never,
            theme: Some(ThemeName::Dark),
            interrupt: Arc::new(AtomicBool::new(false)),
        }
    }

    fn request_id(index: usize) -> RequestId {
        RequestId::new(format!("r-{index}")).unwrap()
    }

    fn timestamp(value: &str) -> Timestamp {
        Timestamp::new(value).unwrap()
    }

    fn version(revision: u64) -> DocumentVersion {
        DocumentVersion {
            fingerprint: DocumentFingerprint::new("fp").unwrap(),
            revision: DocumentRevision(revision),
        }
    }

    fn summary(path: &str, title: Option<&str>, revision: u64) -> DocumentSummary {
        DocumentSummary {
            path: path.parse().unwrap(),
            title: title.map(str::to_owned),
            state: DocumentState::Present,
            version: Some(version(revision)),
            size: None,
            modified_at: None,
            lifecycle: DocumentLifecycle {
                state: DocumentLifecycleState::Unknown,
                reviewed_at: None,
                owner: None,
            },
            tags: Vec::new(),
        }
    }

    fn list_reply(
        documents: Vec<DocumentSummary>,
        truncated: bool,
        scan_complete: bool,
        updated_at: Timestamp,
    ) -> DocumentListReply {
        DocumentListReply {
            documents,
            page: PageInfo {
                truncated,
                total: None,
            },
            scan_complete,
            scan_updated_at: updated_at,
        }
    }

    fn source_span(line: u32, start: u32, end: u32) -> SourceSpan {
        SourceSpan::new(
            SourcePosition::new(line, start).unwrap(),
            SourcePosition::new(line, end).unwrap(),
        )
        .unwrap()
    }

    fn view(path: &str, start_line: u32, width: u32, height: u32) -> View {
        let block_id = BlockId::new("b1").unwrap();
        let span = Span {
            text: "hello".to_owned(),
            style_token: tokens::TEXT,
            emphasis: None,
            strong: None,
            strikethrough: None,
            code: None,
            display_width: 5,
            source_span: None,
            anchor: None,
            link: None,
        };
        View {
            document: path.parse().unwrap(),
            version: version(1),
            viewport: Viewport {
                start_line,
                height,
                width,
            },
            total_lines: 40,
            lines: vec![ViewLine {
                block_id,
                kind: LineKind::Text,
                display_width: 5,
                source_span: None,
                media_id: None,
                spans: vec![span],
            }],
            media: Vec::new(),
            diagnostics: Vec::new(),
        }
    }

    fn subscribed(scope: EventScope, id: &str) -> UiResponse {
        UiResponse::Subscribed(BackendReply::from(Reply::success(Subscribed {
            subscription_id: SubscriptionId::new(id).unwrap(),
            scopes: vec![scope],
            topics: Vec::new(),
        })))
    }

    fn document_list_response(reply: DocumentListReply) -> UiResponse {
        UiResponse::DocumentList(BackendReply::from(Reply::success(reply)))
    }

    fn outline_response() -> UiResponse {
        UiResponse::DocumentOutline(BackendReply::from(Reply::success(DocumentOutline {
            version: version(1),
            nodes: vec![OutlineNode {
                level: 1,
                title: "Intro".to_owned(),
                anchor: AnchorId::new("intro").unwrap(),
                block_id: None,
                source_span: source_span(1, 1, 6),
            }],
        })))
    }

    fn backlinks_response() -> UiResponse {
        UiResponse::DocumentBacklinks(BackendReply::from(Reply::success(DocumentBacklinks {
            backlinks: vec![Backlink {
                source: "docs/src.md".parse().unwrap(),
                source_span: source_span(4, 2, 8),
                anchor: None,
            }],
            page: PageInfo {
                truncated: false,
                total: Some(1),
            },
            index_version: IndexVersion(3),
        })))
    }

    fn metadata_response(path: &str) -> UiResponse {
        UiResponse::DocumentMetadata(BackendReply::from(Reply::success(DocumentMetadata {
            summary: summary(path, Some("Title"), 2),
            frontmatter: BTreeMap::from([("owner".to_owned(), Value::String("team".to_owned()))]),
        })))
    }

    fn error(code: ErrorCode, message: &str) -> ErrorInfo {
        ErrorInfo {
            code,
            message: message.to_owned(),
            retryable: false,
            details: None,
            hint: None,
        }
    }

    fn search_hit(
        path: &str,
        title: Option<&str>,
        text: &str,
        line: u32,
        highlights: Vec<SourceSpan>,
    ) -> SearchHit {
        SearchHit {
            path: path.parse().unwrap(),
            title: title.map(str::to_owned),
            score: 1.0,
            snippet: SearchSnippet {
                text: text.to_owned(),
                source_span: source_span(line, 1, 12),
                highlights,
            },
        }
    }

    fn search_query_response(hits: Vec<SearchHit>, truncated: bool, version: u64) -> UiResponse {
        UiResponse::SearchQuery(BackendReply::from(Reply::success(SearchQueryReply {
            hits,
            page: PageInfo {
                truncated,
                total: None,
            },
            index_version: IndexVersion(version),
        })))
    }

    fn index_status(
        state: IndexState,
        task: Option<IndexTask>,
        version: u64,
        documents: u64,
    ) -> IndexStatus {
        let updated_at = timestamp("2026-01-02T03:04:05.006Z");
        IndexStatus {
            state,
            task,
            index_version: IndexVersion(version),
            documents,
            updated_at: updated_at.clone(),
            coverage: IndexCoverage {
                complete: true,
                failed_regions: Vec::new(),
                updated_at,
            },
            last_error: None,
        }
    }

    fn index_task(kind: IndexTaskKind, job_id: &str, done: u64, total: u64) -> IndexTask {
        IndexTask {
            kind,
            job_id: JobId::new(job_id).unwrap(),
            progress: IndexTaskProgress {
                done,
                total: Some(total),
                phase: Some("scan".to_owned()),
            },
        }
    }

    fn index_task_view(job_id: &str, state: JobState, done: u64, total: u64) -> JobInfo {
        JobInfo {
            job_id: JobId::new(job_id).unwrap(),
            primitive: IndexUpdatePrimitive::descriptor().id.clone(),
            state,
            progress: JobProgress {
                done,
                total: Some(total),
                message: Some("working".to_owned()),
            },
            result: None,
        }
    }

    fn index_status_response(status: IndexStatus) -> UiResponse {
        UiResponse::IndexStatus(BackendReply::from(Reply::success(status)))
    }

    fn history_lagged_warning() -> Warning {
        Warning {
            code: mdctrl_protocol::domain::history::warnings::LAGGED.clone(),
            message: "some changes are not recorded in the history yet".to_owned(),
            details: None,
        }
    }

    fn workspace_status() -> WorkspaceStatus {
        WorkspaceStatus {
            workspace_id: WorkspaceId::new("w-test").unwrap(),
            schema_version: WorkspaceSchemaVersion(1),
            state: WorkspaceState::Ready,
            display_name: "test".to_owned(),
            config_summary: ConfigSummary {
                sections: Vec::new(),
                warnings: Vec::new(),
            },
            scan_summary: ScanSummary {
                state: ScanState::Ready,
                complete: true,
                documents: 0,
                failed_regions: Vec::new(),
                updated_at: timestamp("2026-12-26T00:00:00.000Z"),
            },
            lock: None,
        }
    }

    fn workspace_status_response(with_history_lag: bool) -> UiResponse {
        let reply = Reply::success(workspace_status());
        let reply = if with_history_lag {
            reply.with_warnings(vec![history_lagged_warning()])
        } else {
            reply
        };
        UiResponse::WorkspaceStatus(BackendReply::from(reply))
    }

    fn accepted_response(job_id: &str) -> UiResponse {
        UiResponse::JobAccepted(BackendReply::from(Reply::success(Accepted {
            job_id: JobId::new(job_id).unwrap(),
        })))
    }

    fn job_info_response(info: JobInfo) -> UiResponse {
        UiResponse::JobInfo(BackendReply::from(Reply::success(info)))
    }

    fn buffer_text(buffer: &ratatui::buffer::Buffer) -> String {
        let area = buffer.area;
        (0..area.height)
            .map(|y| {
                (0..area.width)
                    .filter_map(|x| buffer.cell((x, y)).map(|cell| cell.symbol()))
                    .collect::<String>()
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    #[test]
    fn tree_pages_are_loaded_and_expand_locally() {
        let mut backend = ScriptedBackend::default();
        let mut terminal = MemoryTerminal::with_size(120, 30);
        let opts = options(None);
        let mut event_loop = EventLoop::new(&mut backend, &mut terminal, &opts).unwrap();
        event_loop.start_tree_load();
        assert_eq!(event_loop.backend.sent.len(), 1);
        let first = list_reply(
            vec![
                summary("docs/a.md", Some("A"), 1),
                summary("docs/nested/b.md", None, 1),
            ],
            true,
            false,
            timestamp("2026-01-02T03:04:05.006Z"),
        );
        event_loop.handle_response(request_id(1), None, document_list_response(first));
        assert_eq!(event_loop.backend.sent.len(), 2);
        match &event_loop.backend.sent[1] {
            UiRequest::DocumentList { request } => {
                assert_eq!(request.page.offset, 2);
                assert_eq!(request.page.limit, FILES_LIMIT);
            }
            other => panic!("expected document list request, got {other:?}"),
        }
        let second = list_reply(
            vec![summary("root.md", None, 1)],
            false,
            false,
            timestamp("2026-01-02T03:04:05.006Z"),
        );
        event_loop.handle_response(request_id(2), None, document_list_response(second));
        assert!(event_loop.tree_load.is_none());
        assert!(!event_loop.state.tree.scan_complete);
        let names: Vec<String> = event_loop
            .state
            .tree
            .visible_rows()
            .iter()
            .map(|row| format!("{}{}", row.depth, row.node.name))
            .collect();
        assert_eq!(names, ["0docs", "0root.md"]);
        event_loop.state.focus = PaneId::FileTree;
        let requests = event_loop.backend.sent.len();
        let _ = event_loop.dispatch_action(Action::ExpandSelected).unwrap();
        assert_eq!(event_loop.backend.sent.len(), requests);
        let visible: Vec<String> = event_loop
            .state
            .tree
            .visible_rows()
            .iter()
            .map(|row| format!("{}{}", row.depth, row.node.name))
            .collect();
        assert_eq!(visible, ["0docs", "1a.md", "1nested", "0root.md"]);
    }

    #[test]
    fn a_changed_scan_version_restarts_pagination_from_zero() {
        let mut backend = ScriptedBackend::default();
        let mut terminal = MemoryTerminal::with_size(120, 30);
        let opts = options(None);
        let mut event_loop = EventLoop::new(&mut backend, &mut terminal, &opts).unwrap();
        event_loop.start_tree_load();
        let page = list_reply(
            vec![summary("old.md", None, 1)],
            true,
            false,
            timestamp("2026-01-02T03:04:05.006Z"),
        );
        event_loop.handle_response(request_id(1), None, document_list_response(page));
        let changed_page = list_reply(
            vec![summary("other.md", None, 1)],
            false,
            false,
            timestamp("2026-01-02T03:04:06.006Z"),
        );
        event_loop.handle_response(request_id(2), None, document_list_response(changed_page));
        assert_eq!(event_loop.backend.sent.len(), 3);
        match &event_loop.backend.sent[2] {
            UiRequest::DocumentList { request } => assert_eq!(request.page.offset, 0),
            other => panic!("expected restarted page request, got {other:?}"),
        }
        let restarted = list_reply(
            vec![summary("new.md", None, 1)],
            false,
            false,
            timestamp("2026-01-02T03:04:06.006Z"),
        );
        event_loop.handle_response(request_id(3), None, document_list_response(restarted));
        let rows = event_loop.state.tree.visible_rows();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].node.name, "new.md");
    }

    fn tree_titles(event_loop: &EventLoop<'_, ScriptedBackend, MemoryTerminal>) -> Vec<String> {
        let rows = event_loop.state.tree.visible_rows();
        let documents = rows.iter().filter_map(|row| row.node.document.as_ref());
        documents
            .map(|document| document.title.clone().unwrap_or_default())
            .collect()
    }

    /// E-09: a page with an old title arrives after the metadata of the open document.
    #[test]
    fn a_late_page_does_not_bring_back_an_old_title() {
        for is_shown in [false, true] {
            let mut backend = ScriptedBackend::default();
            let mut terminal = MemoryTerminal::with_size(120, 30);
            let opts = options(None);
            let mut event_loop = EventLoop::new(&mut backend, &mut terminal, &opts).unwrap();
            let scanned = timestamp("2026-01-02T03:04:05.006Z");
            let path: DocumentPath = "a.md".parse().unwrap();
            event_loop
                .state
                .open_document(path.clone(), ViewGeneration(0));
            if is_shown {
                event_loop
                    .state
                    .tree
                    .replace_documents(&[summary("a.md", Some("old"), 1)]);
            }
            event_loop.start_tree_load();
            let first = list_reply(
                vec![summary("a.md", Some("old"), 1)],
                true,
                true,
                scanned.clone(),
            );
            event_loop.handle_response(request_id(1), None, document_list_response(first));

            event_loop.request_metadata(&path);
            let metadata = DocumentMetadata {
                summary: summary("a.md", Some("new"), 2),
                frontmatter: BTreeMap::new(),
            };
            let metadata = BackendReply::from(Reply::success(metadata));
            let id = request_id(event_loop.backend.sent.len());
            event_loop.handle_response(id, None, UiResponse::DocumentMetadata(metadata));
            assert_eq!(tree_titles(&event_loop), ["new"]);

            let last = list_reply(vec![summary("b.md", Some("B"), 1)], false, true, scanned);
            event_loop.handle_response(request_id(2), None, document_list_response(last));
            assert!(event_loop.tree_load.is_none());
            assert_eq!(tree_titles(&event_loop), ["new", "B"], "{is_shown}");
        }
    }

    /// A state can change without a new revision. The list is shown first, and one more request for
    /// the open document decides.
    #[test]
    fn a_conflicting_state_of_the_open_document_is_asked_for_once() {
        use DocumentState::{Present, Unreadable};
        let tree_state = |event_loop: &EventLoop<'_, ScriptedBackend, MemoryTerminal>| {
            let rows = event_loop.state.tree.visible_rows();
            rows[0].node.document.as_ref().map(|found| found.state)
        };
        for is_versioned in [true, false] {
            let with_state = |state| {
                let mut found = summary("a.md", Some("A"), 1);
                found.state = state;
                found.version = found.version.filter(|_| is_versioned);
                found
            };
            let mut backend = ScriptedBackend::default();
            let mut terminal = MemoryTerminal::with_size(120, 30);
            let opts = options(None);
            let mut event_loop = EventLoop::new(&mut backend, &mut terminal, &opts).unwrap();
            let path: DocumentPath = "a.md".parse().unwrap();
            event_loop
                .state
                .open_document(path.clone(), ViewGeneration(0));
            let shown = [with_state(Unreadable)];
            event_loop.state.tree.replace_documents(&shown);
            event_loop.state.tree.reconcile_summary(shown[0].clone());
            let asked = |event_loop: &EventLoop<'_, ScriptedBackend, MemoryTerminal>| {
                let sent = event_loop.backend.sent.iter();
                sent.filter(|request| matches!(request, UiRequest::DocumentMetadata { .. }))
                    .count()
            };
            let load = |event_loop: &mut EventLoop<'_, ScriptedBackend, MemoryTerminal>, state| {
                event_loop.start_tree_load();
                let id = request_id(event_loop.backend.sent.len());
                let scanned = timestamp("2026-01-02T03:04:05.006Z");
                let list = list_reply(vec![with_state(state)], false, true, scanned);
                event_loop.handle_response(id, None, document_list_response(list));
            };
            load(&mut event_loop, Unreadable);
            assert_eq!(asked(&event_loop), 0);
            load(&mut event_loop, Present);
            assert_eq!(tree_state(&event_loop), Some(Present));
            assert_eq!(asked(&event_loop), 1);

            // The list was the older one.
            let sent = event_loop.backend.sent.len();
            let metadata = DocumentMetadata {
                summary: with_state(Unreadable),
                frontmatter: BTreeMap::new(),
            };
            let metadata = BackendReply::from(Reply::success(metadata));
            let response = UiResponse::DocumentMetadata(metadata);
            event_loop.handle_response(request_id(sent), None, response);
            assert_eq!(tree_state(&event_loop), Some(Unreadable));
            assert_eq!(event_loop.backend.sent.len(), sent);

            // Nobody asks for a document that is not open or not in the list.
            event_loop
                .state
                .open_document("b.md".parse().unwrap(), ViewGeneration(1));
            load(&mut event_loop, Present);
            assert_eq!(asked(&event_loop), 1);
        }
    }

    #[test]
    fn scan_updates_throttle_refresh_while_incomplete() {
        let mut backend = ScriptedBackend::default();
        let mut terminal = MemoryTerminal::with_size(120, 30);
        let opts = options(None);
        let mut event_loop = EventLoop::new(&mut backend, &mut terminal, &opts).unwrap();
        event_loop.start_tree_load();
        let reply = list_reply(
            vec![summary("a.md", None, 1)],
            false,
            false,
            timestamp("2026-01-02T03:04:05.006Z"),
        );
        event_loop.handle_response(request_id(1), None, document_list_response(reply));
        event_loop.tree_last_load_started = Some(Instant::now());
        let before = event_loop.backend.sent.len();
        let _ = event_loop.handle_event(BackendEvent::WorkspaceScanUpdated(
            WorkspaceScanUpdatedEvent {
                complete: false,
                documents: 1,
                failed_regions: Vec::new(),
                updated_at: timestamp("2026-01-02T03:04:06.006Z"),
            },
        ));
        assert!(event_loop.state.tree.refresh_pending);
        assert!(event_loop.tree_retry_at.is_some());
        assert!(
            !event_loop.backend.sent[before..]
                .iter()
                .any(|request| matches!(request, UiRequest::DocumentList { .. }))
        );
        event_loop.tree_last_load_started = Some(Instant::now() - Duration::from_secs(2));
        event_loop.prune_timers(Instant::now());
        assert!(event_loop.tree_load.is_some());
        assert!(
            event_loop.backend.sent[before..]
                .iter()
                .any(|request| matches!(request, UiRequest::DocumentList { .. }))
        );
    }

    #[test]
    fn context_queries_render_and_outline_and_backlink_jumps_request_spans() {
        let mut backend = ScriptedBackend::default();
        let mut terminal = MemoryTerminal::with_size(120, 30);
        let opts = options(None);
        let mut event_loop = EventLoop::new(&mut backend, &mut terminal, &opts).unwrap();
        let path: DocumentPath = "docs/a.md".parse().unwrap();
        event_loop
            .state
            .open_document(path.clone(), ViewGeneration(0));
        let _ = event_loop.start_document_queries(&path);
        assert_eq!(event_loop.backend.sent.len(), 4);
        let view_width = match &event_loop.backend.sent[3] {
            UiRequest::DocumentView { request, .. } => request.viewport.width,
            other => panic!("expected view request, got {other:?}"),
        };
        event_loop.handle_response(request_id(1), None, outline_response());
        event_loop.handle_response(request_id(2), None, backlinks_response());
        event_loop.handle_response(request_id(3), None, metadata_response("docs/a.md"));
        event_loop.handle_response(
            request_id(4),
            None,
            UiResponse::DocumentView(BackendReply::from(Reply::success(view(
                "docs/a.md",
                0,
                view_width,
                10,
            )))),
        );
        assert_eq!(event_loop.state.context.outline.nodes.len(), 1);
        assert_eq!(event_loop.state.context.backlinks.backlinks.len(), 1);
        assert_eq!(
            event_loop
                .state
                .context
                .metadata
                .frontmatter
                .as_ref()
                .unwrap()["owner"],
            Value::String("team".to_owned())
        );
        assert!(event_loop.state.document.as_ref().unwrap().view.is_some());
        event_loop.render().unwrap();
        let outline_text = buffer_text(event_loop.terminal.drawn.last().unwrap());
        assert!(outline_text.contains("Intro"));
        event_loop.state.context_tab = ContextTab::Backlinks;
        event_loop.render().unwrap();
        let backlinks_text = buffer_text(event_loop.terminal.drawn.last().unwrap());
        assert!(backlinks_text.contains("docs/src.md:4"));
        event_loop.state.context_tab = ContextTab::Metadata;
        event_loop.render().unwrap();
        let metadata_text = buffer_text(event_loop.terminal.drawn.last().unwrap());
        assert!(metadata_text.contains("owner:"));

        event_loop.state.focus = PaneId::Context;
        event_loop.state.context_tab = ContextTab::Outline;
        event_loop.state.context.outline.selected = 0;
        let before = event_loop.backend.sent.len();
        let _ = event_loop.dispatch_action(Action::OpenSelected).unwrap();
        assert_eq!(event_loop.backend.sent.len(), before + 1);
        match event_loop.backend.sent.last().unwrap() {
            UiRequest::DocumentView { request, .. } => {
                assert_eq!(request.version, Some(version(1)));
                assert_eq!(request.source_span, Some(source_span(1, 1, 6)));
            }
            other => panic!("expected outline jump view, got {other:?}"),
        }
        assert!(event_loop.state.navigation.can_go_back());

        event_loop.state.context_tab = ContextTab::Backlinks;
        event_loop.state.context.backlinks.selected = 0;
        let before = event_loop.backend.sent.len();
        let _ = event_loop.dispatch_action(Action::OpenSelected).unwrap();
        assert_eq!(event_loop.backend.sent.len(), before + 1);
        match event_loop.backend.sent.last().unwrap() {
            UiRequest::Subscribe { scopes, .. } => {
                assert_eq!(
                    scopes,
                    &[EventScope::Document("docs/src.md".parse().unwrap())]
                );
            }
            other => panic!("expected document subscription, got {other:?}"),
        }
        let subscribe_index = event_loop.backend.sent.len();
        event_loop.handle_response(
            request_id(subscribe_index),
            None,
            subscribed(
                EventScope::Document("docs/src.md".parse().unwrap()),
                "s-doc",
            ),
        );
        let view_request = event_loop
            .backend
            .sent
            .iter()
            .rev()
            .find_map(|request| match request {
                UiRequest::DocumentView { request, .. } => Some(request),
                _ => None,
            })
            .expect("a view request after the document subscription");
        assert_eq!(view_request.path.as_str(), "docs/src.md");
        assert_eq!(view_request.source_span, Some(source_span(4, 2, 8)));
    }

    #[test]
    fn document_changed_refreshes_current_view_and_context_without_listing() {
        let mut backend = ScriptedBackend::default();
        let mut terminal = MemoryTerminal::with_size(120, 30);
        let opts = options(None);
        let mut event_loop = EventLoop::new(&mut backend, &mut terminal, &opts).unwrap();
        let path: DocumentPath = "docs/a.md".parse().unwrap();
        event_loop
            .state
            .open_document(path.clone(), ViewGeneration(0));
        let _ = event_loop.start_document_queries(&path);
        let before = event_loop.backend.sent.len();
        let _ = event_loop.handle_event(BackendEvent::DocumentChanged(DocumentChangedEvent {
            path: path.clone(),
            version: Some(version(2)),
            state: DocumentState::Present,
            reason: DocumentChangedReason::Modified,
            history_state: HistoryState::Lagged,
            changed_at: timestamp("2026-01-02T03:04:05.006Z"),
        }));
        let added = &event_loop.backend.sent[before..];
        assert!(
            !added
                .iter()
                .any(|request| matches!(request, UiRequest::DocumentList { .. }))
        );
        assert!(
            added
                .iter()
                .any(|request| matches!(request, UiRequest::DocumentOutline { .. }))
        );
        assert!(
            added
                .iter()
                .any(|request| matches!(request, UiRequest::DocumentBacklinks { .. }))
        );
        assert!(
            added
                .iter()
                .any(|request| matches!(request, UiRequest::DocumentMetadata { .. }))
        );
        assert!(
            added
                .iter()
                .any(|request| matches!(request, UiRequest::DocumentView { .. }))
        );
        assert!(!event_loop.state.toasts.is_empty());
    }

    #[test]
    fn config_changed_refreshes_workspace_status_without_changing_ui_preferences() {
        let mut backend = ScriptedBackend::default();
        let mut terminal = MemoryTerminal::with_size(120, 30);
        let opts = options(None);
        let mut event_loop = EventLoop::new(&mut backend, &mut terminal, &opts).unwrap();
        let mut stale = workspace_status();
        stale.display_name = "stale".to_owned();
        stale.config_summary.sections = vec!["stale".to_owned()];
        event_loop.state.workspace_status = Some(stale);
        event_loop.state.dirty.clear();

        let theme_before = event_loop.theme.name();
        let mode_before = event_loop.state.mode;
        let focus_before = event_loop.state.focus;
        let quit = crossterm::event::Event::Key(crossterm::event::KeyEvent::new(
            crossterm::event::KeyCode::Char('q'),
            crossterm::event::KeyModifiers::NONE,
        ));
        assert!(matches!(
            event_loop.map_terminal_event(&quit),
            Some(Action::Quit)
        ));

        let changed = || {
            BackendEvent::WorkspaceConfigChanged(WorkspaceConfigChangedEvent {
                layer: ConfigLayerKind::Shared,
                sections: vec!["search".to_owned()],
                changed_paths: vec!["search.pinyin".to_owned()],
                effective_at: timestamp("2026-12-26T00:00:00.000Z"),
            })
        };
        assert!(event_loop.handle_event(changed()).is_none());
        assert_eq!(event_loop.backend.sent.len(), 1);
        assert!(matches!(
            event_loop.backend.sent.last(),
            Some(UiRequest::WorkspaceStatus)
        ));
        assert!(event_loop.state.dirty.contains(DirtyFlags::STATUS));

        // A second config event while the status query is in flight must not
        // start a duplicate request.
        assert!(event_loop.handle_event(changed()).is_none());
        assert_eq!(event_loop.backend.sent.len(), 1);

        event_loop.state.dirty.clear();
        let warning = Warning {
            code: index::warnings::PINYIN_UNSUPPORTED,
            message: "pinyin unsupported".to_owned(),
            details: None,
        };
        let reply = Reply::success(workspace_status()).with_warnings(vec![warning]);
        event_loop.handle_response(
            request_id(event_loop.backend.sent.len()),
            None,
            UiResponse::WorkspaceStatus(BackendReply::from(reply)),
        );
        let cached = event_loop
            .state
            .workspace_status
            .as_ref()
            .expect("workspace.status cache was refreshed");
        assert_eq!(cached.display_name, "test");
        assert!(cached.config_summary.sections.is_empty());
        assert!(
            event_loop
                .state
                .warnings
                .iter()
                .any(|warning| warning.code == index::warnings::PINYIN_UNSUPPORTED)
        );
        assert!(event_loop.state.dirty.contains(DirtyFlags::STATUS));

        event_loop.render().unwrap();
        let text = buffer_text(event_loop.terminal.drawn.last().unwrap());
        assert!(text.contains("[warn]"));
        assert_eq!(event_loop.theme.name(), theme_before);
        assert_eq!(event_loop.state.mode, mode_before);
        assert_eq!(event_loop.state.focus, focus_before);
        assert!(matches!(
            event_loop.map_terminal_event(&quit),
            Some(Action::Quit)
        ));
    }

    #[test]
    fn history_lag_warning_polls_workspace_status_until_recovery() {
        let mut backend = ScriptedBackend::default();
        let mut terminal = MemoryTerminal::with_size(120, 30);
        let opts = options(None);
        let mut event_loop = EventLoop::new(&mut backend, &mut terminal, &opts).unwrap();
        let warning = history_lagged_warning();
        event_loop.store_warnings(std::slice::from_ref(&warning));
        assert_eq!(
            event_loop
                .state
                .warnings
                .iter()
                .filter(|stored| stored.code == HISTORY_LAGGED)
                .count(),
            1
        );
        assert!(event_loop.history_poll_at.is_some());

        event_loop.prune_timers(Instant::now() + Duration::from_secs(1));
        assert!(
            !event_loop
                .backend
                .sent
                .iter()
                .any(|request| matches!(request, UiRequest::WorkspaceStatus))
        );

        event_loop.prune_timers(Instant::now() + Duration::from_secs(6));
        assert_eq!(
            event_loop
                .backend
                .sent
                .iter()
                .filter(|request| matches!(request, UiRequest::WorkspaceStatus))
                .count(),
            1
        );
        event_loop.handle_response(
            request_id(event_loop.backend.sent.len()),
            None,
            workspace_status_response(true),
        );
        assert_eq!(
            event_loop
                .state
                .warnings
                .iter()
                .filter(|stored| stored.code == HISTORY_LAGGED)
                .count(),
            1
        );
        assert!(event_loop.history_poll_at.is_some());

        event_loop.prune_timers(Instant::now() + Duration::from_secs(6));
        assert_eq!(
            event_loop
                .backend
                .sent
                .iter()
                .filter(|request| matches!(request, UiRequest::WorkspaceStatus))
                .count(),
            2
        );
        event_loop.handle_response(
            request_id(event_loop.backend.sent.len()),
            None,
            workspace_status_response(false),
        );
        assert!(
            !event_loop
                .state
                .warnings
                .iter()
                .any(|stored| stored.code == HISTORY_LAGGED)
        );
        assert!(event_loop.history_poll_at.is_none());

        let sent = event_loop.backend.sent.len();
        event_loop.prune_timers(Instant::now() + Duration::from_secs(20));
        assert_eq!(event_loop.backend.sent.len(), sent);
    }

    #[test]
    fn switching_documents_unsubscribes_the_old_scope() {
        let mut backend = ScriptedBackend::default();
        let mut terminal = MemoryTerminal::with_size(120, 30);
        let opts = options(None);
        let mut event_loop = EventLoop::new(&mut backend, &mut terminal, &opts).unwrap();
        let old: DocumentPath = "docs/a.md".parse().unwrap();
        let id = SubscriptionId::new("s-old").unwrap();
        event_loop.document_subscription = Some((old.clone(), id.clone()));
        event_loop.state.subscriptions.push(id.clone());
        event_loop.state.open_document(old, ViewGeneration(0));
        let _ = event_loop.open_path("docs/b.md".parse().unwrap(), true);
        assert!(matches!(
            event_loop.backend.sent.first(),
            Some(UiRequest::Unsubscribe { subscription_id }) if *subscription_id == id
        ));
        assert!(matches!(
            event_loop.backend.sent.get(1),
            Some(UiRequest::Subscribe { scopes, .. })
                if scopes == &[EventScope::Document("docs/b.md".parse().unwrap())]
        ));
        assert!(!event_loop.state.subscriptions.contains(&id));
    }

    #[test]
    fn limit_exceeded_retries_with_a_smaller_view_height() {
        let mut backend = ScriptedBackend::default();
        let mut terminal = MemoryTerminal::with_size(120, 30);
        let opts = options(None);
        let mut event_loop = EventLoop::new(&mut backend, &mut terminal, &opts).unwrap();
        let path: DocumentPath = "docs/a.md".parse().unwrap();
        event_loop
            .state
            .open_document(path.clone(), ViewGeneration(0));
        let _ = event_loop.start_document_queries(&path);
        let original_height = match &event_loop.backend.sent[3] {
            UiRequest::DocumentView { request, .. } => request.viewport.height,
            other => panic!("expected view request, got {other:?}"),
        };
        let error = ErrorInfo {
            code: mdctrl_protocol::base::error::LIMIT_EXCEEDED,
            message: "too many view lines".to_owned(),
            retryable: false,
            details: None,
            hint: None,
        };
        event_loop.handle_response(
            request_id(4),
            None,
            UiResponse::DocumentView(BackendReply::from(Reply::failure(error))),
        );
        assert_eq!(event_loop.backend.sent.len(), 5);
        match event_loop.backend.sent.last().unwrap() {
            UiRequest::DocumentView { request, .. } => {
                assert_eq!(request.viewport.height, (original_height / 2).max(1));
            }
            other => panic!("expected a retried view request, got {other:?}"),
        }
    }

    #[test]
    fn scrolling_back_uses_the_view_cache_without_a_request() {
        let mut backend = ScriptedBackend::default();
        let mut terminal = MemoryTerminal::with_size(120, 30);
        let opts = options(None);
        let mut event_loop = EventLoop::new(&mut backend, &mut terminal, &opts).unwrap();
        let path: DocumentPath = "docs/a.md".parse().unwrap();
        event_loop
            .state
            .open_document(path.clone(), ViewGeneration(0));
        let _ = event_loop.start_document_queries(&path);
        let (width, height) = match &event_loop.backend.sent[3] {
            UiRequest::DocumentView { request, .. } => {
                (request.viewport.width, request.viewport.height)
            }
            other => panic!("expected view request, got {other:?}"),
        };
        event_loop.handle_response(
            request_id(4),
            None,
            UiResponse::DocumentView(BackendReply::from(Reply::success(view(
                "docs/a.md",
                0,
                width,
                height,
            )))),
        );
        event_loop.state.focus = PaneId::Document;
        let before = event_loop.backend.sent.len();
        let _ = event_loop
            .dispatch_action(Action::MoveSelection { delta: 1 })
            .unwrap();
        assert_eq!(event_loop.backend.sent.len(), before + 1);
        match event_loop.backend.sent.last().unwrap() {
            UiRequest::DocumentView { request, .. } => {
                assert_eq!(request.viewport.start_line, 1);
                assert_eq!(request.version, Some(version(1)));
            }
            other => panic!("expected exact scroll request, got {other:?}"),
        }
        let scroll_request = event_loop.backend.sent.len();
        event_loop.handle_response(
            request_id(scroll_request),
            None,
            UiResponse::DocumentView(BackendReply::from(Reply::success(view(
                "docs/a.md",
                1,
                width,
                height,
            )))),
        );
        let after_scroll = event_loop.backend.sent.len();
        let _ = event_loop
            .dispatch_action(Action::MoveSelection { delta: -1 })
            .unwrap();
        assert_eq!(event_loop.backend.sent.len(), after_scroll);
        assert_eq!(
            event_loop
                .state
                .document
                .as_ref()
                .and_then(|document| document.view.as_ref())
                .unwrap()
                .viewport
                .start_line,
            0
        );
    }

    #[test]
    fn outline_version_mismatch_refetches_and_relocates_the_anchor() {
        let mut backend = ScriptedBackend::default();
        let mut terminal = MemoryTerminal::with_size(120, 30);
        let opts = options(None);
        let mut event_loop = EventLoop::new(&mut backend, &mut terminal, &opts).unwrap();
        let path: DocumentPath = "docs/a.md".parse().unwrap();
        event_loop
            .state
            .open_document(path.clone(), ViewGeneration(0));
        let _ = event_loop.start_document_queries(&path);
        event_loop.handle_response(request_id(1), None, outline_response());
        event_loop.state.focus = PaneId::Context;
        event_loop.state.context_tab = ContextTab::Outline;
        let _ = event_loop.dispatch_action(Action::OpenSelected).unwrap();
        let first_jump = event_loop.backend.sent.len();
        let version_mismatch = ErrorInfo {
            code: document::errors::VERSION_MISMATCH,
            message: "version mismatch".to_owned(),
            retryable: false,
            details: None,
            hint: None,
        };
        event_loop.handle_response(
            request_id(first_jump),
            None,
            UiResponse::DocumentView(BackendReply::from(Reply::failure(version_mismatch))),
        );
        assert!(matches!(
            event_loop.backend.sent.last(),
            Some(UiRequest::DocumentOutline { path: pending }) if pending == &path
        ));
        let outline_request = event_loop.backend.sent.len();
        event_loop.handle_response(
            request_id(outline_request),
            None,
            UiResponse::DocumentOutline(BackendReply::from(Reply::success(DocumentOutline {
                version: version(2),
                nodes: vec![OutlineNode {
                    level: 1,
                    title: "Intro".to_owned(),
                    anchor: AnchorId::new("intro").unwrap(),
                    block_id: None,
                    source_span: source_span(1, 1, 6),
                }],
            }))),
        );
        match event_loop.backend.sent.last().unwrap() {
            UiRequest::DocumentView { request, .. } => {
                assert_eq!(request.version, Some(version(2)));
                assert_eq!(request.source_span, Some(source_span(1, 1, 6)));
            }
            other => panic!("expected relocated view request, got {other:?}"),
        }
    }

    #[test]
    fn tree_and_context_text_is_display_safe() {
        let mut backend = ScriptedBackend::default();
        let mut terminal = MemoryTerminal::with_size(120, 30);
        let opts = options(None);
        let mut event_loop = EventLoop::new(&mut backend, &mut terminal, &opts).unwrap();
        event_loop.start_tree_load();
        let reply = list_reply(
            vec![summary("docs/a.md", Some("bad\u{1b}[31m"), 1)],
            false,
            true,
            timestamp("2026-01-02T03:04:05.006Z"),
        );
        event_loop.handle_response(request_id(1), None, document_list_response(reply));
        event_loop.state.focus = PaneId::FileTree;
        let _ = event_loop.dispatch_action(Action::ExpandSelected).unwrap();
        let _ = event_loop
            .dispatch_action(Action::MoveSelection { delta: 1 })
            .unwrap();
        event_loop.render().unwrap();
        let text = buffer_text(event_loop.terminal.drawn.last().unwrap());
        assert!(text.contains("\u{FFFD}"));
        assert!(!text.contains('\u{1b}'));
    }

    #[test]
    fn search_debounces_discards_stale_and_opens_at_first_highlight() {
        let mut backend = ScriptedBackend::default();
        let mut terminal = MemoryTerminal::with_size(120, 30);
        let opts = options(None);
        let mut event_loop = EventLoop::new(&mut backend, &mut terminal, &opts).unwrap();
        event_loop.state.path = Some("docs/original.md".parse().unwrap());
        event_loop
            .dispatch_action(Action::StartSearch(SearchKind::FullText))
            .unwrap();
        event_loop
            .dispatch_action(Action::SearchInput(TextInputEvent::Insert('中')))
            .unwrap();
        event_loop
            .dispatch_action(Action::SearchInput(TextInputEvent::Insert('文')))
            .unwrap();
        assert!(event_loop.backend.sent.is_empty());
        event_loop.prune_timers(Instant::now() + Duration::from_millis(250));
        assert_eq!(event_loop.backend.sent.len(), 1);
        match &event_loop.backend.sent[0] {
            UiRequest::SearchQuery { request } => {
                assert_eq!(request.query, "中文");
                assert_eq!(request.path, None);
                assert_eq!(request.page.offset, 0);
                assert_eq!(request.page.limit, SEARCH_PAGE_SIZE);
            }
            other => panic!("expected a search query, got {other:?}"),
        }

        event_loop
            .dispatch_action(Action::SearchInput(TextInputEvent::Insert('x')))
            .unwrap();
        assert_eq!(event_loop.backend.cancelled, vec![request_id(1)]);
        event_loop.handle_response(
            request_id(1),
            None,
            search_query_response(
                vec![search_hit(
                    "docs/stale.md",
                    None,
                    "stale",
                    1,
                    vec![source_span(1, 1, 2)],
                )],
                false,
                1,
            ),
        );
        assert!(event_loop.state.search.as_ref().unwrap().hits.is_empty());

        event_loop.prune_timers(Instant::now() + Duration::from_millis(250));
        assert_eq!(event_loop.backend.sent.len(), 2);
        match &event_loop.backend.sent[1] {
            UiRequest::SearchQuery { request } => assert_eq!(request.query, "中文x"),
            other => panic!("expected a second search query, got {other:?}"),
        }
        let highlighted = source_span(6, 2, 5);
        event_loop.handle_response(
            request_id(2),
            None,
            search_query_response(
                vec![search_hit(
                    "docs/hit.md",
                    Some("Hit\u{1b}"),
                    "safe\u{1b}[31m",
                    5,
                    vec![highlighted, source_span(5, 1, 2)],
                )],
                true,
                7,
            ),
        );
        let session = event_loop.state.search.as_ref().unwrap();
        assert_eq!(session.hits.len(), 1);
        assert_eq!(session.index_version, Some(IndexVersion(7)));
        assert_eq!(
            session.selected_hit().unwrap().jump_span(),
            Some(highlighted)
        );
        event_loop.render().unwrap();
        let text = buffer_text(event_loop.terminal.drawn.last().unwrap());
        assert!(text.contains("index v7"));
        assert!(text.contains("truncated"));
        assert!(text.contains("safe\u{FFFD}"));
        assert!(!text.contains('\u{1b}'));

        event_loop.dispatch_action(Action::SearchConfirm).unwrap();
        assert_eq!(event_loop.state.mode, InputMode::Normal);
        assert_eq!(
            event_loop.state.path.as_ref().unwrap().as_ref(),
            "docs/hit.md"
        );
        assert!(event_loop.state.search.is_some());
        assert!(event_loop.state.navigation.can_go_back());
        let target: DocumentPath = "docs/hit.md".parse().unwrap();
        let subscribe_id = event_loop.backend.sent.len();
        assert!(matches!(
            event_loop.backend.sent.last(),
            Some(UiRequest::Subscribe { scopes, .. })
                if scopes == &[EventScope::Document(target.clone())]
        ));
        event_loop.handle_response(
            request_id(subscribe_id),
            None,
            subscribed(EventScope::Document(target), "s-doc"),
        );
        match event_loop.backend.sent.last() {
            Some(UiRequest::DocumentView { request, .. }) => {
                assert_eq!(request.source_span, Some(highlighted));
                assert_eq!(request.viewport.start_line, 0);
            }
            other => panic!("expected a document view request, got {other:?}"),
        }
    }

    #[test]
    fn search_find_opens_start_and_unavailable_retries_after_index_ready() {
        let mut backend = ScriptedBackend::default();
        let mut terminal = MemoryTerminal::with_size(120, 30);
        let opts = options(None);
        let mut event_loop = EventLoop::new(&mut backend, &mut terminal, &opts).unwrap();
        event_loop
            .dispatch_action(Action::StartSearch(SearchKind::FileName))
            .unwrap();
        event_loop
            .dispatch_action(Action::SearchInput(TextInputEvent::Insert('f')))
            .unwrap();
        event_loop.prune_timers(Instant::now() + Duration::from_millis(250));
        match &event_loop.backend.sent[0] {
            UiRequest::SearchFind { request } => {
                assert_eq!(request.pattern, "f");
                assert_eq!(request.page.offset, 0);
            }
            other => panic!("expected a find request, got {other:?}"),
        }
        event_loop.handle_response(
            request_id(1),
            None,
            UiResponse::SearchFind(BackendReply::from(Reply::success(SearchFindReply {
                hits: vec![FindHit {
                    path: "docs/f.md".parse().unwrap(),
                    title: Some("F".to_owned()),
                    score: None,
                }],
                page: PageInfo {
                    truncated: false,
                    total: Some(1),
                },
                index_version: IndexVersion(2),
            }))),
        );
        event_loop.dispatch_action(Action::SearchConfirm).unwrap();
        let target: DocumentPath = "docs/f.md".parse().unwrap();
        let subscribe_id = event_loop.backend.sent.len();
        event_loop.handle_response(
            request_id(subscribe_id),
            None,
            subscribed(EventScope::Document(target), "s-find"),
        );
        match event_loop.backend.sent.last() {
            Some(UiRequest::DocumentView { request, .. }) => {
                assert_eq!(request.source_span, None);
                assert_eq!(request.viewport.start_line, 0);
            }
            other => panic!("expected a document view request, got {other:?}"),
        }

        let mut backend = ScriptedBackend::default();
        let mut terminal = MemoryTerminal::with_size(120, 30);
        let mut event_loop = EventLoop::new(&mut backend, &mut terminal, &opts).unwrap();
        event_loop.state.path = Some("docs/keep.md".parse().unwrap());
        event_loop
            .dispatch_action(Action::StartSearch(SearchKind::FullText))
            .unwrap();
        event_loop
            .dispatch_action(Action::SearchInput(TextInputEvent::Insert('q')))
            .unwrap();
        event_loop.prune_timers(Instant::now() + Duration::from_millis(250));
        event_loop.handle_response(
            request_id(1),
            None,
            UiResponse::SearchQuery(BackendReply::from(Reply::failure(error(
                index::errors::UNAVAILABLE,
                "no usable index",
            )))),
        );
        let session = event_loop.state.search.as_ref().unwrap();
        assert!(session.retry_on_index);
        assert!(session.hits.is_empty());
        assert_eq!(
            event_loop.state.path.as_ref().unwrap().as_ref(),
            "docs/keep.md"
        );
        event_loop.render().unwrap();
        let text = buffer_text(event_loop.terminal.drawn.last().unwrap());
        assert!(text.contains("Index unavailable"));
        assert!(!text.contains("No results"));

        event_loop.send_index_status();
        assert!(matches!(
            event_loop.backend.sent.last(),
            Some(UiRequest::IndexStatus)
        ));
        event_loop.handle_response(
            request_id(2),
            None,
            index_status_response(index_status(IndexState::Ready, None, 2, 3)),
        );
        assert_eq!(event_loop.backend.sent.len(), 3);
        match &event_loop.backend.sent[2] {
            UiRequest::SearchQuery { request } => assert_eq!(request.query, "q"),
            other => panic!("expected a retried query, got {other:?}"),
        }
        event_loop.handle_response(
            request_id(3),
            None,
            search_query_response(
                vec![search_hit("docs/retry.md", None, "retry", 2, vec![])],
                false,
                2,
            ),
        );
        assert!(!event_loop.state.search.as_ref().unwrap().retry_on_index);
        assert_eq!(event_loop.state.search.as_ref().unwrap().hits.len(), 1);
        event_loop.dispatch_action(Action::SearchConfirm).unwrap();
        let target: DocumentPath = "docs/retry.md".parse().unwrap();
        let subscribe_id = event_loop.backend.sent.len();
        event_loop.handle_response(
            request_id(subscribe_id),
            None,
            subscribed(EventScope::Document(target), "s-retry"),
        );
        match event_loop.backend.sent.last() {
            Some(UiRequest::DocumentView { request, .. }) => {
                assert_eq!(request.source_span, None);
                assert_eq!(request.viewport.start_line, 0);
            }
            other => panic!("expected a document view request, got {other:?}"),
        }
    }

    #[test]
    fn search_pinyin_warning_keeps_results_and_pagination_uses_offsets() {
        let mut backend = ScriptedBackend::default();
        let mut terminal = MemoryTerminal::with_size(120, 30);
        let opts = options(None);
        let mut event_loop = EventLoop::new(&mut backend, &mut terminal, &opts).unwrap();
        event_loop.state.path = Some("docs/keep.md".parse().unwrap());
        event_loop
            .dispatch_action(Action::StartSearch(SearchKind::FullText))
            .unwrap();
        event_loop
            .dispatch_action(Action::SearchInput(TextInputEvent::Insert('中')))
            .unwrap();
        event_loop.prune_timers(Instant::now() + Duration::from_millis(250));
        let warning = Warning {
            code: index::warnings::PINYIN_UNSUPPORTED,
            message: "pinyin unsupported".to_owned(),
            details: None,
        };
        event_loop.handle_response(
            request_id(1),
            None,
            UiResponse::SearchQuery(BackendReply::from(
                Reply::success(SearchQueryReply {
                    hits: vec![
                        search_hit("docs/a.md", None, "一", 1, vec![source_span(1, 1, 2)]),
                        search_hit("docs/b.md", None, "二", 2, vec![source_span(2, 1, 2)]),
                    ],
                    page: PageInfo {
                        truncated: true,
                        total: Some(4),
                    },
                    index_version: IndexVersion(3),
                })
                .with_warnings(vec![warning]),
            )),
        );
        let session = event_loop.state.search.as_ref().unwrap();
        assert_eq!(session.hits.len(), 2);
        assert!(session.error.is_none());
        assert!(
            event_loop
                .state
                .warnings
                .iter()
                .any(|warning| warning.code == index::warnings::PINYIN_UNSUPPORTED)
        );

        event_loop
            .dispatch_action(Action::SearchPage { delta: 1 })
            .unwrap();
        assert_eq!(event_loop.backend.sent.len(), 2);
        match &event_loop.backend.sent[1] {
            UiRequest::SearchQuery { request } => {
                assert_eq!(request.page.offset, 2);
                assert_eq!(request.page.limit, SEARCH_PAGE_SIZE);
            }
            other => panic!("expected next page request, got {other:?}"),
        }
        event_loop.handle_response(
            request_id(2),
            None,
            search_query_response(
                vec![search_hit(
                    "docs/c.md",
                    None,
                    "三",
                    3,
                    vec![source_span(3, 1, 2)],
                )],
                false,
                3,
            ),
        );
        event_loop
            .dispatch_action(Action::SearchPage { delta: -1 })
            .unwrap();
        match &event_loop.backend.sent[2] {
            UiRequest::SearchQuery { request } => assert_eq!(request.page.offset, 0),
            other => panic!("expected previous page request, got {other:?}"),
        }
        event_loop.dispatch_action(Action::SearchCancel).unwrap();
        assert_eq!(event_loop.state.mode, InputMode::Normal);
        assert!(event_loop.state.search.is_none());
        assert_eq!(
            event_loop.state.path.as_ref().unwrap().as_ref(),
            "docs/keep.md"
        );
        assert!(event_loop.backend.cancelled.contains(&request_id(3)));
    }

    #[test]
    fn index_panel_auto_build_has_no_cancel_and_manual_job_runs_to_terminal() {
        let mut backend = ScriptedBackend::default();
        let mut terminal = MemoryTerminal::with_size(120, 30);
        let opts = options(None);
        let mut event_loop = EventLoop::new(&mut backend, &mut terminal, &opts).unwrap();
        event_loop.dispatch_action(Action::OpenIndexPanel).unwrap();
        assert!(matches!(
            event_loop.backend.sent.last(),
            Some(UiRequest::IndexStatus)
        ));
        event_loop.handle_response(
            request_id(1),
            None,
            index_status_response(index_status(
                IndexState::Missing,
                Some(index_task(IndexTaskKind::Building, "auto-1", 2, 10)),
                0,
                0,
            )),
        );
        assert!(event_loop.state.index.cancelable_job().is_none());
        assert!(event_loop.state.index.manual_jobs.is_empty());
        assert!(
            event_loop
                .state
                .index
                .active_task()
                .is_some_and(|task| task.job_id.as_ref() == "auto-1")
        );
        event_loop.render().unwrap();
        let text = buffer_text(event_loop.terminal.drawn.last().unwrap());
        assert!(text.contains("State: missing"));
        assert!(text.contains("building"));
        assert!(text.contains("auto-1"));
        assert!(text.contains("2/10"));
        assert!(!text.to_lowercase().contains("cancel"));
        event_loop.dispatch_action(Action::IndexCancelJob).unwrap();
        assert!(
            !event_loop
                .backend
                .sent
                .iter()
                .any(|request| matches!(request, UiRequest::JobCancel { .. }))
        );

        event_loop.dispatch_action(Action::IndexUpdate).unwrap();
        assert_eq!(event_loop.backend.sent.len(), 2);
        let update_key = match &event_loop.backend.sent[1] {
            UiRequest::IndexUpdate {
                paths,
                idempotency_key,
            } => {
                assert!(paths.is_none());
                assert_eq!(idempotency_key, "tui-update-1");
                idempotency_key.clone()
            }
            other => panic!("expected an index update request, got {other:?}"),
        };
        event_loop.handle_response(request_id(2), None, accepted_response("man-1"));
        let job_id = JobId::new("man-1").unwrap();
        assert!(event_loop.state.index.manual_jobs.contains_key(&job_id));
        assert!(event_loop.state.index.cancelable_job().is_some());
        assert!(!update_key.is_empty());
        assert!(matches!(
            event_loop.backend.sent.last(),
            Some(UiRequest::Subscribe { scopes, .. })
                if scopes == &[EventScope::Job(job_id.clone())]
        ));
        let subscribe_id = event_loop.backend.sent.len();
        event_loop.handle_response(
            request_id(subscribe_id),
            None,
            subscribed(EventScope::Job(job_id.clone()), "s-job"),
        );
        assert!(matches!(
            event_loop.backend.sent.last(),
            Some(UiRequest::JobStatus { job_id: queried }) if queried == &job_id
        ));
        let status_id = event_loop.backend.sent.len();
        event_loop.handle_response(
            request_id(status_id),
            None,
            job_info_response(index_task_view("man-1", JobState::Running, 1, 3)),
        );
        assert_eq!(
            event_loop
                .state
                .index
                .manual_jobs
                .get(&job_id)
                .unwrap()
                .state,
            JobState::Running
        );
        event_loop.render().unwrap();
        let text = buffer_text(event_loop.terminal.drawn.last().unwrap());
        assert!(text.contains("cancel manual job man-1"));

        let coverage = event_loop
            .state
            .index
            .status
            .as_ref()
            .unwrap()
            .coverage
            .clone();
        let result = IndexJobResult {
            state: IndexState::Ready,
            index_version: IndexVersion(5),
            updated: 2,
            skipped: 1,
            errors: 0,
            coverage,
        };
        let mut completed = index_task_view("man-1", JobState::Succeeded, 3, 3);
        completed.result = Some(mdctrl_protocol::codec::encode_value(&result).unwrap());
        let before_terminal = event_loop.backend.sent.len();
        event_loop.handle_event(BackendEvent::Job(JobEvent::Completed(completed)));
        let added = &event_loop.backend.sent[before_terminal..];
        assert!(added.iter().any(|request| matches!(
            request,
            UiRequest::Unsubscribe { subscription_id }
                if *subscription_id == SubscriptionId::new("s-job").unwrap()
        )));
        assert!(
            added
                .iter()
                .any(|request| matches!(request, UiRequest::IndexStatus))
        );
        assert_eq!(
            event_loop
                .state
                .index
                .manual_jobs
                .get(&job_id)
                .unwrap()
                .state,
            JobState::Succeeded
        );
        assert!(event_loop.state.index.cancelable_job().is_none());
        assert!(event_loop.state.index.last_result.is_some());
        event_loop.handle_event(BackendEvent::Job(JobEvent::Progress(index_task_view(
            "man-1",
            JobState::Running,
            9,
            10,
        ))));
        assert_eq!(
            event_loop
                .state
                .index
                .manual_jobs
                .get(&job_id)
                .unwrap()
                .state,
            JobState::Succeeded
        );
        let status_request = event_loop.backend.sent.len();
        event_loop.handle_response(
            request_id(status_request),
            None,
            index_status_response(index_status(IndexState::Ready, None, 5, 10)),
        );
        event_loop.render().unwrap();
        let text = buffer_text(event_loop.terminal.drawn.last().unwrap());
        assert!(text.contains("State: ready"));
        assert!(text.contains("Version 5"));
        assert!(text.contains("Documents 10"));
        assert!(!text.contains("cancel manual job"));
    }

    #[test]
    fn index_resync_queries_manual_jobs_only_and_clears_missing_ones() {
        let mut backend = ScriptedBackend::default();
        let mut terminal = MemoryTerminal::with_size(120, 30);
        let opts = options(None);
        let mut event_loop = EventLoop::new(&mut backend, &mut terminal, &opts).unwrap();
        event_loop.dispatch_action(Action::OpenIndexPanel).unwrap();
        event_loop.handle_response(
            request_id(1),
            None,
            index_status_response(index_status(
                IndexState::Stale,
                Some(index_task(IndexTaskKind::Rebuilding, "auto-1", 1, 4)),
                2,
                1,
            )),
        );
        event_loop.dispatch_action(Action::IndexUpdate).unwrap();
        event_loop.handle_response(request_id(2), None, accepted_response("man-1"));
        let job_id = JobId::new("man-1").unwrap();
        let subscribe_id = event_loop.backend.sent.len();
        event_loop.handle_response(
            request_id(subscribe_id),
            None,
            subscribed(EventScope::Job(job_id.clone()), "s-resync"),
        );
        let status_id = event_loop.backend.sent.len();
        event_loop.handle_response(
            request_id(status_id),
            None,
            job_info_response(index_task_view("man-1", JobState::Running, 1, 2)),
        );
        let before = event_loop.backend.sent.len();
        event_loop.handle_event(BackendEvent::ResyncRequired {
            scopes: vec![
                EventScope::Job(JobId::new("auto-1").unwrap()),
                EventScope::Job(job_id.clone()),
            ],
        });
        let added = &event_loop.backend.sent[before..];
        match added.first() {
            Some(UiRequest::JobStatus { job_id: queried }) => assert_eq!(queried, &job_id),
            other => panic!("expected a job status request, got {other:?}"),
        }
        assert_eq!(
            added
                .iter()
                .filter(|request| matches!(request, UiRequest::JobStatus { .. }))
                .count(),
            1
        );
        assert!(
            !added
                .iter()
                .any(|request| matches!(request, UiRequest::JobStatus { job_id } if job_id.as_ref() == "auto-1"))
        );
        assert!(
            event_loop
                .state
                .index
                .active_task()
                .is_some_and(|task| task.job_id.as_ref() == "auto-1")
        );
        let resync_status_id = event_loop.backend.sent.len();
        event_loop.handle_response(
            request_id(before + 1),
            None,
            UiResponse::JobInfo(BackendReply::from(Reply::failure(error(
                mdctrl_protocol::runtime::errors::JOB_NOT_FOUND,
                "job unknown",
            )))),
        );
        assert!(!event_loop.state.index.manual_jobs.contains_key(&job_id));
        assert!(!event_loop.accepted_jobs.contains(&job_id));
        assert_eq!(event_loop.backend.sent.len(), resync_status_id + 1);
    }

    #[derive(Default)]
    struct TimeoutOnceBackend {
        inner: ScriptedBackend,
        fail_next: bool,
        attempted_keys: Vec<String>,
    }

    impl Backend for TimeoutOnceBackend {
        fn send(&mut self, request: UiRequest) -> Result<RequestId, BackendError> {
            match &request {
                UiRequest::IndexUpdate {
                    idempotency_key, ..
                }
                | UiRequest::IndexRebuild { idempotency_key } => {
                    self.attempted_keys.push(idempotency_key.clone());
                }
                _ => {}
            }
            if self.fail_next {
                self.fail_next = false;
                return Err(BackendError::Protocol(error(
                    mdctrl_protocol::runtime::errors::TIMEOUT,
                    "local wait timed out",
                )));
            }
            self.inner.send(request)
        }

        fn poll(&mut self, timeout: Duration) -> Result<Option<BackendMessage>, BackendError> {
            self.inner.poll(timeout)
        }

        fn cancel(&mut self, id: RequestId) -> Result<(), BackendError> {
            self.inner.cancel(id)
        }

        fn close(&mut self) -> Result<(), BackendError> {
            self.inner.close()
        }
    }

    #[test]
    fn index_local_timeout_retries_once_with_same_key() {
        let mut backend = TimeoutOnceBackend {
            fail_next: true,
            ..TimeoutOnceBackend::default()
        };
        let mut terminal = MemoryTerminal::with_size(120, 30);
        let opts = options(None);
        let mut event_loop = EventLoop::new(&mut backend, &mut terminal, &opts).unwrap();
        event_loop.dispatch_action(Action::IndexUpdate).unwrap();
        assert_eq!(event_loop.backend.attempted_keys.len(), 2);
        assert_eq!(
            event_loop.backend.attempted_keys[0],
            event_loop.backend.attempted_keys[1]
        );
        let key = event_loop.backend.attempted_keys[0].clone();
        assert_eq!(event_loop.backend.inner.sent.len(), 1);
        match &event_loop.backend.inner.sent[0] {
            UiRequest::IndexUpdate {
                idempotency_key, ..
            } => assert_eq!(idempotency_key, &key),
            other => panic!("expected an index update, got {other:?}"),
        }
        event_loop.handle_response(request_id(1), None, accepted_response("man-1"));
        assert_eq!(event_loop.state.index.manual_jobs.len(), 1);
        assert_eq!(event_loop.backend.inner.sent.len(), 2);
    }

    #[test]
    fn index_rebuild_confirms_and_failure_keeps_old_results() {
        let mut backend = ScriptedBackend::default();
        let mut terminal = MemoryTerminal::with_size(120, 30);
        let opts = options(None);
        let mut event_loop = EventLoop::new(&mut backend, &mut terminal, &opts).unwrap();
        event_loop
            .dispatch_action(Action::StartSearch(SearchKind::FullText))
            .unwrap();
        event_loop
            .dispatch_action(Action::SearchInput(TextInputEvent::Insert('q')))
            .unwrap();
        event_loop.prune_timers(Instant::now() + Duration::from_millis(250));
        event_loop.handle_response(
            request_id(1),
            None,
            search_query_response(
                vec![search_hit("docs/old.md", None, "old", 1, vec![])],
                false,
                1,
            ),
        );
        event_loop.dispatch_action(Action::OpenIndexPanel).unwrap();
        event_loop.handle_response(
            request_id(2),
            None,
            index_status_response(index_status(IndexState::Ready, None, 1, 1)),
        );
        event_loop
            .dispatch_action(Action::IndexRebuildRequest)
            .unwrap();
        assert_eq!(
            event_loop.state.mode,
            InputMode::Confirm(ConfirmKind::RebuildIndex)
        );
        let before_cancel = event_loop.backend.sent.len();
        event_loop.dispatch_action(Action::Confirm(false)).unwrap();
        assert_eq!(event_loop.backend.sent.len(), before_cancel);
        assert_eq!(event_loop.state.mode, InputMode::IndexPanel);
        event_loop
            .dispatch_action(Action::IndexRebuildRequest)
            .unwrap();
        event_loop.dispatch_action(Action::Confirm(true)).unwrap();
        match event_loop.backend.sent.last() {
            Some(UiRequest::IndexRebuild { idempotency_key }) => {
                assert_eq!(idempotency_key, "tui-rebuild-1");
            }
            other => panic!("expected a rebuild request, got {other:?}"),
        }
        let accepted_id = event_loop.backend.sent.len();
        event_loop.handle_response(request_id(accepted_id), None, accepted_response("man-r"));
        let job_id = JobId::new("man-r").unwrap();
        let subscribe_id = event_loop.backend.sent.len();
        event_loop.handle_response(
            request_id(subscribe_id),
            None,
            subscribed(EventScope::Job(job_id.clone()), "s-r"),
        );
        let before_fail = event_loop.backend.sent.len();
        event_loop.handle_event(BackendEvent::Job(JobEvent::Failed(index_task_view(
            "man-r",
            JobState::Failed,
            1,
            2,
        ))));
        let added = &event_loop.backend.sent[before_fail..];
        assert!(
            !added
                .iter()
                .any(|request| matches!(request, UiRequest::SearchQuery { .. }))
        );
        assert!(
            added
                .iter()
                .any(|request| matches!(request, UiRequest::IndexStatus))
        );
        assert_eq!(event_loop.state.search.as_ref().unwrap().hits.len(), 1);
        assert_eq!(
            event_loop
                .state
                .index
                .manual_jobs
                .get(&job_id)
                .unwrap()
                .state,
            JobState::Failed
        );
        assert!(event_loop.state.index.last_result.is_none());
        event_loop.handle_event(BackendEvent::IndexFailed(
            mdctrl_protocol::domain::index::IndexFailedEvent {
                job_id: Some(job_id),
                error: error(index::errors::FAILED, "rebuild failed"),
            },
        ));
        assert_eq!(event_loop.state.search.as_ref().unwrap().hits.len(), 1);
        assert!(
            event_loop
                .state
                .status_message
                .as_deref()
                .is_some_and(|message| message.contains("index.failed"))
        );
    }

    #[test]
    fn index_busy_reports_existing_task_and_has_no_cancel_entry() {
        let mut backend = ScriptedBackend::default();
        let mut terminal = MemoryTerminal::with_size(120, 30);
        let opts = options(None);
        let mut event_loop = EventLoop::new(&mut backend, &mut terminal, &opts).unwrap();
        event_loop.dispatch_action(Action::OpenIndexPanel).unwrap();
        event_loop.handle_response(
            request_id(1),
            None,
            index_status_response(index_status(
                IndexState::Missing,
                Some(index_task(IndexTaskKind::Building, "auto-1", 1, 5)),
                0,
                0,
            )),
        );
        event_loop.dispatch_action(Action::IndexUpdate).unwrap();
        event_loop.handle_response(
            request_id(2),
            None,
            UiResponse::JobAccepted(BackendReply::from(Reply::failure(error(
                index::errors::BUSY,
                "another task is running",
            )))),
        );
        assert!(event_loop.state.index.manual_jobs.is_empty());
        assert_eq!(
            event_loop.state.index.error.as_ref().unwrap().code,
            index::errors::BUSY
        );
        assert!(matches!(
            event_loop.backend.sent.last(),
            Some(UiRequest::IndexStatus)
        ));
        event_loop.handle_response(
            request_id(3),
            None,
            index_status_response(index_status(
                IndexState::Stale,
                Some(index_task(IndexTaskKind::Updating, "auto-9", 3, 4)),
                1,
                2,
            )),
        );
        event_loop.render().unwrap();
        let text = buffer_text(event_loop.terminal.drawn.last().unwrap());
        assert!(text.contains("updating"));
        assert!(text.contains("auto-9"));
        assert!(!text.to_lowercase().contains("cancel"));
        event_loop.dispatch_action(Action::IndexCancelJob).unwrap();
        assert!(
            !event_loop
                .backend
                .sent
                .iter()
                .any(|request| matches!(request, UiRequest::JobCancel { .. }))
        );
    }

    #[test]
    fn index_updated_discards_old_search_results_and_requeries() {
        let mut backend = ScriptedBackend::default();
        let mut terminal = MemoryTerminal::with_size(120, 30);
        let opts = options(None);
        let mut event_loop = EventLoop::new(&mut backend, &mut terminal, &opts).unwrap();
        event_loop
            .dispatch_action(Action::StartSearch(SearchKind::FullText))
            .unwrap();
        event_loop
            .dispatch_action(Action::SearchInput(TextInputEvent::Insert('q')))
            .unwrap();
        event_loop.prune_timers(Instant::now() + Duration::from_millis(250));
        event_loop.handle_response(
            request_id(1),
            None,
            search_query_response(
                vec![search_hit("docs/a.md", None, "old", 1, vec![])],
                false,
                1,
            ),
        );
        assert_eq!(event_loop.state.search.as_ref().unwrap().hits.len(), 1);
        let coverage = event_loop.state.index.status.as_ref().map_or_else(
            || IndexCoverage {
                complete: true,
                failed_regions: Vec::new(),
                updated_at: timestamp("2026-01-02T03:04:05.006Z"),
            },
            |status| status.coverage.clone(),
        );
        event_loop.handle_event(BackendEvent::IndexUpdated(IndexUpdatedEvent {
            index_version: IndexVersion(2),
            state: IndexState::Ready,
            coverage,
            updated_at: timestamp("2026-01-02T03:04:05.006Z"),
        }));
        let session = event_loop.state.search.as_ref().unwrap();
        assert!(session.hits.is_empty());
        assert!(session.index_version.is_none());
        match event_loop.backend.sent.last() {
            Some(UiRequest::SearchQuery { request }) => {
                assert_eq!(request.query, "q");
                assert_eq!(request.page.offset, 0);
            }
            other => panic!("expected a requery after index.updated, got {other:?}"),
        }
    }

    #[test]
    fn search_snippet_segments_map_source_columns_and_line_breaks() {
        let snippet = crate::state::search::SearchSnippetView {
            text: "ab\ncd".to_owned(),
            source_span: source_span(2, 1, 4),
            highlights: vec![source_span(2, 2, 3), source_span(3, 1, 2)],
        };
        let segments = snippet_segments(&snippet);
        assert!(
            segments
                .iter()
                .any(|(text, highlighted)| text == "a" && !*highlighted)
        );
        assert!(
            segments
                .iter()
                .any(|(text, highlighted)| text == "b" && *highlighted)
        );
        assert!(
            segments
                .iter()
                .any(|(text, highlighted)| text == "c" && *highlighted)
        );
        assert!(
            segments
                .iter()
                .any(|(text, highlighted)| text == "d" && !*highlighted)
        );
        assert!(source_position_in_span(2, 2, source_span(2, 2, 3)));
        assert!(!source_position_in_span(2, 3, source_span(2, 2, 3)));
    }

    #[test]
    fn index_request_in_progress_retries_same_key_after_delay() {
        let mut backend = ScriptedBackend::default();
        let mut terminal = MemoryTerminal::with_size(120, 30);
        let opts = options(None);
        let mut event_loop = EventLoop::new(&mut backend, &mut terminal, &opts).unwrap();
        event_loop.dispatch_action(Action::IndexUpdate).unwrap();
        let key = match &event_loop.backend.sent[0] {
            UiRequest::IndexUpdate {
                idempotency_key, ..
            } => idempotency_key.clone(),
            other => panic!("expected an index update, got {other:?}"),
        };
        event_loop.handle_response(
            request_id(1),
            None,
            UiResponse::JobAccepted(BackendReply::from(Reply::failure(error(
                mdctrl_protocol::runtime::errors::REQUEST_IN_PROGRESS,
                "request still running",
            )))),
        );
        assert!(event_loop.index_retry.is_some());
        assert!(event_loop.state.index.manual_jobs.is_empty());
        event_loop.prune_timers(Instant::now() + Duration::from_millis(1_100));
        assert_eq!(event_loop.backend.sent.len(), 2);
        match &event_loop.backend.sent[1] {
            UiRequest::IndexUpdate {
                idempotency_key, ..
            } => assert_eq!(idempotency_key, &key),
            other => panic!("expected a retried index update, got {other:?}"),
        }
        event_loop.handle_response(request_id(2), None, accepted_response("man-2"));
        assert_eq!(event_loop.state.index.manual_jobs.len(), 1);
    }

    fn custom_view(
        path: &str,
        start_line: u32,
        width: u32,
        height: u32,
        total_lines: u32,
        revision: u64,
        lines: Vec<ViewLine>,
    ) -> View {
        View {
            document: path.parse().unwrap(),
            version: version(revision),
            viewport: Viewport {
                start_line,
                height,
                width,
            },
            total_lines,
            lines,
            media: Vec::new(),
            diagnostics: Vec::new(),
        }
    }

    fn custom_line(spans: Vec<Span>, source_span: Option<SourceSpan>) -> ViewLine {
        ViewLine {
            block_id: BlockId::new("b1").unwrap(),
            kind: LineKind::Text,
            display_width: spans.iter().map(|span| span.display_width).sum(),
            source_span,
            media_id: None,
            spans,
        }
    }

    fn custom_text_span(
        text: &str,
        source_span: Option<SourceSpan>,
        link: Option<ViewLink>,
    ) -> Span {
        Span {
            text: text.to_owned(),
            style_token: tokens::TEXT.clone(),
            emphasis: None,
            strong: None,
            strikethrough: None,
            code: None,
            display_width: text.chars().count() as u32,
            source_span,
            anchor: None,
            link,
        }
    }

    fn document_link(target: &str) -> ViewLink {
        ViewLink {
            target: target.to_owned(),
            kind: LinkKind::Document,
            anchor: None,
            resolved_path: Some(target.parse().unwrap()),
        }
    }

    #[test]
    fn search_hit_verification_switches_to_metadata_when_frontmatter_matches() {
        let mut backend = ScriptedBackend::default();
        let mut terminal = MemoryTerminal::with_size(120, 30);
        let opts = options(None);
        let mut event_loop = EventLoop::new(&mut backend, &mut terminal, &opts).unwrap();
        event_loop.state.path = Some("docs/original.md".parse().unwrap());
        event_loop
            .dispatch_action(Action::StartSearch(SearchKind::FullText))
            .unwrap();
        event_loop
            .dispatch_action(Action::SearchInput(TextInputEvent::Insert('o')))
            .unwrap();
        event_loop.prune_timers(Instant::now() + Duration::from_millis(250));
        event_loop.handle_response(
            request_id(1),
            None,
            search_query_response(
                vec![search_hit(
                    "docs/a.md",
                    Some("A"),
                    "owner: team",
                    1,
                    vec![source_span(1, 1, 6)],
                )],
                false,
                1,
            ),
        );
        event_loop.dispatch_action(Action::SearchConfirm).unwrap();
        let target: DocumentPath = "docs/a.md".parse().unwrap();
        let subscribe_id = event_loop.backend.sent.len();
        assert_eq!(subscribe_id, 2);
        event_loop.handle_response(
            request_id(subscribe_id),
            None,
            subscribed(EventScope::Document(target), "s-doc"),
        );
        let metadata_id = event_loop
            .backend
            .sent
            .iter()
            .position(|request| matches!(request, UiRequest::DocumentMetadata { .. }))
            .map(|index| request_id(index + 1))
            .unwrap();
        let (view_width, view_height) = match event_loop.backend.sent.last() {
            Some(UiRequest::DocumentView { request, .. }) => {
                (request.viewport.width, request.viewport.height)
            }
            other => panic!("expected a document view request, got {other:?}"),
        };
        let view_id = request_id(event_loop.backend.sent.len());
        event_loop.handle_response(
            metadata_id,
            None,
            UiResponse::DocumentMetadata(BackendReply::from(Reply::success(DocumentMetadata {
                summary: summary("docs/a.md", Some("A"), 1),
                frontmatter: BTreeMap::from([(
                    "owner".to_owned(),
                    Value::String("team".to_owned()),
                )]),
            }))),
        );
        event_loop.handle_response(
            view_id,
            None,
            UiResponse::DocumentView(BackendReply::from(Reply::success(custom_view(
                "docs/a.md",
                0,
                view_width,
                view_height,
                0,
                1,
                Vec::new(),
            )))),
        );
        assert_eq!(event_loop.state.context_tab, ContextTab::Metadata);
        assert!(
            event_loop
                .state
                .toasts
                .iter()
                .any(|toast| toast.message.contains("metadata"))
        );
        let jump = event_loop
            .state
            .document
            .as_ref()
            .unwrap()
            .jump
            .as_ref()
            .unwrap();
        assert!(jump.highlight_spans().is_empty());

        // Switching away after the metadata-hit notification must not be undone
        // by later observations of the same hit.
        event_loop.state.context_tab = ContextTab::Outline;
        event_loop.refresh_jump_from_document();
        assert_eq!(event_loop.state.context_tab, ContextTab::Outline);
    }

    #[test]
    fn a_stale_search_hit_reports_mismatch_without_highlighting() {
        let mut backend = ScriptedBackend::default();
        let mut terminal = MemoryTerminal::with_size(120, 30);
        let opts = options(None);
        let mut event_loop = EventLoop::new(&mut backend, &mut terminal, &opts).unwrap();
        let path: DocumentPath = "docs/a.md".parse().unwrap();
        event_loop
            .state
            .open_document(path.clone(), ViewGeneration(0));
        let _ = event_loop.start_document_queries(&path);
        let jump = JumpCheck::snippet(
            SearchSnippet {
                text: "a &gt; b".to_owned(),
                source_span: source_span(1, 1, 8),
                highlights: vec![source_span(1, 3, 7)],
            },
            false,
        )
        .unwrap();
        event_loop.state.document.as_mut().unwrap().jump = Some(jump);
        let (view_width, view_height) = match event_loop.backend.sent.last() {
            Some(UiRequest::DocumentView { request, .. }) => {
                (request.viewport.width, request.viewport.height)
            }
            other => panic!("expected a document view request, got {other:?}"),
        };
        let view_id = request_id(event_loop.backend.sent.len());
        let line = custom_line(
            vec![
                custom_text_span("a ", Some(source_span(1, 1, 3)), None),
                custom_text_span("<", Some(source_span(1, 3, 7)), None),
            ],
            Some(source_span(1, 1, 7)),
        );
        event_loop.handle_response(
            view_id,
            None,
            UiResponse::DocumentView(BackendReply::from(Reply::success(custom_view(
                "docs/a.md",
                0,
                view_width,
                view_height,
                1,
                1,
                vec![line],
            )))),
        );
        let jump = event_loop
            .state
            .document
            .as_ref()
            .unwrap()
            .jump
            .as_ref()
            .unwrap();
        assert!(jump.highlight_spans().is_empty());
        assert!(
            event_loop
                .state
                .toasts
                .iter()
                .any(|toast| toast.message.contains("position may have changed"))
        );
    }

    #[test]
    fn newest_status_hint_is_visible_with_an_old_message_at_40_columns() {
        let mut backend = ScriptedBackend::default();
        let mut terminal = MemoryTerminal::with_size(40, 10);
        let opts = options(None);
        let mut event_loop = EventLoop::new(&mut backend, &mut terminal, &opts).unwrap();
        event_loop.state.path = Some("docs/long/path.md".parse().unwrap());
        event_loop.state.status_message =
            Some("old message that must not hide the new hint".to_owned());
        event_loop.push_toast("hit may be in metadata; press m to view");
        event_loop.render().unwrap();
        let text = buffer_text(event_loop.terminal.drawn.last().unwrap());
        let status = text.lines().last().unwrap();
        assert!(
            status.contains("hit may be in metadata; press m to view"),
            "status={status:?}"
        );
        assert!(!status.contains("old message"), "status={status:?}");

        event_loop.state.set_status("index rebuild requested");
        assert!(event_loop.state.toasts.is_empty());
        event_loop.render().unwrap();
        let text = buffer_text(event_loop.terminal.drawn.last().unwrap());
        let status = text.lines().last().unwrap();
        assert!(
            status.contains("index rebuild requested"),
            "status={status:?}"
        );
    }

    fn status_text(event_loop: &mut EventLoop<'_, ScriptedBackend, MemoryTerminal>) -> String {
        event_loop.render().unwrap();
        let text = buffer_text(event_loop.terminal.drawn.last().unwrap());
        text.lines().last().unwrap().trim_end().to_owned()
    }

    /// Shows one line of text or links in `docs/a.md`.
    fn show_line(
        event_loop: &mut EventLoop<'_, ScriptedBackend, MemoryTerminal>,
        lines: Vec<ViewLine>,
    ) {
        let path: DocumentPath = "docs/a.md".parse().unwrap();
        let count = u32::try_from(lines.len()).unwrap();
        let mut document = DocumentViewState::new(path.clone(), ViewGeneration(1));
        document.view = Some(custom_view("docs/a.md", 0, 38, count, count, 1, lines));
        document.pending = false;
        event_loop.state.path = Some(path);
        event_loop.state.document = Some(document);
    }

    #[test]
    fn overlays_hide_the_text_below_and_cut_wide_characters_at_their_edges() {
        for (width, shift) in [(120, 0), (120, 1), (80, 0), (80, 1), (60, 0), (40, 0)] {
            let mut backend = ScriptedBackend::default();
            let mut terminal = MemoryTerminal::with_size(width, 24);
            let opts = options(None);
            let mut event_loop = EventLoop::new(&mut backend, &mut terminal, &opts).unwrap();
            let text = format!("{}{}", " ".repeat(shift), "汉".repeat(60));
            let lines =
                (0..21).map(|_| custom_line(vec![custom_text_span(&text, None, None)], None));
            show_line(&mut event_loop, lines.collect());
            let title = "汉".repeat(20);
            let documents: Vec<_> = (10..30)
                .map(|index| {
                    let name = format!("{}汉汉汉汉汉{index}.md", "x".repeat(shift));
                    summary(&name, Some(&title), 1)
                })
                .collect();
            event_loop.state.tree.replace_documents(&documents);
            event_loop
                .dispatch_action(Action::StartSearch(SearchKind::FullText))
                .unwrap();
            for character in "中文检索".chars() {
                event_loop.state.search_input.insert_char(character);
            }
            event_loop.render().unwrap();
            let buffer = event_loop.terminal.drawn.last().unwrap();
            let rect = centered_overlay((width, 24));
            let row = |y: u16, from: u16, to: u16| -> String {
                (from..to).map(|x| buffer[(x, y)].symbol()).collect()
            };
            if width == 80 {
                // Wide characters go on to the left and to the right of the box.
                assert!(row(rect.y + 1, 0, rect.x).contains('汉'));
                assert!(row(rect.y + 1, rect.right(), width).contains('汉'));
            }
            for y in rect.y + 1..rect.bottom() - 1 {
                assert_eq!(buffer[(rect.x, y)].symbol(), "│", "{width} {y}");
                assert_eq!(buffer[(rect.right() - 1, y)].symbol(), "│", "{width} {y}");
                let inner = row(y, rect.x + 1, rect.right() - 1);
                assert!(!inner.contains('汉'), "{width} {y} {inner:?}");
                // No half of a wide character is left on either side.
                if rect.x > 0 {
                    assert_ne!(buffer[(rect.x - 1, y)].symbol(), "汉", "{width} {y}");
                    let next = buffer[(rect.right(), y)].diff_option;
                    let skipped = ratatui::buffer::CellDiffOption::Skip;
                    assert_ne!(next, skipped, "{width} {y}");
                }
            }
            let query: String = row(rect.y + 1, rect.x + 1, rect.right() - 1);
            assert_eq!(query.replace(' ', ""), ">中文检索", "{width}");
        }
    }

    #[test]
    fn unavailable_backlinks_while_index_builds_keep_the_status_line() {
        let mut backend = ScriptedBackend::default();
        let mut terminal = MemoryTerminal::with_size(40, 10);
        let opts = options(None);
        let mut event_loop = EventLoop::new(&mut backend, &mut terminal, &opts).unwrap();
        show_line(&mut event_loop, Vec::new());
        event_loop.state.index.apply_status(index_status(
            IndexState::Missing,
            Some(index_task(IndexTaskKind::Building, "auto-1", 2, 10)),
            0,
            0,
        ));
        let path: DocumentPath = "docs/a.md".parse().unwrap();
        event_loop.state.context.backlinks.begin(&path);
        let id = request_id(1);
        event_loop
            .pending
            .insert(id.clone(), Pending::DocumentBacklinks { path });
        event_loop.handle_response(
            id,
            None,
            UiResponse::DocumentBacklinks(BackendReply::from(Reply::failure(error(
                index::errors::UNAVAILABLE.clone(),
                "no usable index",
            )))),
        );
        assert_eq!(
            event_loop
                .state
                .context
                .backlinks
                .error
                .as_ref()
                .map(|error| error.code.as_ref()),
            Some("index.unavailable")
        );
        assert!(event_loop.state.status_message.is_none());
        let status = status_text(&mut event_loop);
        assert!(status.contains("docs/a.md"), "{status}");
        assert!(status.contains("idx:missing"), "{status}");
        assert!(!status.contains("index.unavailable"), "{status}");
    }

    #[test]
    fn an_available_index_ends_the_message_that_it_is_not() {
        let mut backend = ScriptedBackend::default();
        let mut terminal = MemoryTerminal::with_size(40, 10);
        let opts = options(None);
        let mut event_loop = EventLoop::new(&mut backend, &mut terminal, &opts).unwrap();
        show_line(&mut event_loop, Vec::new());
        let reply = |state| index_status_response(index_status(state, None, 1, 1));
        for (state, stays) in [
            (IndexState::Missing, true),
            (IndexState::Error, true),
            (IndexState::Stale, false),
            (IndexState::Ready, false),
        ] {
            let unavailable = error(index::errors::UNAVAILABLE.clone(), "index is unavailable");
            event_loop.state.set_error(&unavailable);
            event_loop.handle_response(request_id(1), None, reply(state));
            let status = status_text(&mut event_loop);
            assert_eq!(status.contains("index.unavailable"), stays, "{status}");
            assert_eq!(status.contains("docs/a.md"), !stays, "{status}");
        }
        // Other errors, and messages that only follow this one, are kept.
        let other = error(index::errors::BUSY.clone(), "index is busy");
        event_loop.state.set_error(&other);
        event_loop.handle_response(request_id(1), None, reply(IndexState::Ready));
        assert!(status_text(&mut event_loop).contains("index.busy"));
        event_loop
            .state
            .set_error(&error(index::errors::UNAVAILABLE.clone(), "gone"));
        event_loop.state.set_status("index rebuild requested");
        event_loop.handle_response(request_id(1), None, reply(IndexState::Ready));
        assert!(status_text(&mut event_loop).contains("index rebuild requested"));
    }

    #[test]
    fn the_status_line_names_the_target_of_the_selected_link() {
        let mut backend = ScriptedBackend::default();
        let mut terminal = MemoryTerminal::with_size(40, 10);
        let opts = options(None);
        let mut event_loop = EventLoop::new(&mut backend, &mut terminal, &opts).unwrap();
        let mut section = document_link("docs/c.md");
        section.anchor = Some("part".parse().unwrap());
        let external = ViewLink {
            target: "https://e.org/\u{1b}x".to_owned(),
            kind: LinkKind::External,
            anchor: None,
            resolved_path: None,
        };
        let links = [document_link("docs/b.md"), section, external];
        let spans = links.into_iter().zip(0..).map(|(link, index)| {
            let start = index * 2 + 1;
            custom_text_span("x", Some(source_span(1, start, start + 1)), Some(link))
        });
        let line = custom_line(spans.collect(), Some(source_span(1, 1, 7)));
        show_line(&mut event_loop, vec![line]);
        event_loop.state.set_status("an old message");
        for target in ["| docs/b.md", "| docs/c.md#part", "| https://e.org/"] {
            event_loop.push_toast("an old hint");
            event_loop
                .dispatch_action(Action::SelectLink { delta: 1 })
                .unwrap();
            let status = status_text(&mut event_loop);
            assert!(status.contains(target), "{status}");
            assert!(
                !status.contains("old") && !status.contains('\u{1b}'),
                "{status}"
            );
        }
        // What the user does next speaks first, and the target ends with the selection.
        event_loop.dispatch_action(Action::ActivateLink).unwrap();
        assert!(status_text(&mut event_loop).contains("external link"));
        event_loop.dispatch_action(Action::CloseOverlay).unwrap();
        event_loop.state.clear_messages();
        assert!(!status_text(&mut event_loop).contains("e.org"));
    }

    #[test]
    fn a_hit_is_not_judged_by_the_view_that_is_about_to_be_replaced() {
        let mut backend = ScriptedBackend::default();
        let mut terminal = MemoryTerminal::with_size(120, 30);
        let opts = options(None);
        let mut event_loop = EventLoop::new(&mut backend, &mut terminal, &opts).unwrap();
        let path: DocumentPath = "docs/a.md".parse().unwrap();
        let text = |text: &str, line| {
            let span = source_span(line, 1, u32::try_from(text.chars().count()).unwrap() + 1);
            custom_line(vec![custom_text_span(text, Some(span), None)], Some(span))
        };
        show_line(&mut event_loop, vec![text("top", 1)]);
        // The hit is further down in the document that is already open.
        let hit = source_span(9, 1, 3);
        let snippet = SearchSnippet {
            text: "命中".to_owned(),
            source_span: hit,
            highlights: vec![hit],
        };
        let jump = JumpCheck::snippet(snippet, false);
        let _ = event_loop.open_path_with_jump_history(path.clone(), hit, jump, true);
        let _ = event_loop.start_document_queries(&path);
        let (at, width, height) = event_loop
            .backend
            .sent
            .iter()
            .enumerate()
            .rev()
            .find_map(|(at, request)| match request {
                UiRequest::DocumentView { request, .. } => {
                    Some((at + 1, request.viewport.width, request.viewport.height))
                }
                _ => None,
            })
            .unwrap();
        event_loop.refresh_jump_from_document();
        assert!(event_loop.state.toasts.is_empty());
        let view = custom_view("docs/a.md", 8, width, height, 9, 1, vec![text("命中", 9)]);
        event_loop.handle_response(
            request_id(at),
            None,
            UiResponse::DocumentView(BackendReply::from(Reply::success(view))),
        );
        let document = event_loop.state.document.as_ref().unwrap();
        assert!(!document.pending);
        assert_eq!(document.jump.as_ref().unwrap().highlight_spans(), [hit]);
        assert!(event_loop.state.toasts.is_empty());
        // Once it is shown, new metadata does check it again.
        let document = event_loop.state.document.as_mut().unwrap();
        document.view = Some(custom_view(
            "docs/a.md",
            8,
            width,
            height,
            9,
            2,
            vec![text("别的", 9)],
        ));
        event_loop.refresh_jump_from_document();
        assert_eq!(event_loop.state.toasts.len(), 1);
    }

    #[test]
    fn a_pane_shown_as_an_overlay_closes_once_its_target_opens() {
        for width in [80, 60, 40] {
            for tab in [ContextTab::Backlinks, ContextTab::Outline] {
                let mut backend = ScriptedBackend::default();
                let mut terminal = MemoryTerminal::with_size(width, 24);
                let opts = options(None);
                let mut event_loop = EventLoop::new(&mut backend, &mut terminal, &opts).unwrap();
                show_line(&mut event_loop, Vec::new());
                event_loop.state.context_tab = tab;
                event_loop.show_pane(PaneId::Context);
                assert_eq!(event_loop.state.mode, InputMode::Panel(PaneId::Context));
                // Nothing is selected yet, so nothing opens and the pane stays.
                event_loop.dispatch_action(Action::OpenSelected).unwrap();
                assert_eq!(event_loop.state.mode, InputMode::Panel(PaneId::Context));
                let path: DocumentPath = "docs/a.md".parse().unwrap();
                match (outline_response(), backlinks_response()) {
                    (
                        UiResponse::DocumentOutline(outline),
                        UiResponse::DocumentBacklinks(links),
                    ) => {
                        let context = &mut event_loop.state.context;
                        context.outline.begin(&path);
                        context.backlinks.begin(&path);
                        context.outline.apply(&path, outline.data.unwrap());
                        context.backlinks.apply(&path, links.data.unwrap());
                    }
                    other => panic!("{other:?}"),
                }
                event_loop.dispatch_action(Action::OpenSelected).unwrap();
                assert_eq!(event_loop.state.mode, InputMode::Normal, "{width} {tab:?}");
                assert_eq!(event_loop.state.focus, PaneId::Document);
            }
        }
        for width in [60, 40] {
            let mut backend = ScriptedBackend::default();
            let mut terminal = MemoryTerminal::with_size(width, 24);
            let opts = options(None);
            let mut event_loop = EventLoop::new(&mut backend, &mut terminal, &opts).unwrap();
            show_line(&mut event_loop, Vec::new());
            event_loop.show_pane(PaneId::FileTree);
            // Opening or closing a directory keeps the pane.
            let documents = [summary("docs/b.md", None, 1)];
            event_loop.state.tree.replace_documents(&documents);
            event_loop.state.tree.select_edge(false);
            event_loop.dispatch_action(Action::OpenSelected).unwrap();
            assert_eq!(event_loop.state.mode, InputMode::Panel(PaneId::FileTree));
            let target: DocumentPath = "docs/b.md".parse().unwrap();
            event_loop.state.tree.select_document(&target);
            event_loop.dispatch_action(Action::OpenSelected).unwrap();
            assert_eq!(event_loop.state.mode, InputMode::Normal, "{width}");
            assert_eq!(event_loop.state.focus, PaneId::Document);
            assert_eq!(event_loop.state.path, Some(target));
        }
    }

    #[test]
    fn backlink_jump_highlight_is_distinct_from_normal_links() {
        let mut backend = ScriptedBackend::default();
        let mut terminal = MemoryTerminal::with_size(120, 30);
        let opts = options(None);
        let mut event_loop = EventLoop::new(&mut backend, &mut terminal, &opts).unwrap();
        let path: DocumentPath = "docs/a.md".parse().unwrap();
        let mut backlink = custom_text_span(
            "ZZZZ",
            Some(source_span(1, 1, 5)),
            Some(document_link("docs/a.md")),
        );
        backlink.style_token = tokens::LINK.clone();
        let mut normal_link = custom_text_span(
            "NNNN",
            Some(source_span(1, 6, 10)),
            Some(document_link("docs/b.md")),
        );
        normal_link.style_token = tokens::LINK.clone();
        let line = custom_line(
            vec![
                backlink,
                custom_text_span(" ", Some(source_span(1, 5, 6)), None),
                normal_link,
            ],
            Some(source_span(1, 1, 10)),
        );
        let view = custom_view("docs/a.md", 0, 80, 1, 1, 1, vec![line]);
        let mut document = DocumentViewState::new(path.clone(), ViewGeneration(1));
        document.view = Some(view);
        document.pending = false;
        document.jump = Some(JumpCheck::link_to(path.clone(), source_span(1, 1, 5)));
        event_loop.state.path = Some(path);
        event_loop.state.document = Some(document);
        event_loop.refresh_jump_from_document();
        assert_eq!(
            event_loop
                .state
                .document
                .as_ref()
                .unwrap()
                .jump
                .as_ref()
                .unwrap()
                .highlight_spans()
                .len(),
            1
        );
        event_loop.render().unwrap();
        let buffer = event_loop.terminal.drawn.last().unwrap();
        let find = |symbol: &str| {
            for y in 0..buffer.area.height {
                for x in 0..buffer.area.width.saturating_sub(3) {
                    let matches = (0..4).all(|offset| {
                        buffer
                            .cell((x + offset, y))
                            .is_some_and(|cell| cell.symbol() == symbol)
                    });
                    if matches {
                        return buffer.cell((x, y)).unwrap().clone();
                    }
                }
            }
            panic!("cell run {symbol} was not drawn");
        };
        let highlighted = find("Z");
        let normal = find("N");
        use ratatui::style::Modifier;
        assert!(highlighted.modifier.contains(Modifier::REVERSED));
        assert!(highlighted.modifier.contains(Modifier::BOLD));
        assert_ne!(highlighted.modifier, normal.modifier);
        assert!(!normal.modifier.contains(Modifier::REVERSED));
        assert!(!normal.modifier.contains(Modifier::BOLD));
        assert!(normal.modifier.contains(Modifier::UNDERLINED));
    }

    #[test]
    fn link_selection_groups_spans_and_pages_at_the_viewport_edge() {
        let mut backend = ScriptedBackend::default();
        let mut terminal = MemoryTerminal::with_size(120, 30);
        let opts = options(None);
        let mut event_loop = EventLoop::new(&mut backend, &mut terminal, &opts).unwrap();
        let path: DocumentPath = "docs/a.md".parse().unwrap();
        let line = custom_line(
            vec![
                custom_text_span(
                    "lo",
                    Some(source_span(1, 1, 3)),
                    Some(document_link("a.md")),
                ),
                custom_text_span(
                    "ng",
                    Some(source_span(1, 3, 5)),
                    Some(document_link("a.md")),
                ),
                custom_text_span(" ", Some(source_span(1, 5, 6)), None),
                custom_text_span("b", Some(source_span(1, 6, 7)), Some(document_link("b.md"))),
            ],
            Some(source_span(1, 1, 7)),
        );
        let first = custom_view("docs/a.md", 0, 80, 2, 4, 1, vec![line]);
        let mut document = DocumentViewState::new(path.clone(), ViewGeneration(1));
        document.view = Some(first);
        document.pending = false;
        event_loop.state.path = Some(path);
        event_loop.state.document = Some(document);

        event_loop
            .dispatch_action(Action::SelectLink { delta: 1 })
            .unwrap();
        assert_eq!(
            event_loop.state.document.as_ref().unwrap().selected_link,
            Some(0)
        );
        assert_eq!(
            event_loop
                .selected_link(event_loop.state.document.as_ref().unwrap())
                .unwrap()
                .target,
            "a.md"
        );
        event_loop
            .dispatch_action(Action::SelectLink { delta: 1 })
            .unwrap();
        assert_eq!(
            event_loop.state.document.as_ref().unwrap().selected_link,
            Some(1)
        );
        assert_eq!(
            event_loop
                .selected_link(event_loop.state.document.as_ref().unwrap())
                .unwrap()
                .target,
            "b.md"
        );
        event_loop
            .dispatch_action(Action::SelectLink { delta: 1 })
            .unwrap();
        let (width, height) = match event_loop.backend.sent.last() {
            Some(UiRequest::DocumentView { request, .. }) => {
                assert_eq!(request.viewport.start_line, 2);
                (request.viewport.width, request.viewport.height)
            }
            other => panic!("expected a paged document view request, got {other:?}"),
        };
        let view_id = request_id(event_loop.backend.sent.len());
        let page_line = custom_line(
            vec![custom_text_span(
                "c",
                Some(source_span(2, 1, 2)),
                Some(document_link("c.md")),
            )],
            Some(source_span(2, 1, 2)),
        );
        event_loop.handle_response(
            view_id,
            None,
            UiResponse::DocumentView(BackendReply::from(Reply::success(custom_view(
                "docs/a.md",
                2,
                width,
                height,
                4,
                1,
                vec![page_line],
            )))),
        );
        assert_eq!(
            event_loop.state.document.as_ref().unwrap().selected_link,
            Some(0)
        );
        assert_eq!(
            event_loop
                .selected_link(event_loop.state.document.as_ref().unwrap())
                .unwrap()
                .target,
            "c.md"
        );
        event_loop
            .dispatch_action(Action::SelectLink { delta: 1 })
            .unwrap();
        assert_eq!(
            event_loop.state.document.as_ref().unwrap().selected_link,
            Some(0)
        );
    }

    #[test]
    fn link_activation_handles_resource_external_unresolved_and_document_links() {
        let mut backend = ScriptedBackend::default();
        let mut terminal = MemoryTerminal::with_size(120, 30);
        let opts = options(None);
        let mut event_loop = EventLoop::new(&mut backend, &mut terminal, &opts).unwrap();
        let path: DocumentPath = "docs/a.md".parse().unwrap();
        let line = custom_line(
            vec![
                custom_text_span(
                    "res",
                    Some(source_span(1, 1, 4)),
                    Some(ViewLink {
                        target: "img.png".to_owned(),
                        kind: LinkKind::Resource,
                        anchor: None,
                        resolved_path: None,
                    }),
                ),
                custom_text_span(
                    "ext",
                    Some(source_span(1, 5, 8)),
                    Some(ViewLink {
                        target: "https://example.com".to_owned(),
                        kind: LinkKind::External,
                        anchor: None,
                        resolved_path: None,
                    }),
                ),
                custom_text_span(
                    "bad",
                    Some(source_span(1, 9, 12)),
                    Some(ViewLink {
                        target: "missing.md".to_owned(),
                        kind: LinkKind::Unresolved,
                        anchor: None,
                        resolved_path: None,
                    }),
                ),
                custom_text_span(
                    "doc",
                    Some(source_span(1, 13, 16)),
                    Some(document_link("docs/b.md")),
                ),
            ],
            Some(source_span(1, 1, 16)),
        );
        let view = custom_view("docs/a.md", 0, 80, 1, 1, 1, vec![line]);
        let mut document = DocumentViewState::new(path.clone(), ViewGeneration(1));
        document.view = Some(view);
        document.pending = false;
        event_loop.state.path = Some(path);
        event_loop.state.document = Some(document);

        for (expected_target, expected_status) in [
            ("img.png", "resource link (open externally): img.png"),
            (
                "https://example.com",
                "external link (not opened): https://example.com",
            ),
            ("missing.md", "link target does not exist"),
        ] {
            event_loop
                .dispatch_action(Action::SelectLink { delta: 1 })
                .unwrap();
            assert_eq!(
                event_loop
                    .selected_link(event_loop.state.document.as_ref().unwrap())
                    .unwrap()
                    .target,
                expected_target
            );
            event_loop.dispatch_action(Action::ActivateLink).unwrap();
            assert_eq!(
                event_loop.state.status_message.as_deref(),
                Some(expected_status)
            );
            assert!(event_loop.backend.sent.is_empty());
        }

        event_loop
            .dispatch_action(Action::SelectLink { delta: 1 })
            .unwrap();
        event_loop.dispatch_action(Action::ActivateLink).unwrap();
        assert_eq!(
            event_loop.state.path.as_ref().map(DocumentPath::as_str),
            Some("docs/b.md")
        );
        assert!(matches!(
            event_loop.backend.sent.last(),
            Some(UiRequest::Subscribe { scopes, .. })
                if scopes.contains(&EventScope::Document("docs/b.md".parse().unwrap()))
        ));
    }

    #[test]
    fn tree_load_gives_up_after_three_restarts_and_retries_after_the_delay() {
        let mut backend = ScriptedBackend::default();
        let mut terminal = MemoryTerminal::with_size(120, 30);
        let opts = options(None);
        let mut event_loop = EventLoop::new(&mut backend, &mut terminal, &opts).unwrap();
        event_loop.start_tree_load();
        for index in 1..=5u32 {
            let page = list_reply(
                vec![summary(&format!("docs/{index}.md"), None, 1)],
                true,
                false,
                timestamp(&format!("2026-01-02T03:04:{index:02}.006Z")),
            );
            event_loop.handle_response(
                request_id(index as usize),
                None,
                document_list_response(page),
            );
        }
        assert_eq!(event_loop.backend.sent.len(), 5);
        assert!(event_loop.tree_retry_at.is_some());
        assert!(event_loop.state.tree.refresh_pending);
        assert!(
            event_loop
                .state
                .status_message
                .as_deref()
                .is_some_and(|message| message.contains("document list"))
        );
        event_loop.tree_last_load_started = Some(Instant::now() - Duration::from_secs(2));
        event_loop.prune_timers(Instant::now() + Duration::from_secs(1));
        assert!(event_loop.tree_load.is_some());
        assert!(matches!(
            event_loop.backend.sent.last(),
            Some(UiRequest::DocumentList { .. })
        ));
        assert_eq!(event_loop.backend.sent.len(), 6);
    }

    #[test]
    fn tree_load_marks_more_than_50000_documents_as_truncated() {
        let mut backend = ScriptedBackend::default();
        let mut terminal = MemoryTerminal::with_size(120, 30);
        let opts = options(None);
        let mut event_loop = EventLoop::new(&mut backend, &mut terminal, &opts).unwrap();
        event_loop.start_tree_load();
        let documents: Vec<DocumentSummary> = (0..=MAX_TREE_DOCUMENTS)
            .map(|index| summary(&format!("doc{index:05}.md"), None, 1))
            .collect();
        let reply = list_reply(
            documents,
            false,
            true,
            timestamp("2026-01-02T03:04:05.006Z"),
        );
        event_loop.handle_response(request_id(1), None, document_list_response(reply));
        assert!(event_loop.state.tree.truncated);
        assert_eq!(event_loop.state.tree.roots.len(), MAX_TREE_DOCUMENTS);
        assert_eq!(event_loop.backend.sent.len(), 1);
    }

    #[test]
    fn a_transient_view_failure_keeps_the_old_view_and_retries_once() {
        let mut backend = ScriptedBackend::default();
        let mut terminal = MemoryTerminal::with_size(120, 30);
        let opts = options(None);
        let mut event_loop = EventLoop::new(&mut backend, &mut terminal, &opts).unwrap();
        let path: DocumentPath = "docs/a.md".parse().unwrap();
        let old = custom_view(
            "docs/a.md",
            0,
            80,
            10,
            1,
            1,
            vec![custom_line(vec![custom_text_span("old", None, None)], None)],
        );
        let mut document = DocumentViewState::new(path.clone(), ViewGeneration(1));
        document.view = Some(old);
        document.pending = false;
        event_loop.state.path = Some(path);
        event_loop.state.document = Some(document);
        let _ = event_loop.send_document_view(false);
        let overloaded = || {
            UiResponse::DocumentView(BackendReply::from(Reply::failure(error(
                ErrorCode::new("runtime.overloaded").unwrap(),
                "busy",
            ))))
        };
        event_loop.handle_response(request_id(1), None, overloaded());
        assert!(event_loop.view_retry.is_some());
        let document = event_loop.state.document.as_ref().unwrap();
        assert!(document.view.is_some());
        assert!(!document.pending);

        event_loop.prune_timers(Instant::now() + Duration::from_millis(250));
        assert_eq!(event_loop.backend.sent.len(), 2);
        assert!(matches!(
            event_loop.backend.sent.last(),
            Some(UiRequest::DocumentView { .. })
        ));
        event_loop.handle_response(request_id(2), None, overloaded());
        assert!(event_loop.view_retry.is_none());
        assert!(event_loop.state.document.as_ref().unwrap().view.is_some());
        assert!(
            event_loop
                .state
                .status_message
                .as_deref()
                .is_some_and(|message| message.contains("runtime.overloaded"))
        );
    }

    #[test]
    fn a_transient_search_failure_keeps_old_hits_and_retries_once() {
        let mut backend = ScriptedBackend::default();
        let mut terminal = MemoryTerminal::with_size(120, 30);
        let opts = options(None);
        let mut event_loop = EventLoop::new(&mut backend, &mut terminal, &opts).unwrap();
        event_loop.state.path = Some("docs/original.md".parse().unwrap());
        event_loop
            .dispatch_action(Action::StartSearch(SearchKind::FullText))
            .unwrap();
        event_loop
            .dispatch_action(Action::SearchInput(TextInputEvent::Insert('q')))
            .unwrap();
        event_loop.prune_timers(Instant::now() + Duration::from_millis(250));
        event_loop.handle_response(
            request_id(1),
            None,
            search_query_response(
                vec![search_hit(
                    "docs/a.md",
                    None,
                    "old",
                    1,
                    vec![source_span(1, 1, 4)],
                )],
                false,
                1,
            ),
        );
        event_loop
            .dispatch_action(Action::SearchInput(TextInputEvent::Insert('x')))
            .unwrap();
        event_loop.prune_timers(Instant::now() + Duration::from_millis(250));
        let timeout = || {
            UiResponse::SearchQuery(BackendReply::from(Reply::failure(error(
                ErrorCode::new("runtime.timeout").unwrap(),
                "timeout",
            ))))
        };
        event_loop.handle_response(request_id(2), None, timeout());
        let session = event_loop.state.search.as_ref().unwrap();
        assert_eq!(session.hits.len(), 1);
        assert!(event_loop.search_retry.is_some());

        event_loop.prune_timers(Instant::now() + Duration::from_millis(250));
        assert_eq!(event_loop.backend.sent.len(), 3);
        match event_loop.backend.sent.last() {
            Some(UiRequest::SearchQuery { request }) => {
                assert_eq!(request.query, "qx");
                assert_eq!(request.page.offset, 0);
            }
            other => panic!("expected a retried search query, got {other:?}"),
        }
        event_loop.handle_response(request_id(3), None, timeout());
        assert!(event_loop.search_retry.is_none());
        assert_eq!(event_loop.state.search.as_ref().unwrap().hits.len(), 1);
    }

    #[test]
    fn a_search_limit_error_reduces_the_page_size_and_retries() {
        let mut backend = ScriptedBackend::default();
        let mut terminal = MemoryTerminal::with_size(120, 30);
        let opts = options(None);
        let mut event_loop = EventLoop::new(&mut backend, &mut terminal, &opts).unwrap();
        event_loop
            .dispatch_action(Action::StartSearch(SearchKind::FullText))
            .unwrap();
        event_loop
            .dispatch_action(Action::SearchInput(TextInputEvent::Insert('q')))
            .unwrap();
        event_loop.prune_timers(Instant::now() + Duration::from_millis(250));
        event_loop.handle_response(
            request_id(1),
            None,
            UiResponse::SearchQuery(BackendReply::from(Reply::failure(error(
                ErrorCode::new("protocol.limit_exceeded").unwrap(),
                "too many results",
            )))),
        );
        let session = event_loop.state.search.as_ref().unwrap();
        assert_eq!(session.page_limit, SEARCH_PAGE_SIZE / 2);
        assert!(event_loop.search_retry.is_some());
        event_loop.prune_timers(Instant::now() + Duration::from_millis(250));
        match event_loop.backend.sent.last() {
            Some(UiRequest::SearchQuery { request }) => {
                assert_eq!(request.page.limit, SEARCH_PAGE_SIZE / 2);
                assert_eq!(request.page.offset, 0);
            }
            other => panic!("expected a reduced-page search query, got {other:?}"),
        }
    }

    #[test]
    fn the_health_placeholder_does_not_send_a_request() {
        let mut backend = ScriptedBackend::default();
        let mut terminal = MemoryTerminal::with_size(80, 24);
        let opts = options(None);
        let mut event_loop = EventLoop::new(&mut backend, &mut terminal, &opts).unwrap();
        event_loop
            .dispatch_action(Action::OpenHealthPlaceholder)
            .unwrap();
        assert_eq!(event_loop.state.mode, InputMode::Health);
        assert!(event_loop.backend.sent.is_empty());
        event_loop.render().unwrap();
        let text = buffer_text(event_loop.terminal.drawn.last().unwrap());
        assert!(text.contains("MVP2"));
    }

    #[test]
    fn consecutive_resize_events_coalesce_into_one_view_request() {
        let mut backend = ScriptedBackend::default();
        let mut terminal = MemoryTerminal::with_size(120, 30);
        let opts = options(None);
        let mut event_loop = EventLoop::new(&mut backend, &mut terminal, &opts).unwrap();
        let path: DocumentPath = "docs/a.md".parse().unwrap();
        let view = custom_view(
            "docs/a.md",
            0,
            80,
            10,
            10,
            1,
            vec![custom_line(
                vec![custom_text_span("text", None, None)],
                None,
            )],
        );
        let mut document = DocumentViewState::new(path.clone(), ViewGeneration(1));
        document.view = Some(view);
        document.pending = false;
        event_loop.state.path = Some(path);
        event_loop.state.document = Some(document);

        event_loop.terminal.size = (100, 30);
        event_loop.dispatch_action(Action::Resize).unwrap();
        event_loop.terminal.size = (90, 30);
        event_loop.dispatch_action(Action::Resize).unwrap();
        assert!(event_loop.backend.sent.is_empty());
        event_loop.prune_timers(Instant::now() + Duration::from_millis(100));
        assert_eq!(event_loop.backend.sent.len(), 1);
        assert!(matches!(
            event_loop.backend.sent.last(),
            Some(UiRequest::DocumentView { request, .. })
                if request.viewport.start_line == 0
        ));
    }
}
