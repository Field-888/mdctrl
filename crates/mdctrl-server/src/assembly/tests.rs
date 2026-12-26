//! Dispatcher, catalog, startup and shutdown with test services.
//!
//! The bus, the dispatcher, the threads, the workspace lock and the transport handle are real.
//! Only the services are stand-ins.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::{Receiver, channel, sync_channel};
use std::time::{Duration, Instant};

use mdctrl_core::{Bus, BusError, BusEvent, ErrorReport, EventTopic, WorkspaceError};
use mdctrl_protocol::domain::document::*;
use mdctrl_protocol::domain::index::*;
use mdctrl_protocol::domain::search::*;
use mdctrl_protocol::domain::workspace::WorkspaceStatusPrimitive;
use mdctrl_protocol::runtime::{Accepted, PingPrimitive};
use mdctrl_protocol::{
    ByteSize, DocumentPath, DocumentRevision, DocumentVersion, ErrorCode, EventScope, JobId,
    PageInfo, PageRequest, Primitive, PrimitiveId, PrimitiveRegistry, Reply, SessionId, Timestamp,
    Value, Warning,
};

use super::catalog::{RegistrationScope, ServiceSpec, build_catalog, register_services};
use super::options::{InitOptions, ServerOptions, StartupMode};
use super::runtime::{QueryJob, Runtime, RuntimeState, ServiceLinks};
use super::shutdown::ServerHandle;
use super::start::{ServiceContext, start_with};
use super::subscriptions::{EventOutlet, FollowUpQueue, PathSignals, TimerQueue};
use super::threads::{Threads, WorkerPool, report_end};
use crate::dispatch::testing::{Recorder, context, wire_request};
use crate::dispatch::{
    Answer, CancelToken, CommandBody, CoreMessage, DispatchContext, Found, JobTicket, PathReady,
    QueryOutput, QueryTask, ServerCore, ServerEvent, WorkerInbox, WorkerMessage, internal,
    report_to_error_info,
};
use crate::logging::Log;
use crate::transport::EmbeddedClient;
use crate::util::testing::TempDir;
use crate::util::{Clock, ManualClock};
use crate::workspace::{Host, Reconcile, initialize};

fn path(text: &str) -> DocumentPath {
    DocumentPath::new(text).unwrap()
}

fn code(reply: &Reply<Value>) -> &str {
    reply.error().unwrap().code.as_ref()
}

fn list_request(id: &str) -> mdctrl_protocol::WireRequest {
    let page = PageRequest {
        offset: 0,
        limit: 10,
    };
    wire_request::<DocumentListPrimitive>(id, DocumentListRequest { prefix: None, page })
}

fn outline_request(id: &str, name: &str) -> mdctrl_protocol::WireRequest {
    let path = path(name);
    wire_request::<DocumentOutlinePrimitive>(id, DocumentOutlineRequest { path })
}

fn metadata_request(id: &str, name: &str) -> mdctrl_protocol::WireRequest {
    let path = path(name);
    wire_request::<DocumentMetadataPrimitive>(id, DocumentMetadataRequest { path })
}

pub(super) fn empty_list() -> DocumentListReply {
    DocumentListReply {
        documents: Vec::new(),
        page: PageInfo {
            truncated: false,
            total: Some(0),
        },
        scan_complete: true,
        scan_updated_at: Timestamp::new("2026-12-23T08:00:00.000Z").unwrap(),
    }
}

fn outline() -> DocumentOutline {
    DocumentOutline {
        version: DocumentVersion {
            fingerprint: mdctrl_protocol::DocumentFingerprint::new(crate::util::fingerprint(b""))
                .unwrap(),
            revision: DocumentRevision(1),
        },
        nodes: Vec::new(),
    }
}

/// Answers a query primitive with an error that is easy to recognize.
fn unavailable<P: Primitive + 'static>(
    scope: &mut RegistrationScope<'_, '_>,
) -> Result<(), BusError> {
    scope.query::<P>(|_| Err(ErrorReport::new(WorkspaceError::NotInitialized)))
}

/// What the test services were asked to do.
#[derive(Clone, Default)]
pub(super) struct Probe {
    /// Primitives whose handler ran, in this order.
    pub reached: Recorder<PrimitiveId>,
    pub jobs: Recorder<JobTicket>,
    /// Requests that wait for a document now.
    pub waiting: Arc<AtomicUsize>,
}

impl Probe {
    fn reach<P: Primitive>(&self) {
        self.reached.push(P::descriptor().id.clone());
    }

    fn wait(&self) -> Waits {
        self.waiting.fetch_add(1, Ordering::SeqCst);
        Waits(Arc::clone(&self.waiting))
    }
}

/// Lives as long as the request that waits.
struct Waits(Arc<AtomicUsize>);

impl Drop for Waits {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

/// Like [`unavailable`], but leaves a trace.
fn refuse<P: Primitive + 'static>(
    scope: &mut RegistrationScope<'_, '_>,
    probe: &Probe,
) -> Result<(), BusError> {
    let probe = probe.clone();
    scope.query::<P>(move |_| {
        probe.reach::<P>();
        Err(ErrorReport::new(WorkspaceError::NotInitialized))
    })
}

fn accept_job<P: Primitive<Reply = Accepted> + 'static>(
    scope: &mut RegistrationScope<'_, '_>,
    probe: Probe,
) -> Result<(), BusError> {
    scope.job::<P>(move |job| {
        probe.reach::<P>();
        assert_eq!(job.context.session_id.as_ref(), "s-1");
        drop(job.payload);
        probe.jobs.push(job.ticket.clone());
        Ok(Accepted {
            job_id: job.ticket.job_id,
        })
    })
}

/// Services for all twelve primitives.
///
/// `document.list` answers at once, `document.outline` waits for its model, `document.metadata`
/// runs on a query thread and `document.links` panics.
pub(super) fn all_services(probe: &Probe) -> Vec<ServiceSpec> {
    let [workspace, document, index, search] = [(); 4].map(|()| probe.clone());
    vec![
        ServiceSpec::new("workspace", move |scope| {
            refuse::<WorkspaceStatusPrimitive>(scope, &workspace)?;
            scope.command(|_: Reconcile| Ok(()))
        })
        .query::<WorkspaceStatusPrimitive>(),
        ServiceSpec::new("document", move |scope| {
            let probe = document.clone();
            scope.query::<DocumentListPrimitive>(move |query| {
                probe.reach::<DocumentListPrimitive>();
                assert_eq!(query.context.session_id.as_ref(), "s-1");
                Ok(QueryOutput::Ready(Answer {
                    value: empty_list(),
                    warnings: vec![Warning {
                        code: ErrorCode::new("history.lagged").unwrap(),
                        message: "behind".to_owned(),
                        details: None,
                    }],
                }))
            })?;
            let probe = document.clone();
            scope.query::<DocumentOutlinePrimitive>(move |query| {
                probe.reach::<DocumentOutlinePrimitive>();
                let waits = probe.wait();
                Ok(QueryOutput::WaitForPath {
                    path: query.payload.path,
                    need_model: true,
                    resume: Box::new(move |_| {
                        drop(waits);
                        Ok(Box::new(|_| Ok(outline().into())))
                    }),
                })
            })?;
            let probe = document.clone();
            scope.query::<DocumentMetadataPrimitive>(move |_| {
                probe.reach::<DocumentMetadataPrimitive>();
                Ok(QueryOutput::Run(Box::new(|_| {
                    panic!("a task of the test panics")
                })))
            })?;
            let probe = document.clone();
            scope.query::<DocumentLinksPrimitive>(move |_| {
                probe.reach::<DocumentLinksPrimitive>();
                panic!("a handler of the test panics")
            })?;
            refuse::<DocumentViewPrimitive>(scope, &document)?;
            refuse::<DocumentBacklinksPrimitive>(scope, &document)
        })
        .query::<DocumentListPrimitive>()
        .query::<DocumentMetadataPrimitive>()
        .query::<DocumentOutlinePrimitive>()
        .query::<DocumentViewPrimitive>()
        .query::<DocumentLinksPrimitive>()
        .query::<DocumentBacklinksPrimitive>(),
        ServiceSpec::new("index", move |scope| {
            refuse::<IndexStatusPrimitive>(scope, &index)?;
            accept_job::<IndexUpdatePrimitive>(scope, index.clone())?;
            accept_job::<IndexRebuildPrimitive>(scope, index)
        })
        .query::<IndexStatusPrimitive>()
        .job::<IndexUpdatePrimitive>()
        .job::<IndexRebuildPrimitive>(),
        ServiceSpec::new("search", move |scope| {
            refuse::<SearchQueryPrimitive>(scope, &search)?;
            refuse::<SearchFindPrimitive>(scope, &search)
        })
        .query::<SearchQueryPrimitive>()
        .query::<SearchFindPrimitive>(),
    ]
}

