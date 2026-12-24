//! Synchronous event loop, protocol message handling and frame composition.

use std::collections::{BTreeSet, HashMap};
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use crossterm::event::Event;
use mdctrl_protocol::domain::common::{HistoryState, LinkKind};
use mdctrl_protocol::domain::document::{
    self, DocumentBacklinks, DocumentListReply, DocumentListRequest, DocumentMetadata,
    DocumentOutline, DocumentSummary, DocumentViewRequest,
};
use mdctrl_protocol::domain::index::{self, IndexState};
use mdctrl_protocol::domain::search::{
    SearchFindReply, SearchFindRequest, SearchQueryReply, SearchQueryRequest,
};
use mdctrl_protocol::domain::workspace;
use mdctrl_protocol::runtime::{JobInfo, ThemeMode};
use mdctrl_protocol::{
    AnchorId, DocumentPath, DocumentVersion, ErrorInfo, EventScope, EventTopic, JobId, PageRequest,
    RequestId, SourceSpan, SubscriptionId, Timestamp, ViewGeneration, Viewport, Warning,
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
const SEARCH_LIMIT: u32 = 50;
const BACKLINKS_LIMIT: u32 = 50;
const MAX_TREE_DOCUMENTS: usize = 50_000;
const MAX_TREE_RESTARTS: u8 = 3;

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
    },
    JobAccepted,
    JobStatus,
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
    search_hits: Vec<SearchRow>,
    search_error: Option<ErrorInfo>,
    search_loading: bool,
    accepted_jobs: BTreeSet<JobId>,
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
            search_hits: Vec::new(),
            search_error: None,
            search_loading: false,
            accepted_jobs: BTreeSet::new(),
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
                    _ => {
                        if let Some(id) = subscription_id {
                            self.state.subscriptions.push(id);
                        }
                    }
                }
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
            self.state.set_error(&error);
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
        self.state.tree.replace_documents(&documents);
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
        let mut accepted = false;
        if let Some(document) = self.state.document.as_mut()
            && document.path == path
            && document.requested_generation == expected_generation
        {
            document.pending = false;
            document.stale = false;
            document.selected_link = None;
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
            self.send_index_status();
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
                        self.push_toast("history is lagging behind");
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
                self.state.context.backlinks.mark_stale();
                if let Some(path) = self.state.path.clone() {
                    self.request_backlinks(&path);
                }
                self.state
                    .dirty
                    .set(DirtyFlags::CONTEXT | DirtyFlags::STATUS);
            }
            BackendEvent::IndexFailed(failed) => {
                self.state.set_error(&failed.error);
                self.state.context.backlinks.mark_stale();
                self.send_index_status();
                if let Some(path) = self.state.path.clone() {
                    self.request_backlinks(&path);
                }
                self.state
                    .dirty
                    .set(DirtyFlags::CONTEXT | DirtyFlags::STATUS);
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
                if let Some(document) = self.state.document.as_mut() {
                    document.select_link(delta);
                }
                self.state.dirty.set(DirtyFlags::DOCUMENT);
                Ok(None)
            }
            Action::ActivateLink => {
                self.activate_selected_link();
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
        self.view_height_limit = None;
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
        self.open_path_without_history(path)
    }

    fn open_path_with_span(&mut self, path: DocumentPath, span: SourceSpan) -> Option<TuiOutcome> {
        if self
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
        self.open_path_without_history(path)
    }

    fn open_path_without_history(&mut self, path: DocumentPath) -> Option<TuiOutcome> {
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
                anchor,
                version,
                source_span,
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
            self.request_scrolled_view();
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
            if let Some(document) = self.state.document.as_mut() {
                document.view = Some(cached);
            }
            return;
        }
        let _ = self.send_document_view(false);
    }

    fn selected_link(
        &self,
        document: &DocumentViewState,
    ) -> Option<mdctrl_protocol::domain::view::ViewLink> {
        let selected = document.selected_link?;
        document
            .view
            .as_ref()?
            .lines
            .iter()
            .flat_map(|line| line.spans.iter())
            .filter_map(|span| span.link.clone())
            .nth(selected)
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
                        let _ = self.open_path_without_history(path);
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

    fn open_context_selection(&mut self) {
        match self.state.context_tab {
            ContextTab::Outline => {
                let Some(node) = self.state.context.outline.selected_node().cloned() else {
                    return;
                };
                let Some(version) = self.state.context.outline.version.clone() else {
                    return;
                };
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
                let _ = self.open_path_with_span(backlink.source, backlink.source_span);
            }
            ContextTab::Metadata => {}
        }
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
        self.open_path_without_history(location.path)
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
        if self.tree_retry_at.is_some_and(|deadline| now >= deadline) {
            self.tree_retry_at = None;
            self.maybe_refresh_tree();
        }
        self.maybe_refresh_tree();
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
    use mdctrl_protocol::domain::view::{LineKind, Span, View, ViewLine, tokens};
    use mdctrl_protocol::domain::workspace::WorkspaceScanUpdatedEvent;
    use mdctrl_protocol::runtime::Subscribed;
    use mdctrl_protocol::{
        AnchorId, BlockId, DocumentFingerprint, DocumentRevision, ErrorInfo, IndexVersion,
        PageInfo, Reply, SourcePosition, Value,
    };

    use super::*;
    use crate::app::TuiOptions;
    use crate::backend::{BackendReply, UiRequest, UiResponse};
    use crate::input::Action;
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
}
