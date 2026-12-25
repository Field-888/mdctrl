//! The dispatcher: one thread that owns the bus and every service state.
//!
//! It never waits for another thread while it serves. Requests that need time are kept in a table
//! and answered when a query thread reports, a document becomes stable, the deadline passes or
//! the client gives up, whichever comes first. Later results of the same request are dropped.
//!
//! No query is answered with a result after its deadline, wherever the time was spent. A job that
//! was started is different: its request succeeds, because a timeout means that nothing runs.

use std::collections::BTreeMap;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::Arc;
use std::sync::mpsc::{Receiver, RecvTimeoutError};
use std::time::{Duration, Instant};

use mdctrl_core::{Bus, CoreError, ErrorReport};
use mdctrl_protocol::base::error::UNSUPPORTED_PRIMITIVE;
use mdctrl_protocol::{
    ByteSize, DocumentPath, ErrorCode, PrimitiveId, Reply, RequestId, SessionId, Value,
};

use super::catalog::RouteTable;
use super::route::{Dispatched, Encoder, WireResume, WireTask};
use super::subscriptions::{EventOutlet, FollowUpQueue, PathSignals, TimerQueue};
use super::threads::{FOLLOW_UPS_PER_ROUND, Threads, WorkerPool};
use crate::dispatch::{
    CancelToken, CoreMessage, InternalCommand, PathReady, QueryContext, RequestMessage,
    ServerError, WorkerInbox, WorkerMessage, internal,
};
use crate::logging::Log;
use crate::util::Clock;

/// Longest wait when nothing is scheduled. Only bounds the timer arithmetic.
const IDLE: Duration = Duration::from_secs(3600);

/// The primitive has no route, because it is unknown, not offered or handled by the transport.
#[derive(Debug, thiserror::Error)]
#[error("unsupported primitive: {0}")]
struct UnsupportedPrimitive(PrimitiveId);

impl CoreError for UnsupportedPrimitive {
    fn code(&self) -> ErrorCode {
        UNSUPPORTED_PRIMITIVE
    }

    fn details(&self) -> Option<Value> {
        None
    }
}

/// Handles that services use to reach the dispatcher they run on.
#[derive(Clone)]
pub(crate) struct ServiceLinks {
    pub follow_ups: FollowUpQueue,
    pub timers: TimerQueue,
    pub signals: PathSignals,
    pub events: EventOutlet,
}

/// Task for a query thread.
pub(crate) struct QueryJob {
    ticket: u64,
    task: WireTask,
    context: QueryContext,
    encoder: Encoder,
}

impl QueryJob {
    /// Runs the task and reports its result. A panic fails this request only.
    pub(crate) fn run(self, inbox: &WorkerInbox) {
        let Self {
            ticket,
            task,
            context,
            encoder,
        } = self;
        let reply = catch_unwind(AssertUnwindSafe(|| task(&context)))
            .unwrap_or_else(|_| encoder.failure(internal("a query task panicked")));
        inbox.send(WorkerMessage::QueryDone { ticket, reply });
    }
}

/// Request that waits for something. Owns the obligation to reply.
struct Pending {
    message: RequestMessage,
    encoder: Encoder,
    cancel: CancelToken,
    waiting: Option<Waiting>,
}

struct Waiting {
    path: DocumentPath,
    need_model: bool,
    resume: WireResume,
}

impl Pending {
    fn is_expired(&self, now: Instant) -> bool {
        self.message.context.deadline <= now
    }

    fn finish(self, reply: Reply<Value>) {
        // Stops a task that is still running for this request.
        self.cancel.cancel();
        self.encoder.answer(self.message, reply);
    }
}

/// Everything the dispatcher thread owns.
pub(crate) struct Runtime {
    pub bus: Bus,
    pub routes: RouteTable,
    pub links: ServiceLinks,
    pub queries: WorkerPool<QueryJob>,
    pub max_message_bytes: ByteSize,
    pub clock: Arc<dyn Clock>,
    pub log: Log,
    pub state: RuntimeState,
}

/// Requests and jobs in progress.
#[derive(Default)]
pub(crate) struct RuntimeState {
    pending: BTreeMap<u64, Pending>,
    next_ticket: u64,
    jobs: Vec<(SessionId, CancelToken)>,
    stopped_workers: usize,
}

impl Runtime {
    /// Serves until the server shuts down, then waits for the workers.
    pub(crate) fn run(mut self, inbox: &Receiver<CoreMessage>, threads: &Threads) {
        let deadline = loop {
            match inbox.recv_timeout(self.until_next()) {
                Ok(CoreMessage::Shutdown(deadline)) => break Some(deadline),
                Ok(message) => self.handle(message),
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => break None,
            }
            self.advance();
        };
        let stopped = self.close();
        if let Some(deadline) = deadline {
            drain(inbox, threads, stopped, deadline);
        }
    }