/// Dispatcher driven step by step on the test thread, with a manual clock.
struct Harness {
    runtime: Runtime,
    core: ServerCore,
    inbox: Receiver<CoreMessage>,
    clock: Arc<ManualClock>,
    log: Arc<std::sync::Mutex<Vec<String>>>,
}

impl Harness {
    fn new(services: Vec<ServiceSpec>, mode: StartupMode, max_message_bytes: u64) -> Self {
        let catalog = build_catalog(mode).unwrap();
        Self::with_catalog(services, &catalog, max_message_bytes)
    }

    fn with_catalog(
        services: Vec<ServiceSpec>,
        catalog: &PrimitiveRegistry,
        max_message_bytes: u64,
    ) -> Self {
        let clock = Arc::new(ManualClock::new(0));
        let (log, messages) = Log::recording();
        let mut setup = crate::dispatch::testing::TestCore::setup(StartupMode::Full, 1024);
        setup.catalog = catalog.clone();
        let (core, inbox) = ServerCore::new(setup);
        let threads = Threads::default();
        let links = ServiceLinks {
            follow_ups: FollowUpQueue::new(8, || Box::new(Reconcile)),
            timers: TimerQueue::default(),
            signals: PathSignals::default(),
            events: EventOutlet::new(log.clone()),
        };
        let mut bus = Bus::default();
        let routes = register_services(&mut bus, services, catalog).unwrap();
        let worker_inbox = core.worker_inbox();
        let queries =
            WorkerPool::start(&threads, "query", 1, 1, &worker_inbox, QueryJob::run).unwrap();
        let runtime = Runtime {
            bus,
            routes,
            links,
            queries,
            max_message_bytes: ByteSize(max_message_bytes),
            clock: Arc::<ManualClock>::clone(&clock),
            log,
            state: RuntimeState::default(),
        };
        Self {
            runtime,
            core,
            inbox,
            clock,
            log: messages,
        }
    }

    fn full() -> Self {
        Self::new(all_services(&Probe::default()), StartupMode::Full, 1 << 20)
    }

    fn context(&self, id: &str) -> DispatchContext {
        DispatchContext {
            deadline: self.clock.instant() + Duration::from_secs(30),
            ..context(id, None)
        }
    }

    fn send(&self, request: mdctrl_protocol::WireRequest, id: &str) -> Recorder<Reply<Value>> {
        self.send_with(request, self.context(id))
    }

    fn send_with(
        &self,
        request: mdctrl_protocol::WireRequest,
        context: DispatchContext,
    ) -> Recorder<Reply<Value>> {
        let replies = Recorder::default();
        let sink = Box::new(replies.clone());
        self.core.dispatch(request, context, sink).unwrap();
        replies
    }

    /// Handles the request that was just sent and nothing else. A fast query thread may have queued
    /// its result already, which [`step`](Self::step) would handle as well.
    fn start_request(&mut self) {
        let message = self.inbox.try_recv().unwrap();
        assert!(matches!(message, CoreMessage::Request(_)));
        self.runtime.handle(message);
    }

    /// Handles everything that is queued now.
    fn step(&mut self) {
        while let Ok(message) = self.inbox.try_recv() {
            self.runtime.handle(message);
        }
        self.runtime.advance();
    }

    /// Handles messages until a reply has arrived.
    fn wait_for(&mut self, replies: &Recorder<Reply<Value>>) -> Reply<Value> {
        self.step();
        loop {
            if let Some(reply) = replies.take().pop() {
                return reply;
            }
            let message = self.inbox.recv_timeout(Duration::from_secs(10)).unwrap();
            self.runtime.handle(message);
            self.runtime.advance();
        }
    }
}

// Catalog.

#[test]
fn both_modes_accept_exactly_their_services() {
    let full = build_catalog(StartupMode::Full).unwrap();
    let mut bus = Bus::default();
    let routes = register_services(&mut bus, all_services(&Probe::default()), &full).unwrap();
    assert_eq!(routes.len(), 12);
    assert_eq!(full.descriptors().count(), 21);

    let inspect = build_catalog(StartupMode::Inspect).unwrap();
    let status_services = || {
        vec![
            ServiceSpec::new("workspace", unavailable::<WorkspaceStatusPrimitive>)
                .query::<WorkspaceStatusPrimitive>(),
            ServiceSpec::new("index", unavailable::<IndexStatusPrimitive>)
                .query::<IndexStatusPrimitive>(),
        ]
    };
    let routes = register_services(&mut Bus::default(), status_services(), &inspect).unwrap();
    assert_eq!(routes.len(), 2);
    assert!(register_services(&mut Bus::default(), status_services(), &full).is_err());
    let services = all_services(&Probe::default());
    assert!(register_services(&mut Bus::default(), services, &inspect).is_err());
}

#[test]
fn every_difference_between_catalog_routes_and_handlers_is_named() {
    let catalog = build_catalog(StartupMode::Inspect).unwrap();
    let workspace = || {
        ServiceSpec::new("workspace", unavailable::<WorkspaceStatusPrimitive>)
            .query::<WorkspaceStatusPrimitive>()
    };
    let nothing = |_: &mut RegistrationScope<'_, '_>| Ok(());
    let cases: [(Vec<ServiceSpec>, &str); 8] = [
        (
            vec![
                workspace(),
                ServiceSpec::new("index", |scope| {
                    scope.job::<IndexStatusPrimitive>(|_| {
                        Err(ErrorReport::new(WorkspaceError::NotInitialized))
                    })
                })
                .query::<IndexStatusPrimitive>(),
            ],
            "index.status has a handler of another kind",
        ),
        (
            vec![
                workspace(),
                ServiceSpec::new("index", |scope| {
                    unavailable::<IndexStatusPrimitive>(scope)?;
                    scope.job::<IndexStatusPrimitive>(|_| {
                        Err(ErrorReport::new(WorkspaceError::NotInitialized))
                    })
                })
                .query::<IndexStatusPrimitive>(),
            ],
            "index.status has two handlers",
        ),
        (
            vec![workspace()],
            "index.status has no route and no handler",
        ),
        (
            vec![
                workspace(),
                ServiceSpec::new("index", nothing).query::<IndexStatusPrimitive>(),
            ],
            "index.status has no handler",
        ),
        (
            vec![
                workspace(),
                ServiceSpec::new("index", unavailable::<IndexStatusPrimitive>),
            ],
            "index.status has no route",
        ),
        (
            vec![
                workspace(),
                ServiceSpec::new("index", unavailable::<IndexStatusPrimitive>)
                    .job::<IndexStatusPrimitive>(),
            ],
            "index.status has a route of another kind",
        ),
        (
            vec![
                workspace(),
                ServiceSpec::new("index", unavailable::<IndexStatusPrimitive>)
                    .query::<IndexStatusPrimitive>()
                    .query::<IndexStatusPrimitive>(),
            ],
            "index.status has two routes",
        ),
        (
            vec![
                workspace(),
                ServiceSpec::new("index", unavailable::<IndexStatusPrimitive>)
                    .query::<IndexStatusPrimitive>(),
                ServiceSpec::new("search", unavailable::<SearchFindPrimitive>)
                    .query::<SearchFindPrimitive>(),
            ],
            "search.find has no descriptor",
        ),
    ];
    for (services, expected) in cases {
        let report = register_services(&mut Bus::default(), services, &catalog)
            .err()
            .unwrap();
        assert_eq!(report.primary().code().as_ref(), "internal");
        let text = crate::dispatch::describe_for_log(&report);
        assert!(text.contains(expected), "{text}");
    }
}

#[test]
fn services_stay_inside_their_namespace() {
    let empty = PrimitiveRegistry::new();
    let register = |service| {
        let report = register_services(&mut Bus::default(), vec![service], &empty);
        crate::dispatch::describe_for_log(&report.err().unwrap())
    };
    let query = register(ServiceSpec::new(
        "search",
        unavailable::<IndexStatusPrimitive>,
    ));
    assert!(query.contains("namespace conflict"), "{query}");
    let command = register(ServiceSpec::new("document", |scope| {
        scope.command(|_: Reconcile| Ok(()))
    }));
    assert!(command.contains("namespace conflict"), "{command}");
    let event = register(ServiceSpec::new("index", |scope| {
        scope.event("document.changed", |_: &Changed| {})?;
        scope.event("document.changed", |_: &Changed| {})
    }));
    assert!(event.contains("already subscribes"), "{event}");
}

// Events.

pub(super) struct Changed(u32);

impl BusEvent for Changed {
    fn topic(&self) -> EventTopic {
        EventTopic::new("document.changed").unwrap()
    }
}

/// Publishes the given number of changes.
struct Publish(u32);

impl CommandBody for Publish {
    const NAME: &'static str = "workspace.publish";
}

struct Observe(u32);

impl CommandBody for Observe {
    const NAME: &'static str = "index.observe";
}

#[test]
fn events_reach_each_service_once_and_never_dispatch_recursively() {
    let calls = Rc::new(RefCell::new(Vec::new()));
    let queue = FollowUpQueue::new(8, || Box::new(Reconcile));
    let is_delivering = Rc::new(Cell::new(false));
    let index = {
        let (calls, observed) = (Rc::clone(&calls), Rc::clone(&calls));
        let (delivering, delivered) = (Rc::clone(&is_delivering), Rc::clone(&is_delivering));
        let queue = queue.clone();
        ServiceSpec::new("index", move |scope| {
            scope.event("document.changed", move |event: &Changed| {
                delivering.set(true);
                calls.borrow_mut().push(format!("index {}", event.0));
                queue.push(Observe(event.0));
                delivering.set(false);
            })?;
            scope.command(move |command: Observe| {
                assert!(!delivered.get());
                observed.borrow_mut().push(format!("observe {}", command.0));
                Ok(())
            })
        })
    };
    let history = {
        let calls = Rc::clone(&calls);
        ServiceSpec::new("history", move |scope| {
            scope.event("document.changed", move |event: &Changed| {
                calls.borrow_mut().push(format!("history {}", event.0));
            })
        })
    };
    let workspace = ServiceSpec::new("workspace", |scope| {
        let publisher = scope.publisher();
        scope.command(move |command: Publish| {
            (1..=command.0).for_each(|number| publisher.publish(Changed(number)));
            Ok(())
        })
    });
    let services = vec![index, history, workspace];
    let mut harness = Harness::with_catalog(services, &PrimitiveRegistry::new(), 1 << 20);
    harness.runtime.links.follow_ups = queue.clone();
    queue.push(Publish(2));
    harness.step();
    // Both observations have the same key, so only the later one runs.
    let expected = ["index 1", "history 1", "index 2", "history 2", "observe 2"];
    assert_eq!(*calls.borrow(), expected);
}

#[test]
fn events_are_forwarded_after_the_transport_attached() {
    let mut harness = Harness::full();
    let events = harness.runtime.links.events.clone();
    let topic = || mdctrl_protocol::EventTopic::new("document.changed").unwrap();
    events.publish(topic(), EventScope::Workspace, &"early");
    let sink = Recorder::<ServerEvent>::default();
    harness.core.attach_events(Box::new(sink.clone())).unwrap();
    harness.step();
    events.publish(topic(), EventScope::Workspace, &"first");
    events.publish(topic(), EventScope::Workspace, &"second");
    let payloads: Vec<_> = sink.take().into_iter().map(|event| event.payload).collect();
    let expected = ["first", "second"].map(|text| Value::String(text.to_owned()));
    assert_eq!(payloads, expected);
}

// Requests.

#[test]
fn requests_are_answered_from_every_kind_of_output() {
    let mut harness = Harness::full();
    let list = harness.send(list_request("r-1"), "r-1");
    let reply = harness.wait_for(&list);
    assert_eq!(reply.warnings()[0].code.as_ref(), "history.lagged");
    assert!(reply.is_ok());

    let outline = harness.send(outline_request("r-2", "a.md"), "r-2");
    let other = harness.send(outline_request("r-3", "b.md"), "r-3");
    harness.step();
    assert_eq!(harness.runtime.pending(), 2);
    let signal = |name, is_model_settled| PathReady {
        path: path(name),
        found: Found::Missing,
        is_model_settled,
    };
    harness.runtime.links.signals.send(signal("a.md", false));
    harness.step();
    assert!(outline.take().is_empty());
    harness.runtime.links.signals.send(signal("a.md", true));
    assert!(harness.wait_for(&outline).is_ok());
    assert!(other.take().is_empty());
    assert_eq!(harness.runtime.pending(), 1);
}

#[test]
fn refused_requests_name_the_reason_once() {
    let mut harness = Harness::full();
    let ping = wire_request::<PingPrimitive>("r-1", Default::default());
    let reply = harness.send(ping, "r-1");
    assert_eq!(
        code(&harness.wait_for(&reply)),
        "protocol.unsupported_primitive"
    );

    let mut invalid = list_request("r-2");
    invalid.payload = Value::String("not an object".to_owned());
    let reply = harness.send(invalid, "r-2");
    assert_eq!(code(&harness.wait_for(&reply)), "protocol.invalid_message");

    let status = wire_request::<WorkspaceStatusPrimitive>("r-3", Default::default());
    let reply = harness.send(status, "r-3");
    let reply = harness.wait_for(&reply);
    let expected = report_to_error_info(ErrorReport::new(WorkspaceError::NotInitialized));
    assert_eq!(reply.error(), Some(&expected));

    let update = wire_request::<IndexRebuildPrimitive>("r-4", Default::default());
    let reply = harness.send(update, "r-4");
    assert_eq!(code(&harness.wait_for(&reply)), "internal");
}

#[test]
fn oversized_replies_become_a_limit_error() {
    let services = all_services(&Probe::default());
    let mut harness = Harness::new(services, StartupMode::Full, 64);
    let reply = harness.send(list_request("r-1"), "r-1");
    let reply = harness.wait_for(&reply);
    assert_eq!(code(&reply), "protocol.limit_exceeded");
}