    /// Time until the next deadline or timer. Zero when follow-up commands are left.
    fn until_next(&self) -> Duration {
        if !self.links.follow_ups.is_empty() {
            return Duration::ZERO;
        }
        let requests = self.state.pending.values();
        let next = requests
            .map(|pending| pending.message.context.deadline)
            .chain(self.links.timers.next())
            .min();
        next.map_or(IDLE, |at| {
            at.saturating_duration_since(self.clock.instant()).min(IDLE)
        })
    }

    pub(crate) fn handle(&mut self, message: CoreMessage) {
        match message {
            CoreMessage::Request(request) => self.start(request),
            CoreMessage::CancelRequest {
                session_id,
                request_id,
            } => self.cancel(&session_id, Some(&request_id)),
            CoreMessage::CloseSession(session_id) => {
                self.cancel(&session_id, None);
                self.state.jobs.retain(|(owner, cancel)| {
                    if *owner == session_id {
                        cancel.cancel();
                    }
                    *owner != session_id
                });
            }
            CoreMessage::AttachEvents(sink) => self.links.events.attach(sink),
            CoreMessage::Worker(WorkerMessage::QueryDone { ticket, reply }) => {
                self.finish(ticket, reply);
                self.queries.pump();
            }
            CoreMessage::Worker(WorkerMessage::Command(command)) => self.command(command),
            CoreMessage::Worker(WorkerMessage::Stopped) => {
                self.state.stopped_workers += 1;
                self.log
                    .error("a worker thread ended while the server runs");
            }
            // `run` handles it before it gets here.
            CoreMessage::Shutdown(_) => {}
        }
    }

    /// Does everything that became due through the last message or the passage of time.
    pub(crate) fn advance(&mut self) {
        let now = self.clock.instant();
        self.links.timers.fire(now, &self.links.follow_ups);
        for _ in 0..FOLLOW_UPS_PER_ROUND {
            let Some(command) = self.links.follow_ups.pop() else {
                break;
            };
            self.command(command);
        }
        self.bus.flush_events();
        // Requests that are too late do not go on.
        self.expire();
        for ready in self.links.signals.take() {
            self.resume_waiting(&ready);
        }
        self.expire();
        for problem in self.bus.take_diagnostics() {
            self.log
                .error(&format!("event {}: {}", problem.topic, problem.message));
        }
    }

    fn command(&mut self, command: Box<dyn InternalCommand>) {
        let name = command.name();
        if let Err(report) = command.dispatch(&mut self.bus) {
            self.log.failed(name, &report);
        }
    }

    fn start(&mut self, mut message: RequestMessage) {
        let encoder = Encoder {
            request_id: message.context.request_id.clone(),
            primitive: message.request.primitive.clone(),
            max_message_bytes: self.max_message_bytes,
            log: self.log.for_request(
                &message.context.session_id,
                &message.context.request_id,
                &message.request.primitive,
            ),
            received: Instant::now(),
        };
        // Checked before anything runs, so a timeout proves that no job was started.
        if message.context.deadline <= self.clock.instant() {
            return encoder.answer(message, ServerError::Timeout.into());
        }
        let Some(route) = self.routes.get(&message.request.primitive) else {
            let error = UnsupportedPrimitive(message.request.primitive.clone());
            return encoder.answer(message, encoder.failure(ErrorReport::new(error)));
        };
        let job = message.context.job.as_ref().map(|job| job.cancel.clone());
        let bus = &mut self.bus;
        let result = if route.is_read_only() {
            // Queries cannot change state, so the server stays usable after a panic. A panic in a
            // command leaves the state undefined and therefore ends the thread.
            catch_unwind(AssertUnwindSafe(|| {
                route.call(bus, &mut message, encoder.clone())
            }))
            .unwrap_or_else(|_| Err(internal("a query handler panicked")))
        } else {
            route.call(bus, &mut message, encoder.clone())
        };
        if route.is_read_only() && message.context.deadline <= self.clock.instant() {
            if let Err(report) = result {
                // Writes the cause of an internal error to the log.
                encoder.failure(report);
            }
            return encoder.answer(message, ServerError::Timeout.into());
        }
        let (task, waiting) = match result {
            Err(report) => return encoder.answer(message, encoder.failure(report)),
            Ok(Dispatched::Reply(reply)) => {
                if let Some(cancel) = job.filter(|_| reply.is_ok()) {
                    self.state.jobs.retain(|(_, cancel)| cancel.is_shared());
                    let session_id = message.context.session_id.clone();
                    self.state.jobs.push((session_id, cancel));
                }
                return encoder.answer(message, reply);
            }
            Ok(Dispatched::Run(task)) => (Some(task), None),
            Ok(Dispatched::Wait {
                path,
                need_model,
                resume,
            }) => (
                None,
                Some(Waiting {
                    path,
                    need_model,
                    resume,
                }),
            ),
        };
        let ticket = self.state.next_ticket;
        self.state.next_ticket += 1;
        self.state.pending.insert(
            ticket,
            Pending {
                message,
                encoder,
                cancel: CancelToken::default(),
                waiting,
            },
        );
        if let Some(task) = task {
            self.submit(ticket, task);
        }
    }