/// Failures obey the limit as well, and keep their code as long as possible.
#[test]
fn oversized_failures_are_shortened() {
    let long = "x".repeat(20_000);
    let errors: [fn(&str) -> ErrorReport; 3] = [
        // Long details, and the message repeats them.
        |long| {
            ErrorReport::new(WorkspaceError::StateInvalid {
                reason: long.to_owned(),
            })
        },
        // Only a related error is long.
        |long| {
            let mut report = ErrorReport::new(WorkspaceError::NotInitialized);
            report.push(WorkspaceError::StateInvalid {
                reason: long.to_owned(),
            });
            report
        },
        // Only the details are long.
        |long| {
            ErrorReport::new(WorkspaceError::PathRejected {
                path: Some(long.to_owned()),
                reason: "the file has several names".to_owned(),
            })
        },
    ];
    let expected = [
        "workspace.state_invalid",
        "workspace.not_initialized",
        "path.rejected",
    ];
    for (error, expected) in errors.into_iter().zip(expected) {
        for is_task in [false, true] {
            let long = long.clone();
            let mut harness = outline_harness(move |_| {
                let long = long.clone();
                if is_task {
                    Ok(QueryOutput::Run(Box::new(move |_| Err(error(&long)))))
                } else {
                    Err(error(&long))
                }
            });
            harness.runtime.max_message_bytes = ByteSize(1024);
            let replies = harness.send(outline_request("r-1", "a.md"), "r-1");
            let reply = harness.wait_for(&replies);
            assert_eq!(code(&reply), expected);
            let response = mdctrl_protocol::Response {
                id: "r-1".parse().unwrap(),
                primitive: DocumentOutlinePrimitive::descriptor().id.clone(),
                meta: None,
                reply,
            };
            let size = mdctrl_protocol::codec::encode_json(&response)
                .unwrap()
                .len();
            assert!(size <= 1024, "{expected}: {size}");
        }
    }
}

#[test]
fn panics_fail_one_request_only() {
    let mut harness = Harness::full();
    let links = wire_request::<DocumentLinksPrimitive>(
        "r-1",
        DocumentLinksRequest {
            path: path("a.md"),
            page: PageRequest {
                offset: 0,
                limit: 10,
            },
        },
    );
    let handler = harness.send(links, "r-1");
    assert_eq!(code(&harness.wait_for(&handler)), "internal");
    for _ in 0..3 {
        let task = harness.send(metadata_request("r-2", "a.md"), "r-2");
        assert_eq!(code(&harness.wait_for(&task)), "internal");
    }
    let list = harness.send(list_request("r-3"), "r-3");
    assert!(harness.wait_for(&list).is_ok());
    let log = harness.log.lock().unwrap();
    assert!(log.iter().any(|line| line.contains("handler panicked")));
    assert!(log.iter().any(|line| line.contains("task panicked")));
}

#[test]
fn waiting_requests_end_by_cancellation_or_deadline() {
    let mut harness = Harness::full();
    let cancelled = harness.send(outline_request("r-1", "a.md"), "r-1");
    let expired = harness.send(outline_request("r-2", "a.md"), "r-2");
    let mut later = harness.context("r-3");
    later.deadline += Duration::from_secs(30);
    let waiting = harness.send_with(outline_request("r-3", "a.md"), later);
    harness.step();
    assert_eq!(harness.runtime.pending(), 3);

    let session = SessionId::new("s-1").unwrap();
    harness
        .core
        .cancel(SessionId::new("s-2").unwrap(), "r-1".parse().unwrap());
    harness.core.cancel(session, "r-1".parse().unwrap());
    harness.step();
    let replies = cancelled.take();
    assert_eq!(replies.len(), 1);
    assert_eq!(code(&replies[0]), "runtime.cancelled");

    harness.clock.advance(Duration::from_secs(29));
    harness.step();
    assert!(expired.take().is_empty());
    harness.clock.advance(Duration::from_secs(1));
    harness.step();
    let replies = expired.take();
    assert_eq!(replies.len(), 1);
    assert_eq!(code(&replies[0]), "runtime.timeout");

    assert_eq!(harness.runtime.pending(), 1);
    harness.runtime.links.signals.send(PathReady {
        path: path("a.md"),
        found: Found::Missing,
        is_model_settled: true,
    });
    assert!(harness.wait_for(&waiting).is_ok());
    assert!(cancelled.take().is_empty() && expired.take().is_empty());
    assert_eq!(harness.runtime.pending(), 0);
}

#[test]
fn late_results_of_a_running_task_are_dropped() {
    let (release, gate) = channel::<()>();
    let gate = Arc::new(std::sync::Mutex::new(gate));
    let (started, is_started) = channel();
    let saw_cancel = Arc::new(AtomicBool::new(false));
    let saw = Arc::clone(&saw_cancel);
    let mut catalog = PrimitiveRegistry::new();
    let descriptor = DocumentOutlinePrimitive::descriptor().clone();
    catalog.register(descriptor).unwrap();
    let service = ServiceSpec::new("document", |scope| {
        scope.query::<DocumentOutlinePrimitive>(move |_| {
            let (gate, saw) = (Arc::clone(&gate), Arc::clone(&saw));
            let started = started.clone();
            Ok(QueryOutput::Run(Box::new(move |context| {
                started.send(()).unwrap();
                gate.lock().unwrap().recv().unwrap();
                saw.store(context.check().is_err(), Ordering::SeqCst);
                Ok(outline().into())
            })))
        })
    })
    .query::<DocumentOutlinePrimitive>();
    let mut harness = Harness::with_catalog(vec![service], &catalog, 1 << 20);
    let running = harness.send(outline_request("r-1", "a.md"), "r-1");
    harness.step();
    is_started.recv_timeout(Duration::from_secs(10)).unwrap();
    harness.clock.advance(Duration::from_secs(30));
    harness.step();
    assert_eq!(code(&running.take()[0]), "runtime.timeout");
    release.send(()).unwrap();
    let late = harness.inbox.recv_timeout(Duration::from_secs(10)).unwrap();
    assert!(matches!(
        late,
        CoreMessage::Worker(WorkerMessage::QueryDone { .. })
    ));
    harness.runtime.handle(late);
    assert!(running.take().is_empty());
    assert!(saw_cancel.load(Ordering::SeqCst));
}

type OutlineResult = Result<QueryOutput<DocumentOutline>, ErrorReport>;

/// Harness with `document.outline` only, answered by `handler`. The handler can move the clock.
fn outline_harness(handler: impl Fn(&Arc<ManualClock>) -> OutlineResult + 'static) -> Harness {
    let mut catalog = PrimitiveRegistry::new();
    let descriptor = DocumentOutlinePrimitive::descriptor().clone();
    catalog.register(descriptor).unwrap();
    let clock = Rc::new(std::cell::OnceCell::<Arc<ManualClock>>::new());
    let used = Rc::clone(&clock);
    let service = ServiceSpec::new("document", |scope| {
        scope.query::<DocumentOutlinePrimitive>(move |_| handler(used.get().unwrap()))
    })
    .query::<DocumentOutlinePrimitive>();
    let harness = Harness::with_catalog(vec![service], &catalog, 1 << 20);
    clock.set(Arc::clone(&harness.clock)).ok().unwrap();
    harness
}

/// More than the time limit of every request here.
const TOO_LONG: Duration = Duration::from_secs(31);

#[test]
fn an_answer_after_the_deadline_is_a_timeout() {
    // The handler itself takes too long, whatever it returns.
    let outputs: [fn() -> OutlineResult; 4] = [
        || Ok(QueryOutput::Ready(outline().into())),
        || Err(ErrorReport::new(WorkspaceError::NotInitialized)),
        || {
            Ok(QueryOutput::Run(Box::new(|_| {
                panic!("the task must not run")
            })))
        },
        || {
            Ok(QueryOutput::WaitForPath {
                path: path("a.md"),
                need_model: false,
                resume: Box::new(|_| panic!("the query must not go on")),
            })
        },
    ];
    for output in outputs {
        let mut harness = outline_harness(move |clock| {
            clock.advance(TOO_LONG);
            output()
        });
        let replies = harness.send(outline_request("r-1", "a.md"), "r-1");
        harness.step();
        let replies = replies.take();
        assert_eq!(replies.len(), 1);
        assert_eq!(code(&replies[0]), "runtime.timeout");
        assert_eq!(harness.runtime.pending(), 0);
        let log = harness.log.lock().unwrap();
        assert!(log.iter().all(|line| !line.contains("panicked")), "{log:?}");
    }
}

#[test]
fn a_result_that_waits_in_the_queue_beyond_the_deadline_is_a_timeout() {
    let task = |_: &Arc<ManualClock>| Ok(QueryOutput::Run(Box::new(|_| Ok(outline().into()))));
    let mut harness = outline_harness(task);
    let replies = harness.send(outline_request("r-1", "a.md"), "r-1");
    harness.start_request();
    let done = harness.inbox.recv_timeout(Duration::from_secs(10)).unwrap();
    harness.clock.advance(TOO_LONG);
    harness.runtime.handle(done);
    harness.runtime.advance();
    let replies = replies.take();
    assert_eq!(replies.len(), 1);
    assert_eq!(code(&replies[0]), "runtime.timeout");
}

#[test]
fn a_document_that_becomes_ready_after_the_deadline_resumes_nothing() {
    let wait = |_: &Arc<ManualClock>| {
        Ok(QueryOutput::WaitForPath {
            path: path("a.md"),
            need_model: false,
            resume: Box::new(|_| panic!("the query must not go on")),
        })
    };
    let mut harness = outline_harness(wait);
    let replies = harness.send(outline_request("r-1", "a.md"), "r-1");
    harness.step();
    harness.runtime.links.signals.send(PathReady {
        path: path("a.md"),
        found: Found::Missing,
        is_model_settled: true,
    });
    harness.clock.advance(TOO_LONG);
    harness.step();
    let replies = replies.take();
    assert_eq!(replies.len(), 1);
    assert_eq!(code(&replies[0]), "runtime.timeout");
    let log = harness.log.lock().unwrap();
    assert!(log.iter().all(|line| !line.contains("panicked")), "{log:?}");
}

type Resumed = Result<QueryTask<DocumentOutline>, ErrorReport>;

/// Harness whose requests wait for `a.md` and go on with `resume`.
fn waiting_harness(resume: impl Fn(&ManualClock) -> Resumed + Clone + 'static) -> Harness {
    outline_harness(move |clock| {
        let (clock, resume) = (Arc::clone(clock), resume.clone());
        Ok(QueryOutput::WaitForPath {
            path: path("a.md"),
            need_model: false,
            resume: Box::new(move |_| resume(&clock)),
        })
    })
}

fn announce(harness: &Harness) {
    harness.runtime.links.signals.send(PathReady {
        path: path("a.md"),
        found: Found::Missing,
        is_model_settled: true,
    });
}

/// Handles messages until the query thread has nothing left to report.
fn settle(harness: &mut Harness) {
    harness.step();
    while harness.runtime.pending() > 0 {
        let message = harness.inbox.recv_timeout(Duration::from_secs(10)).unwrap();
        harness.runtime.handle(message);
        harness.runtime.advance();
    }
}

#[test]
fn a_waiting_query_that_resumes_too_slowly_is_a_timeout() {
    type Resume = fn() -> Resumed;
    let results: [(Resume, &str); 3] = [
        (
            || Err(ErrorReport::new(WorkspaceError::NotInitialized)),
            "workspace.not_initialized",
        ),
        (|| Ok(Box::new(|_| Ok(outline().into()))), "ok"),
        (|| panic!("a resumed query of the test panics"), "internal"),
    ];
    for (result, in_time) in results {
        for is_late in [false, true] {
            let mut harness = waiting_harness(move |clock| {
                if is_late {
                    clock.advance(TOO_LONG);
                }
                result()
            });
            let replies = harness.send(outline_request("r-1", "a.md"), "r-1");
            harness.step();
            announce(&harness);
            settle(&mut harness);
            // Another signal finds nobody.
            announce(&harness);
            harness.step();
            let replies = replies.take();
            assert_eq!(replies.len(), 1);
            let actual = if replies[0].is_ok() {
                "ok"
            } else {
                code(&replies[0])
            };
            let expected = if is_late { "runtime.timeout" } else { in_time };
            assert_eq!(actual, expected, "{in_time}, late: {is_late}");
            // The cause of an internal error stays in the log, although the client sees a timeout.
            let log = harness.log.lock().unwrap();
            let is_logged = log.iter().any(|line| line.contains("query panicked"));
            assert_eq!(is_logged, in_time == "internal", "{log:?}");
        }
    }
}

/// The first request uses up the time of all others, which then must not go on.
#[test]
fn requests_that_expire_while_another_one_resumes_do_not_go_on() {
    let resumed = Arc::new(AtomicUsize::new(0));
    let counter = Arc::clone(&resumed);
    let mut harness = waiting_harness(move |clock| {
        counter.fetch_add(1, Ordering::SeqCst);
        clock.advance(TOO_LONG);
        Ok(Box::new(|_| Ok(outline().into())))
    });
    let mut patient = harness.context("r-3");
    patient.deadline += TOO_LONG * 3;
    let replies = ["r-1", "r-2"].map(|id| harness.send(outline_request(id, "a.md"), id));
    let last = harness.send_with(outline_request("r-3", "a.md"), patient);
    harness.step();
    announce(&harness);
    settle(&mut harness);
    for replies in replies {
        let replies = replies.take();
        assert_eq!(replies.len(), 1);
        assert_eq!(code(&replies[0]), "runtime.timeout");
    }
    // This one had more time, so it is resumed and answered.
    let last = last.take();
    assert_eq!(last.len(), 1);
    assert!(last[0].is_ok());
    assert_eq!(resumed.load(Ordering::SeqCst), 2);
}

#[test]
fn a_cancelled_request_is_not_resumed() {
    let mut harness = waiting_harness(|_| panic!("the query must not go on"));
    let replies = harness.send(outline_request("r-1", "a.md"), "r-1");
    harness.step();
    announce(&harness);
    let session = SessionId::new("s-1").unwrap();
    harness.core.cancel(session, "r-1".parse().unwrap());
    harness.step();
    let replies = replies.take();
    assert_eq!(replies.len(), 1);
    assert_eq!(code(&replies[0]), "runtime.cancelled");
    assert_eq!(harness.runtime.pending(), 0);
}

/// Tasks measure the same time as the dispatcher.
#[test]
fn a_running_task_notices_the_deadline_before_the_dispatcher_does() {
    let (release, gate) = channel::<()>();
    let gate = Arc::new(std::sync::Mutex::new(gate));
    let mut harness = outline_harness(move |_| {
        let gate = Arc::clone(&gate);
        Ok(QueryOutput::Run(Box::new(move |context| {
            context.check()?;
            gate.lock().unwrap().recv().unwrap();
            context.check()?;
            panic!("the task must stop")
        })))
    });
    let replies = harness.send(outline_request("r-1", "a.md"), "r-1");
    harness.step();
    harness.clock.advance(TOO_LONG);
    release.send(()).unwrap();
    let done = harness.inbox.recv_timeout(Duration::from_secs(10)).unwrap();
    let CoreMessage::Worker(WorkerMessage::QueryDone { reply, .. }) = &done else {
        panic!("the task reports its end");
    };
    assert_eq!(code(reply), "runtime.timeout");
    harness.runtime.handle(done);
    assert_eq!(code(&replies.take()[0]), "runtime.timeout");
}