    fn submit(&mut self, ticket: u64, task: WireTask) {
        if let Some(pending) = self.state.pending.get(&ticket) {
            self.queries.submit(QueryJob {
                ticket,
                task,
                context: QueryContext {
                    clock: Arc::clone(&self.clock),
                    deadline: pending.message.context.deadline,
                    cancel: pending.cancel.clone(),
                },
                encoder: pending.encoder.clone(),
            });
        }
    }

    fn resume_waiting(&mut self, ready: &PathReady) {
        let is_ready = |waiting: &Waiting| {
            waiting.path == ready.path && (ready.is_model_settled || !waiting.need_model)
        };
        let tickets: Vec<_> = self
            .state
            .pending
            .iter()
            .filter(|(_, pending)| pending.waiting.as_ref().is_some_and(is_ready))
            .map(|(ticket, _)| *ticket)
            .collect();
        for ticket in tickets {
            // An earlier request of this round may have used up the time of this one.
            if self.is_expired(ticket) {
                self.finish(ticket, ServerError::Timeout.into());
                continue;
            }
            let pending = self.state.pending.get_mut(&ticket);
            let Some((waiting, encoder)) = pending.and_then(|pending| {
                let waiting = pending.waiting.take()?;
                Some((waiting, pending.encoder.clone()))
            }) else {
                continue;
            };
            let resumed = catch_unwind(AssertUnwindSafe(|| (waiting.resume)(ready.clone())))
                .unwrap_or_else(|_| Err(internal("a waiting query panicked")));
            match resumed {
                Ok(_) if self.is_expired(ticket) => {
                    self.finish(ticket, ServerError::Timeout.into());
                }
                Ok(task) => self.submit(ticket, task),
                // Also writes the cause of an internal error to the log.
                Err(report) => self.finish(ticket, encoder.failure(report)),
            }
        }
    }

    fn is_expired(&self, ticket: u64) -> bool {
        let pending = self.state.pending.get(&ticket);
        pending.is_some_and(|pending| pending.is_expired(self.clock.instant()))
    }

    /// Answers a request, unless it was answered before.
    ///
    /// Every result of a request that was pending goes through here, because the deadline may have
    /// passed since: while a task ran, while its result was in the queue, or while the query
    /// resumed.
    fn finish(&mut self, ticket: u64, reply: Reply<Value>) {
        if let Some(pending) = self.state.pending.remove(&ticket) {
            let reply = if pending.is_expired(self.clock.instant()) {
                ServerError::Timeout.into()
            } else {
                reply
            };
            pending.finish(reply);
        }
    }

    /// Cancels one request of a session, or all of them.
    fn cancel(&mut self, session_id: &SessionId, request_id: Option<&RequestId>) {
        self.end_where(ServerError::Cancelled, |pending| {
            let context = &pending.message.context;
            context.session_id == *session_id
                && request_id.is_none_or(|id| context.request_id == *id)
        });
    }

    fn expire(&mut self) {
        let now = self.clock.instant();
        self.end_where(ServerError::Timeout, |pending| pending.is_expired(now));
    }

    fn end_where(&mut self, error: ServerError, matches: impl Fn(&Pending) -> bool) {
        let ended: Vec<_> = self
            .state
            .pending
            .extract_if(.., |_, pending| matches(pending))
            .collect();
        if ended.is_empty() {
            return;
        }
        let reply = Reply::from(error);
        for (_, pending) in ended {
            pending.finish(reply.clone());
        }
        // Tasks that did not start yet would only occupy a thread.
        self.queries
            .retain(|job| !job.context.cancel.is_cancelled());
    }

    /// Answers every request and releases the services, which ends their threads.
    fn close(mut self) -> usize {
        for (_, cancel) in &self.state.jobs {
            cancel.cancel();
        }
        self.end_where(ServerError::SessionClosed, |_| true);
        self.state.stopped_workers
    }

    #[cfg(test)]
    pub(crate) fn pending(&self) -> usize {
        self.state.pending.len()
    }
}

/// Receives until every worker has reported its end, because a worker may be waiting to send.
///
/// A shutdown message shortens the deadline.
pub(crate) fn drain(
    inbox: &Receiver<CoreMessage>,
    threads: &Threads,
    mut stopped: usize,
    mut deadline: Instant,
) {
    while stopped < threads.workers() {
        let rest = deadline.saturating_duration_since(Instant::now());
        match inbox.recv_timeout(rest) {
            Ok(CoreMessage::Worker(WorkerMessage::Stopped)) => stopped += 1,
            Ok(CoreMessage::Shutdown(at)) => deadline = deadline.min(at),
            Ok(message) => refuse(message),
            Err(_) => return,
        }
    }
    while let Ok(message) = inbox.try_recv() {
        refuse(message);
    }
}

/// Answers a request that arrived too late. Everything else has no effect any more.
fn refuse(message: CoreMessage) {
    if let CoreMessage::Request(request) = message {
        request.complete(ServerError::SessionClosed.into());
    }
}