#[test]
fn the_first_of_cancellation_and_result_decides() {
    for is_cancelled_first in [true, false] {
        let task = |_: &Arc<ManualClock>| Ok(QueryOutput::Run(Box::new(|_| Ok(outline().into()))));
        let mut harness = outline_harness(task);
        let replies = harness.send(outline_request("r-1", "a.md"), "r-1");
        harness.start_request();
        let done = harness.inbox.recv_timeout(Duration::from_secs(10)).unwrap();
        let cancel = CoreMessage::CancelRequest {
            session_id: SessionId::new("s-1").unwrap(),
            request_id: "r-1".parse().unwrap(),
        };
        let messages = if is_cancelled_first {
            [cancel, done]
        } else {
            [done, cancel]
        };
        for message in messages {
            harness.runtime.handle(message);
        }
        harness.runtime.advance();
        let replies = replies.take();
        assert_eq!(replies.len(), 1);
        assert_eq!(replies[0].is_ok(), !is_cancelled_first);
        assert_eq!(harness.runtime.pending(), 0);
    }
}

/// The job runs, so a timeout would be wrong. See the promise in the design of deadlines.
#[test]
fn a_job_that_was_accepted_slowly_is_still_accepted() {
    let mut catalog = PrimitiveRegistry::new();
    let descriptor = IndexRebuildPrimitive::descriptor().clone();
    catalog.register(descriptor).unwrap();
    let clock = Rc::new(std::cell::OnceCell::<Arc<ManualClock>>::new());
    let used = Rc::clone(&clock);
    let service = ServiceSpec::new("index", |scope| {
        scope.job::<IndexRebuildPrimitive>(move |job| {
            used.get().unwrap().advance(TOO_LONG);
            Ok(Accepted {
                job_id: job.ticket.job_id,
            })
        })
    })
    .job::<IndexRebuildPrimitive>();
    let mut harness = Harness::with_catalog(vec![service], &catalog, 1 << 20);
    clock.set(Arc::clone(&harness.clock)).ok().unwrap();
    let context = DispatchContext {
        job: Some(ticket("job-1")),
        ..harness.context("r-1")
    };
    let request = wire_request::<IndexRebuildPrimitive>("r-1", Default::default());
    let replies = harness.send_with(request, context);
    harness.step();
    assert!(replies.take()[0].is_ok());
}

fn ticket(id: &str) -> JobTicket {
    JobTicket {
        job_id: JobId::new(id).unwrap(),
        cancel: CancelToken::default(),
        sink: Arc::new(Recorder::default()),
    }
}

#[test]
fn jobs_start_before_the_deadline_and_end_with_their_session() {
    let probe = Probe::default();
    let mut harness = Harness::new(all_services(&probe), StartupMode::Full, 1 << 20);
    let request = |id| wire_request::<IndexRebuildPrimitive>(id, Default::default());
    let expired = DispatchContext {
        deadline: harness.clock.instant(),
        job: Some(ticket("job-1")),
        ..harness.context("r-1")
    };
    let reply = harness.send_with(request("r-1"), expired);
    assert_eq!(code(&harness.wait_for(&reply)), "runtime.timeout");
    assert!(probe.jobs.take().is_empty());

    let accepted = DispatchContext {
        job: Some(ticket("job-2")),
        ..harness.context("r-2")
    };
    let reply = harness.send_with(request("r-2"), accepted);
    assert!(harness.wait_for(&reply).is_ok());
    let started = probe.jobs.take();
    let waiting = harness.send(outline_request("r-3", "a.md"), "r-3");
    harness.step();
    harness.core.close_session(SessionId::new("s-2").unwrap());
    harness.step();
    assert!(!started[0].cancel.is_cancelled());
    harness.core.close_session(SessionId::new("s-1").unwrap());
    harness.step();
    assert!(started[0].cancel.is_cancelled());
    assert_eq!(code(&waiting.take()[0]), "runtime.cancelled");
    assert_eq!(harness.runtime.pending(), 0);
}

// Queues.

#[test]
fn a_full_worker_queue_never_blocks_and_keeps_the_order() {
    let (core, inbox) = ServerCore::new(crate::dispatch::testing::TestCore::setup(
        StartupMode::Full,
        1024,
    ));
    let threads = Threads::default();
    let (release, gate) = channel::<()>();
    let gate = std::sync::Mutex::new(gate);
    let (done, results) = channel();
    let work = move |task: u32, inbox: &WorkerInbox| {
        gate.lock().unwrap().recv().unwrap();
        done.send(task).unwrap();
        inbox.send(WorkerMessage::Command(Box::new(Reconcile)));
    };
    let mut pool = WorkerPool::start(&threads, "test", 1, 2, &core.worker_inbox(), work).unwrap();
    let started = Instant::now();
    (0..100).for_each(|task| pool.submit(task));
    assert!(started.elapsed() < Duration::from_secs(5));
    assert!(pool.backlog() >= 97);
    pool.retain(|task| task % 2 == 0 || *task < 10);
    for _ in 0..100 {
        release.send(()).unwrap();
    }
    let expected: Vec<_> = (0..100)
        .filter(|task| task % 2 == 0 || *task < 10)
        .collect();
    for _ in &expected {
        inbox.recv_timeout(Duration::from_secs(10)).unwrap();
        pool.pump();
    }
    assert_eq!(pool.backlog(), 0);
    drop(pool);
    let outcome = threads.wait(Instant::now() + Duration::from_secs(10));
    assert_eq!(outcome, Default::default());
    let results: Vec<_> = results.try_iter().collect();
    assert_eq!(results, expected);
}

/// A shutdown would otherwise wait for every read in the queue.
#[test]
fn a_dropped_pool_finishes_only_the_tasks_that_have_started() {
    let (core, _inbox) = ServerCore::new(crate::dispatch::testing::TestCore::setup(
        StartupMode::Full,
        16,
    ));
    let threads = Threads::default();
    let (release, gate) = channel::<()>();
    let gate = std::sync::Mutex::new(gate);
    let (started, starts) = channel();
    let work = move |task: u32, _: &WorkerInbox| {
        started.send(task).unwrap();
        // Ends with an error once the test has dropped the sender.
        let _ = gate.lock().unwrap().recv();
    };
    let mut pool = WorkerPool::start(&threads, "test", 1, 4, &core.worker_inbox(), work).unwrap();
    (0..8).for_each(|task| pool.submit(task));
    assert_eq!(starts.recv_timeout(Duration::from_secs(10)), Ok(0));
    drop(pool);
    drop(release);
    let outcome = threads.wait(Instant::now() + Duration::from_secs(10));
    assert_eq!(outcome, Default::default());
    assert_eq!(starts.try_iter().count(), 0);
}

/// Without threads a pool can only drop tasks. Keeping them would use more and more memory.
#[test]
fn a_pool_without_threads_keeps_no_tasks() {
    let (core, _inbox) = ServerCore::new(crate::dispatch::testing::TestCore::setup(
        StartupMode::Full,
        16,
    ));
    let work = |_: u32, _: &WorkerInbox| {};
    let threads = Threads::default();
    let mut pool = WorkerPool::start(&threads, "test", 0, 1, &core.worker_inbox(), work).unwrap();
    (0..100).for_each(|task| pool.submit(task));
    assert_eq!(pool.backlog(), 0);
}

/// If the thread ended, the tasks in its queue would be lost and nobody would be told.
#[test]
fn a_task_that_panics_does_not_end_its_thread() {
    let (core, inbox) = ServerCore::new(crate::dispatch::testing::TestCore::setup(
        StartupMode::Full,
        16,
    ));
    let threads = Threads::default();
    let work = |task: u32, inbox: &WorkerInbox| {
        assert!(task % 2 == 1, "a task of the test panics");
        inbox.send(WorkerMessage::Command(Box::new(Observe(task))));
    };
    let mut pool = WorkerPool::start(&threads, "test", 1, 8, &core.worker_inbox(), work).unwrap();
    (0..8).for_each(|task| pool.submit(task));
    for _ in 0..4 {
        let message = inbox.recv_timeout(Duration::from_secs(10)).unwrap();
        assert!(matches!(
            message,
            CoreMessage::Worker(WorkerMessage::Command(_))
        ));
    }
    drop(pool);
    let outcome = threads.wait(Instant::now() + Duration::from_secs(10));
    assert_eq!(outcome, Default::default());
}

/// The report reaches the dispatcher once, whether the work succeeds or panics. A task that gave up
/// reports nothing.
#[test]
fn the_end_of_a_task_is_reported_exactly_once() {
    let (core, inbox) = ServerCore::new(crate::dispatch::testing::TestCore::setup(
        StartupMode::Full,
        16,
    ));
    type Work = fn() -> Option<Observe>;
    let works: [(Work, usize, usize); 3] = [
        (|| Some(Observe(1)), 1, 0),
        (|| None, 0, 0),
        (|| panic!("the work of the test panics"), 1, 1),
    ];
    for (work, reports, logged) in works {
        let (log, messages) = Log::recording();
        report_end(&core.worker_inbox(), &log, work, || Observe(2));
        assert_eq!(inbox.try_iter().count(), reports);
        assert_eq!(messages.lock().unwrap().len(), logged);
    }
}

struct Touch;

impl CommandBody for Touch {
    const NAME: &'static str = "document.touch";
}

#[test]
fn follow_ups_merge_by_path_and_collapse_into_one_reconcile() {
    let queue = FollowUpQueue::new(8192, || Box::new(Reconcile));
    let paths: Vec<_> = (0..10_000)
        .map(|number| path(&format!("{number}.md")))
        .collect();
    for round in 0..100_000 {
        queue.push_for(paths[round % 100].clone(), Touch);
    }
    assert_eq!(queue.len(), 100);
    queue.push(Observe(1));
    for path in &paths[100..8191] {
        queue.push_for(path.clone(), Touch);
    }
    assert_eq!(queue.len(), 8192);
    queue.push_for(paths[8191].clone(), Touch);
    let names: Vec<_> = std::iter::from_fn(|| queue.pop())
        .map(|command| command.name())
        .collect();
    assert_eq!(names, ["index.observe", "workspace.reconcile"]);
    assert!(queue.is_empty());
}

#[test]
fn timers_run_when_due_and_replace_each_other() {
    let observed = Rc::new(RefCell::new(Vec::new()));
    let target = Rc::clone(&observed);
    let service = ServiceSpec::new("index", move |scope| {
        scope.command(move |command: Observe| {
            target.borrow_mut().push(command.0);
            Ok(())
        })
    });
    let mut harness = Harness::with_catalog(vec![service], &PrimitiveRegistry::new(), 1 << 20);
    let timers = harness.runtime.links.timers.clone();
    let now = harness.clock.instant();
    timers.set(now + Duration::from_millis(100), Observe(1));
    timers.set(now + Duration::from_millis(250), Observe(2));
    harness.clock.advance(Duration::from_millis(249));
    harness.step();
    assert!(observed.borrow().is_empty());
    harness.clock.advance(Duration::from_millis(1));
    harness.step();
    harness.step();
    assert_eq!(*observed.borrow(), [2]);
}

#[test]
fn commands_that_fail_are_logged_and_do_not_stop_the_server() {
    let service = ServiceSpec::new("workspace", |scope| {
        scope.command(|_: Reconcile| Err(internal("disk /home/user/secret is gone")))
    });
    let mut harness = Harness::with_catalog(vec![service], &PrimitiveRegistry::new(), 1 << 20);
    harness.runtime.links.follow_ups.push(Reconcile);
    harness.runtime.links.follow_ups.push(Touch);
    harness.step();
    let log = harness.log.lock().unwrap();
    assert_eq!(log.len(), 2);
    assert!(
        log[0].contains("workspace.reconcile failed") && log[0].contains("<outside-workspace>")
    );
    assert!(log[1].contains("unknown command"));
}

// Startup and shutdown.

pub(super) struct Server {
    pub directory: TempDir,
    host: Host,
    log: Arc<std::sync::Mutex<Vec<String>>>,
}

pub(super) type Started = Result<(ServerHandle, EmbeddedClient), ErrorReport>;

impl Server {
    pub fn new() -> Self {
        let directory = TempDir::new();
        let (log, messages) = Log::recording();
        let host = Host {
            log,
            ..Host::default()
        };
        let options = InitOptions {
            root_hint: None,
            cwd: directory.path().to_path_buf(),
        };
        initialize(&host, &options).unwrap();
        Self {
            directory,
            host,
            log: messages,
        }
    }

    pub fn start_with(
        &self,
        services: impl FnOnce(ServiceContext) -> Result<Vec<ServiceSpec>, ErrorReport> + Send + 'static,
    ) -> Started {
        let options = ServerOptions {
            root_hint: None,
            cwd: self.directory.path().to_path_buf(),
            mode: StartupMode::Full,
        };
        let catalog = build_catalog(options.mode).unwrap();
        start_with(&self.host, &options, catalog, services)
    }

    fn start(&self) -> Started {
        self.start_with(|_| Ok(all_services(&Probe::default())))
    }

    fn server_file(&self) -> Option<serde_json::Value> {
        let path = self.directory.path().join(".mdctrl/server.json");
        let bytes = std::fs::read(path).ok()?;
        serde_json::from_slice(&bytes).ok()
    }

    /// Asserts that nothing of the last server is left.
    pub fn assert_released(&self) {
        assert!(self.server_file().is_none());
        let (handle, _client) = self.start().unwrap();
        handle.shutdown().unwrap();
    }
}

pub(super) fn error_code(started: Started) -> String {
    let report = started.err().expect("expected a failure");
    report.primary().code().to_string()
}

#[test]
fn a_started_server_answers_and_shuts_down_cleanly() {
    let server = Server::new();
    for closes_client_first in [true, false] {
        let (mut handle, client) = server.start().unwrap();
        assert_eq!(server.server_file().unwrap()["state"], "serving");
        let core = handle.running_mut().unwrap().core.clone();
        assert_eq!(core.workspace_info().workspace_id, *handle.workspace_id());
        assert_eq!(core.catalog().descriptors().count(), 21);
        let replies = Recorder::default();
        core.dispatch(
            list_request("r-1"),
            context("r-1", None),
            Box::new(replies.clone()),
        )
        .unwrap();
        let waiting = Recorder::default();
        core.dispatch(
            outline_request("r-2", "a.md"),
            context("r-2", None),
            Box::new(waiting.clone()),
        )
        .unwrap();
        assert_eq!(error_code(server.start()), "workspace.locked");
        let mut client = Some(client);
        if closes_client_first {
            client.take().unwrap().close().unwrap();
            assert_eq!(error_code(server.start()), "workspace.locked");
        }
        handle.shutdown().unwrap();
        assert!(replies.take()[0].is_ok());
        let waiting = waiting.take();
        assert_eq!(waiting.len(), 1);
        assert_eq!(code(&waiting[0]), "runtime.session_closed");
        assert!(server.server_file().is_none());
        let refused = core.dispatch(
            list_request("r-3"),
            context("r-3", None),
            Box::new(Recorder::default()),
        );
        assert!(refused.is_err());
        if let Some(client) = client {
            client.close().unwrap();
        }
    }
    server.assert_released();
}

/// Worker that sends results until its input closes, as a scanner does.
fn busy_worker(context: &ServiceContext) -> std::sync::mpsc::SyncSender<()> {
    let (sender, receiver) = sync_channel::<()>(1);
    context
        .threads
        .spawn_worker("test-busy", context.inbox.clone(), move |inbox| {
            while let Err(std::sync::mpsc::TryRecvError::Empty) = receiver.try_recv() {
                inbox.send(WorkerMessage::Command(Box::new(Reconcile)));
            }
        })
        .unwrap();
    sender
}

/// Service that keeps a value until the bus is dropped.
fn keep<T: 'static>(id: &'static str, value: T) -> ServiceSpec {
    ServiceSpec::new(id, move |scope| {
        scope.event("test.never", move |_: &Changed| {
            let _ = &value;
        })
    })
}

#[test]
fn shutdown_does_not_deadlock_with_workers_that_send() {
    let server = Server::new();
    let (handle, _client) = server
        .start_with(|context| {
            let mut services = all_services(&Probe::default());
            for id in ["test-a", "test-b"] {
                services.push(keep(id, busy_worker(&context)));
            }
            Ok(services)
        })
        .unwrap();
    std::thread::sleep(Duration::from_millis(50));
    let started = Instant::now();
    handle.shutdown().unwrap();
    assert!(started.elapsed() < Duration::from_secs(10));
    server.assert_released();
}

#[test]
fn failures_during_startup_release_everything() {
    let server = Server::new();
    let ended = Arc::new(AtomicUsize::new(0));

    // The services cannot be built, but a thread runs already.
    let counter = Arc::clone(&ended);
    let failed = server.start_with(move |context| {
        let (sender, receiver) = sync_channel::<()>(1);
        context
            .threads
            .spawn_worker("test-early", context.inbox.clone(), move |_| {
                let _ = receiver.recv();
                counter.fetch_add(1, Ordering::SeqCst);
            })
            .unwrap();
        drop(sender);
        Err(internal("no services"))
    });
    assert_eq!(error_code(failed), "internal");
    assert_eq!(ended.load(Ordering::SeqCst), 1);
    server.assert_released();

    // The catalog is incomplete.
    let failed = server.start_with(|context| {
        let mut services = all_services(&Probe::default());
        services.pop();
        services.push(keep("test", busy_worker(&context)));
        Ok(services)
    });
    assert_eq!(error_code(failed), "internal");
    server.assert_released();

    // The dispatcher panics before it is ready.
    let failed = server.start_with(|_| panic!("a service of the test panics"));
    assert_eq!(error_code(failed), "internal");
    let log = server.log.lock().unwrap().join("\n");
    assert!(log.contains("thread mdctrl-dispatch panicked"), "{log}");
    server.assert_released();

    // The configuration is invalid, so the lock is taken but no thread starts.
    server.directory.write("mdctrl.toml", "[workspace");
    assert_eq!(error_code(server.start()), "workspace.config_invalid");
    server.directory.write("mdctrl.toml", "");
    server.assert_released();
}

#[test]
fn a_panic_in_a_command_ends_the_dispatcher_but_not_the_shutdown() {
    let server = Server::new();
    let (mut handle, _client) = server
        .start_with(|context| {
            context.links.follow_ups.push(Observe(0));
            let mut services = all_services(&Probe::default());
            services[2] = ServiceSpec::new("index", |scope| {
                unavailable::<IndexStatusPrimitive>(scope)?;
                accept_job::<IndexUpdatePrimitive>(scope, Probe::default())?;
                accept_job::<IndexRebuildPrimitive>(scope, Probe::default())?;
                scope.command(|_: Observe| panic!("a command of the test panics"))
            })
            .query::<IndexStatusPrimitive>()
            .job::<IndexUpdatePrimitive>()
            .job::<IndexRebuildPrimitive>();
            Ok(services)
        })
        .unwrap();
    let core = handle.running_mut().unwrap().core.clone();
    let deadline = Instant::now() + Duration::from_secs(10);
    let is_alive = || {
        let sink = Box::new(Recorder::default());
        core.dispatch(list_request("r-1"), context("r-1", None), sink)
            .is_ok()
    };
    while is_alive() {
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(1));
    }
    let info = report_to_error_info(handle.shutdown().unwrap_err());
    assert_eq!(info.code.as_ref(), "internal");
    let stage = Value::Object([("stage".to_owned(), Value::String("threads".into()))].into());
    assert_eq!(info.details, Some(stage));
    server.assert_released();
}

/// Starts a server with a worker that does not react until the returned sender is used.
fn start_stuck(server: &Server) -> (ServerHandle, EmbeddedClient, std::sync::mpsc::Sender<()>) {
    let (release, gate) = channel::<()>();
    let (mut handle, client) = server
        .start_with(move |context| {
            context
                .threads
                .spawn_worker("test-stuck", context.inbox.clone(), move |_| {
                    let _ = gate.recv();
                })
                .unwrap();
            Ok(all_services(&Probe::default()))
        })
        .unwrap();
    handle.running_mut().unwrap().limit = Duration::from_millis(400);
    (handle, client, release)
}

#[test]
fn a_stuck_thread_keeps_the_workspace_locked() {
    for uses_drop in [false, true] {
        let server = Server::new();
        let (handle, _client, _release) = start_stuck(&server);
        let started = Instant::now();
        if uses_drop {
            drop(handle);
            let log = server.log.lock().unwrap().join("\n");
            assert!(log.contains("did not stop in time: test-stuck"), "{log}");
        } else {
            let info = report_to_error_info(handle.shutdown().unwrap_err());
            assert_eq!(info.code.as_ref(), "internal");
            let names = Value::Array(vec![Value::String("test-stuck".into())]);
            let details = Value::Object([("threads".to_owned(), names)].into());
            assert_eq!(info.details, Some(details));
        }
        let elapsed = started.elapsed();
        assert!(elapsed >= Duration::from_millis(350) && elapsed < Duration::from_secs(5));
        assert_eq!(server.server_file().unwrap()["state"], "draining");
        assert_eq!(error_code(server.start()), "workspace.locked");
    }
}

#[test]
fn a_failed_cleanup_still_releases_the_lock() {
    for uses_drop in [false, true] {
        let server = Server::new();
        let (handle, _client) = server.start().unwrap();
        // A directory in place of the file can be neither replaced nor deleted.
        let path = server.directory.path().join(".mdctrl/server.json");
        std::fs::remove_file(&path).unwrap();
        std::fs::create_dir(&path).unwrap();
        if uses_drop {
            drop(handle);
            let log = server.log.lock().unwrap().join("\n");
            assert!(log.contains("shutdown failed at: server_file"), "{log}");
        } else {
            let info = report_to_error_info(handle.shutdown().unwrap_err());
            let stage = Value::String("server_file".into());
            let details = Value::Object([("stage".to_owned(), stage)].into());
            assert_eq!(info.details, Some(details));
        }
        std::fs::remove_dir(&path).unwrap();
        server.assert_released();
    }
}
