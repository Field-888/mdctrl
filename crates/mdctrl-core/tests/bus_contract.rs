//! Detailed Bus registration, dispatch, event queue and error contracts.

use std::cell::RefCell;
use std::rc::Rc;

use mdctrl_core::{
    Bus, BusCommand, BusError, BusEvent, BusQuery, CommandId, CoreError, ErrorReport,
    EventPublisher, EventTopic, QueryId, Registrar, Registration, Service, ServiceId,
    WorkspaceError,
};
use mdctrl_protocol::Value;

#[derive(Clone)]
struct SharedEvent(i32);

impl BusEvent for SharedEvent {
    fn topic(&self) -> EventTopic {
        EventTopic::new("shared.event").unwrap()
    }
}

struct OtherEvent;
impl BusEvent for OtherEvent {
    fn topic(&self) -> EventTopic {
        EventTopic::new("shared.event").unwrap()
    }
}

struct StringCommand {
    id: &'static str,
    value: i32,
}

impl BusCommand for StringCommand {
    type Output = i32;
    fn id(&self) -> CommandId {
        CommandId::new(self.id).unwrap()
    }
}

struct DifferentCommand {
    id: &'static str,
}

impl BusCommand for DifferentCommand {
    type Output = i32;
    fn id(&self) -> CommandId {
        CommandId::new(self.id).unwrap()
    }
}

struct StringQuery {
    id: &'static str,
}

impl BusQuery for StringQuery {
    type Output = i32;
    fn id(&self) -> QueryId {
        QueryId::new(self.id).unwrap()
    }
}

struct DifferentQuery {
    id: &'static str,
}

impl BusQuery for DifferentQuery {
    type Output = i32;
    fn id(&self) -> QueryId {
        QueryId::new(self.id).unwrap()
    }
}

struct BasicService {
    id: &'static str,
    query_result: i32,
}

impl Service for BasicService {
    fn id(&self) -> ServiceId {
        ServiceId::new(self.id).unwrap()
    }

    fn register(&self, mut registrar: Registrar<'_>) -> Result<Registration, BusError> {
        let command_id = CommandId::new(format!("{}.cmd", self.id))?;
        registrar.register_command::<StringCommand, _>(command_id, |command: StringCommand| {
            Ok(command.value)
        })?;
        let query_id = QueryId::new(format!("{}.query", self.id))?;
        let result = self.query_result;
        registrar.register_query::<StringQuery, _>(query_id, move |_: StringQuery| Ok(result))?;
        Ok(registrar.finish())
    }
}

struct PublisherService {
    publisher: Rc<RefCell<Option<EventPublisher>>>,
}

impl Service for PublisherService {
    fn id(&self) -> ServiceId {
        ServiceId::new("pub").unwrap()
    }

    fn register(&self, mut registrar: Registrar<'_>) -> Result<Registration, BusError> {
        let publisher = registrar.publisher();
        *self.publisher.borrow_mut() = Some(publisher.clone());
        registrar.register_command::<PublishCommand, _>(
            CommandId::new("pub.publish")?,
            move |command: PublishCommand| {
                for value in &command.values {
                    publisher.publish(SharedEvent(*value));
                }
                if command.fail {
                    return Err(BusError::handler(WorkspaceError::NotInitialized));
                }
                Ok(command.values.len() as i32)
            },
        )?;
        Ok(registrar.finish())
    }
}

struct PublishCommand {
    values: Vec<i32>,
    fail: bool,
}

impl BusCommand for PublishCommand {
    type Output = i32;
    fn id(&self) -> CommandId {
        CommandId::new("pub.publish").unwrap()
    }
}

struct Subscriber {
    id: &'static str,
    seen: Rc<RefCell<Vec<(String, i32)>>>,
}

impl Service for Subscriber {
    fn id(&self) -> ServiceId {
        ServiceId::new(self.id).unwrap()
    }

    fn register(&self, mut registrar: Registrar<'_>) -> Result<Registration, BusError> {
        let id = self.id.to_owned();
        let seen = Rc::clone(&self.seen);
        registrar.register_event::<SharedEvent, _>(
            EventTopic::new("shared.event")?,
            move |event: &SharedEvent| {
                seen.borrow_mut().push((id.clone(), event.0));
            },
        )?;
        Ok(registrar.finish())
    }
}

struct RecursiveSubscriber {
    seen: Rc<RefCell<Vec<i32>>>,
}

impl Service for RecursiveSubscriber {
    fn id(&self) -> ServiceId {
        ServiceId::new("recursive").unwrap()
    }

    fn register(&self, mut registrar: Registrar<'_>) -> Result<Registration, BusError> {
        let publisher = registrar.publisher();
        let seen = Rc::clone(&self.seen);
        registrar.register_event::<SharedEvent, _>(
            EventTopic::new("shared.event")?,
            move |event: &SharedEvent| {
                seen.borrow_mut().push(event.0);
                if event.0 == 1 {
                    publisher.publish(SharedEvent(999));
                }
            },
        )?;
        Ok(registrar.finish())
    }
}

struct DuplicateEventService {
    captured: Rc<RefCell<Option<&'static str>>>,
    seen: Rc<RefCell<usize>>,
}

impl Service for DuplicateEventService {
    fn id(&self) -> ServiceId {
        ServiceId::new("duplicate.event").unwrap()
    }

    fn register(&self, mut registrar: Registrar<'_>) -> Result<Registration, BusError> {
        let seen = Rc::clone(&self.seen);
        registrar.register_event::<SharedEvent, _>(
            EventTopic::new("shared.event")?,
            move |_: &SharedEvent| *seen.borrow_mut() += 1,
        )?;
        let error = registrar
            .register_event::<SharedEvent, _>(
                EventTopic::new("shared.event")?,
                |_: &SharedEvent| {},
            )
            .unwrap_err();
        *self.captured.borrow_mut() = Some(match error {
            BusError::DuplicateEvent { .. } => "duplicate_event",
            _ => "other",
        });
        Ok(registrar.finish())
    }
}

struct DuplicateHandlersService {
    captured: Rc<RefCell<Vec<&'static str>>>,
}

impl Service for DuplicateHandlersService {
    fn id(&self) -> ServiceId {
        ServiceId::new("duplicate.handlers").unwrap()
    }

    fn register(&self, mut registrar: Registrar<'_>) -> Result<Registration, BusError> {
        let command_id = CommandId::new("duplicate.handlers.cmd")?;
        registrar.register_command::<StringCommand, _>(command_id.clone(), |_| Ok(1))?;
        let error = registrar
            .register_command::<StringCommand, _>(command_id, |_| Ok(2))
            .unwrap_err();
        self.captured.borrow_mut().push(match error {
            BusError::DuplicateCommand { .. } => "duplicate_command",
            _ => "other",
        });
        let query_id = QueryId::new("duplicate.handlers.query")?;
        registrar.register_query::<StringQuery, _>(query_id.clone(), |_| Ok(1))?;
        let error = registrar
            .register_query::<StringQuery, _>(query_id, |_| Ok(2))
            .unwrap_err();
        self.captured.borrow_mut().push(match error {
            BusError::DuplicateQuery { .. } => "duplicate_query",
            _ => "other",
        });
        Ok(registrar.finish())
    }
}

struct AtomicFailService {
    captured: Rc<RefCell<Option<&'static str>>>,
}

impl Service for AtomicFailService {
    fn id(&self) -> ServiceId {
        ServiceId::new("atomic").unwrap()
    }

    fn register(&self, mut registrar: Registrar<'_>) -> Result<Registration, BusError> {
        registrar.register_command::<StringCommand, _>(CommandId::new("atomic.ok")?, |_| Ok(1))?;
        let error = registrar
            .register_command::<StringCommand, _>(CommandId::new("other.foreign")?, |_| Ok(1))
            .unwrap_err();
        *self.captured.borrow_mut() = Some(match error {
            BusError::NamespaceConflict { .. } => "namespace_conflict",
            _ => "other",
        });
        Err(BusError::NamespaceConflict {
            service_id: ServiceId::new("atomic").unwrap(),
            key: "other.foreign".to_owned(),
        })
    }
}

struct TypeMismatchEventService {
    id: &'static str,
    hits: Rc<RefCell<usize>>,
    executed: Rc<RefCell<bool>>,
}

impl Service for TypeMismatchEventService {
    fn id(&self) -> ServiceId {
        ServiceId::new(self.id).unwrap()
    }

    fn register(&self, mut registrar: Registrar<'_>) -> Result<Registration, BusError> {
        let hits = Rc::clone(&self.hits);
        let executed = Rc::clone(&self.executed);
        registrar.register_event::<OtherEvent, _>(
            EventTopic::new("shared.event")?,
            move |_: &OtherEvent| {
                *hits.borrow_mut() += 1;
                *executed.borrow_mut() = true;
            },
        )?;
        Ok(registrar.finish())
    }
}

fn code<T>(result: Result<T, ErrorReport>) -> String {
    match result {
        Ok(_) => "ok".to_owned(),
        Err(report) => report.primary().code().to_string(),
    }
}

fn message<T>(result: Result<T, ErrorReport>) -> String {
    match result {
        Ok(_) => panic!("expected an error"),
        Err(report) => report.primary().to_string(),
    }
}

#[test]
fn identifiers_validate_segments_for_all_types() {
    for value in ["a", "a.b", "plugin.a-b_1", "a1_b-c.d"] {
        assert_eq!(ServiceId::new(value).unwrap().as_str(), value);
        assert_eq!(CommandId::new(value).unwrap().as_str(), value);
        assert_eq!(QueryId::new(value).unwrap().as_str(), value);
        assert_eq!(EventTopic::new(value).unwrap().as_str(), value);
    }
    for invalid in ["", "A", "a..b", ".a", "a.", "a b", "a/b", "中文"] {
        assert!(matches!(
            ServiceId::new(invalid),
            Err(BusError::InvalidId { .. })
        ));
        assert!(matches!(
            CommandId::new(invalid),
            Err(BusError::InvalidId { .. })
        ));
        assert!(matches!(
            QueryId::new(invalid),
            Err(BusError::InvalidId { .. })
        ));
        assert!(matches!(
            EventTopic::new(invalid),
            Err(BusError::InvalidId { .. })
        ));
    }
}

#[test]
fn duplicate_services_and_namespace_mismatches_are_rejected_atomically() {
    let mut bus = Bus::default();
    let first = bus
        .register_service(&BasicService {
            id: "svc",
            query_result: 3,
        })
        .unwrap();
    let duplicate = bus.register_service(&BasicService {
        id: "svc",
        query_result: 4,
    });
    assert_eq!(code(duplicate), "internal");
    assert!(
        message(bus.register_service(&BasicService {
            id: "svc",
            query_result: 4
        }))
        .contains("namespace conflict")
    );

    let captured = Rc::new(RefCell::new(None));
    assert_eq!(
        code(bus.register_service(&AtomicFailService {
            captured: Rc::clone(&captured),
        })),
        "internal"
    );
    assert_eq!(*captured.borrow(), Some("namespace_conflict"));
    assert_eq!(
        code(bus.dispatch_command(StringCommand {
            id: "atomic.ok",
            value: 1,
        })),
        "internal"
    );
    assert_eq!(
        bus.dispatch_query(StringQuery { id: "svc.query" }).unwrap(),
        3
    );
    bus.unregister(first).unwrap();
    let second = bus
        .register_service(&BasicService {
            id: "svc",
            query_result: 5,
        })
        .unwrap();
    assert_eq!(
        bus.dispatch_query(StringQuery { id: "svc.query" }).unwrap(),
        5
    );
    bus.unregister(second).unwrap();
}

#[test]
fn duplicate_command_query_and_event_subscription_are_detected() {
    let captured = Rc::new(RefCell::new(Vec::new()));
    let mut bus = Bus::default();
    bus.register_service(&DuplicateHandlersService {
        captured: Rc::clone(&captured),
    })
    .unwrap();
    assert_eq!(*captured.borrow(), ["duplicate_command", "duplicate_query"]);
    assert_eq!(
        bus.dispatch_command(StringCommand {
            id: "duplicate.handlers.cmd",
            value: 9,
        })
        .unwrap(),
        1
    );
    assert_eq!(
        bus.dispatch_query(StringQuery {
            id: "duplicate.handlers.query",
        })
        .unwrap(),
        1
    );

    let event_captured = Rc::new(RefCell::new(None));
    let seen = Rc::new(RefCell::new(0));
    let registration = bus
        .register_service(&DuplicateEventService {
            captured: Rc::clone(&event_captured),
            seen: Rc::clone(&seen),
        })
        .unwrap();
    assert_eq!(*event_captured.borrow(), Some("duplicate_event"));
    // Register a command service to publish one event.
    let publisher_slot = Rc::new(RefCell::new(None));
    bus.register_service(&PublisherService {
        publisher: Rc::clone(&publisher_slot),
    })
    .unwrap();
    bus.dispatch_command(PublishCommand {
        values: vec![4],
        fail: false,
    })
    .unwrap();
    assert_eq!(*seen.borrow(), 1);
    bus.unregister(registration).unwrap();
    bus.dispatch_command(PublishCommand {
        values: vec![5],
        fail: false,
    })
    .unwrap();
    assert_eq!(*seen.borrow(), 1);
}

#[test]
fn dispatch_checks_unknown_and_type_mismatch_and_preserves_handler_errors() {
    let mut bus = Bus::default();
    bus.register_service(&BasicService {
        id: "svc",
        query_result: 8,
    })
    .unwrap();
    assert_eq!(
        bus.dispatch_command(StringCommand {
            id: "svc.cmd",
            value: 7,
        })
        .unwrap(),
        7
    );
    assert!(
        message(bus.dispatch_command(StringCommand {
            id: "svc.missing",
            value: 1,
        }))
        .contains("unknown command")
    );
    assert!(
        message(bus.dispatch_command(DifferentCommand { id: "svc.cmd" }))
            .contains("handler type does not match")
    );
    assert_eq!(
        bus.dispatch_query(StringQuery { id: "svc.query" }).unwrap(),
        8
    );
    assert!(
        message(bus.dispatch_query(StringQuery { id: "svc.missing" })).contains("unknown query")
    );
    assert!(
        message(bus.dispatch_query(DifferentQuery { id: "svc.query" }))
            .contains("handler type does not match")
    );

    let publisher = Rc::new(RefCell::new(None));
    bus.register_service(&PublisherService {
        publisher: Rc::clone(&publisher),
    })
    .unwrap();
    let error = bus
        .dispatch_command(PublishCommand {
            values: vec![1],
            fail: true,
        })
        .unwrap_err();
    assert_eq!(error.primary().code().as_ref(), "workspace.not_initialized");
    assert!(std::error::Error::source(error.primary()).is_some());
}

#[test]
fn event_order_subscriber_order_and_batch_boundaries() {
    let seen = Rc::new(RefCell::new(Vec::new()));
    let mut bus = Bus::default();
    let publisher_slot = Rc::new(RefCell::new(None));
    bus.register_service(&PublisherService {
        publisher: Rc::clone(&publisher_slot),
    })
    .unwrap();
    let reg_z = bus
        .register_service(&Subscriber {
            id: "subscriber.z",
            seen: Rc::clone(&seen),
        })
        .unwrap();
    let reg_a = bus
        .register_service(&Subscriber {
            id: "subscriber.a",
            seen: Rc::clone(&seen),
        })
        .unwrap();
    assert_eq!(
        bus.dispatch_command(PublishCommand {
            values: vec![1, 2],
            fail: false,
        })
        .unwrap(),
        2
    );
    assert_eq!(
        *seen.borrow(),
        [
            ("subscriber.z".to_owned(), 1),
            ("subscriber.a".to_owned(), 1),
            ("subscriber.z".to_owned(), 2),
            ("subscriber.a".to_owned(), 2),
        ]
    );
    bus.unregister(reg_z).unwrap();
    bus.dispatch_command(PublishCommand {
        values: vec![3],
        fail: false,
    })
    .unwrap();
    assert_eq!(
        *seen.borrow(),
        [
            ("subscriber.z".to_owned(), 1),
            ("subscriber.a".to_owned(), 1),
            ("subscriber.z".to_owned(), 2),
            ("subscriber.a".to_owned(), 2),
            ("subscriber.a".to_owned(), 3),
        ]
    );
    bus.unregister(reg_a).unwrap();

    let direct = publisher_slot.borrow().clone().unwrap();
    direct.publish(SharedEvent(10));
    assert!(
        bus.dispatch_command(StringCommand {
            id: "unknown",
            value: 1
        })
        .is_err()
    );
    // Publish directly before a failing command: only events from the failed command are dropped.
    let seen = Rc::new(RefCell::new(Vec::new()));
    let reg = bus
        .register_service(&Subscriber {
            id: "subscriber.recent",
            seen: Rc::clone(&seen),
        })
        .unwrap();
    direct.publish(SharedEvent(11));
    assert!(
        bus.dispatch_command(PublishCommand {
            values: vec![-1],
            fail: true,
        })
        .is_err()
    );
    assert!(seen.borrow().is_empty());
    bus.flush_events();
    assert_eq!(
        *seen.borrow(),
        [
            ("subscriber.recent".to_owned(), 10),
            ("subscriber.recent".to_owned(), 11),
        ]
    );
    bus.unregister(reg).unwrap();
}

#[test]
fn events_published_during_flush_wait_for_the_next_batch() {
    let seen = Rc::new(RefCell::new(Vec::new()));
    let mut bus = Bus::default();
    let publisher_slot = Rc::new(RefCell::new(None));
    bus.register_service(&PublisherService {
        publisher: Rc::clone(&publisher_slot),
    })
    .unwrap();
    bus.register_service(&RecursiveSubscriber {
        seen: Rc::clone(&seen),
    })
    .unwrap();
    bus.dispatch_command(PublishCommand {
        values: vec![1],
        fail: false,
    })
    .unwrap();
    assert_eq!(*seen.borrow(), [1]);
    bus.flush_events();
    assert_eq!(*seen.borrow(), [1, 999]);
}

#[test]
fn event_errors_and_type_mismatch_produce_diagnostics_and_continue() {
    let good_seen = Rc::new(RefCell::new(Vec::new()));
    let mismatch_hits = Rc::new(RefCell::new(0));
    let mismatch_executed = Rc::new(RefCell::new(false));
    let mut bus = Bus::default();
    let publisher_slot = Rc::new(RefCell::new(None));
    bus.register_service(&PublisherService {
        publisher: Rc::clone(&publisher_slot),
    })
    .unwrap();
    bus.register_service(&Subscriber {
        id: "subscriber.good",
        seen: Rc::clone(&good_seen),
    })
    .unwrap();
    bus.register_service(&TypeMismatchEventService {
        id: "subscriber.mismatch",
        hits: Rc::clone(&mismatch_hits),
        executed: Rc::clone(&mismatch_executed),
    })
    .unwrap();
    struct PanicSubscriber;
    impl Service for PanicSubscriber {
        fn id(&self) -> ServiceId {
            ServiceId::new("subscriber.panic_actual").unwrap()
        }
        fn register(&self, mut registrar: Registrar<'_>) -> Result<Registration, BusError> {
            registrar.register_event::<SharedEvent, _>(
                EventTopic::new("shared.event")?,
                |_: &SharedEvent| panic!("event handler panicked"),
            )?;
            Ok(registrar.finish())
        }
    }
    bus.register_service(&PanicSubscriber).unwrap();
    bus.dispatch_command(PublishCommand {
        values: vec![7],
        fail: false,
    })
    .unwrap();
    assert_eq!(*good_seen.borrow(), [("subscriber.good".to_owned(), 7)]);
    assert_eq!(*mismatch_hits.borrow(), 0);
    assert!(!*mismatch_executed.borrow());
    let diagnostics = bus.take_diagnostics();
    assert_eq!(diagnostics.len(), 2);
    assert_eq!(diagnostics[0].topic.as_str(), "shared.event");
    assert_eq!(
        diagnostics[0].service_id,
        Some(ServiceId::new("subscriber.mismatch").unwrap())
    );
    assert_eq!(
        diagnostics[0].message,
        "event type does not match the subscription"
    );
    assert_eq!(
        diagnostics[1].service_id,
        Some(ServiceId::new("subscriber.panic_actual").unwrap())
    );
    assert_eq!(diagnostics[1].message, "event handler panicked");
    assert!(bus.take_diagnostics().is_empty());
}

#[test]
fn unregister_is_scoped_and_foreign_or_stale_handles_fail() {
    let mut bus = Bus::default();
    let a = bus
        .register_service(&BasicService {
            id: "a",
            query_result: 1,
        })
        .unwrap();
    let b = bus
        .register_service(&BasicService {
            id: "b",
            query_result: 2,
        })
        .unwrap();
    bus.unregister(a).unwrap();
    assert!(
        bus.dispatch_command(StringCommand {
            id: "a.cmd",
            value: 1,
        })
        .is_err()
    );
    assert_eq!(
        bus.dispatch_query(StringQuery { id: "b.query" }).unwrap(),
        2
    );
    let mut other = Bus::default();
    let foreign = other
        .register_service(&BasicService {
            id: "c",
            query_result: 3,
        })
        .unwrap();
    assert_eq!(code(bus.unregister(foreign)), "internal");
    assert_eq!(
        bus.dispatch_query(StringQuery { id: "b.query" }).unwrap(),
        2
    );
    bus.unregister(b).unwrap();
}

#[test]
fn close_blocks_registration_but_keeps_existing_handlers_and_unregister() {
    let publisher_slot = Rc::new(RefCell::new(None));
    let seen = Rc::new(RefCell::new(Vec::new()));
    let mut bus = Bus::default();
    bus.register_service(&PublisherService {
        publisher: Rc::clone(&publisher_slot),
    })
    .unwrap();
    let subscriber = bus
        .register_service(&Subscriber {
            id: "subscriber.closed",
            seen: Rc::clone(&seen),
        })
        .unwrap();
    bus.close();
    let error = bus.register_service(&BasicService {
        id: "late",
        query_result: 1,
    });
    assert_eq!(code(error), "internal");
    assert!(
        message(bus.register_service(&BasicService {
            id: "late2",
            query_result: 1,
        }))
        .contains("registration is closed")
    );
    bus.dispatch_command(PublishCommand {
        values: vec![2],
        fail: false,
    })
    .unwrap();
    assert_eq!(*seen.borrow(), [("subscriber.closed".to_owned(), 2)]);
    bus.unregister(subscriber).unwrap();
    bus.dispatch_command(PublishCommand {
        values: vec![3],
        fail: false,
    })
    .unwrap();
    assert_eq!(*seen.borrow(), [("subscriber.closed".to_owned(), 2)]);
}

#[test]
fn bus_errors_map_codes_details_and_handler_sources() {
    let errors = [
        BusError::DuplicateCommand {
            id: CommandId::new("a.cmd").unwrap(),
        },
        BusError::DuplicateQuery {
            id: QueryId::new("a.query").unwrap(),
        },
        BusError::DuplicateEvent {
            topic: EventTopic::new("a.event").unwrap(),
        },
        BusError::NamespaceConflict {
            service_id: ServiceId::new("a").unwrap(),
            key: "b.cmd".to_owned(),
        },
        BusError::UnknownCommand {
            id: CommandId::new("a.cmd").unwrap(),
        },
        BusError::UnknownQuery {
            id: QueryId::new("a.query").unwrap(),
        },
        BusError::TypeMismatch {
            key: "a.cmd".to_owned(),
        },
        BusError::InvalidId {
            value: "A".to_owned(),
        },
        BusError::InvalidRegistration,
        BusError::RegistrationClosed,
    ];
    for error in errors {
        assert_eq!(error.code().as_ref(), "internal");
        assert!(error.details().is_none());
    }
    let handler = BusError::handler(WorkspaceError::NotWritable {
        area: "lock".to_owned(),
    });
    assert_eq!(handler.code().as_ref(), "workspace.not_writable");
    let Value::Object(details) = handler.details().unwrap() else {
        panic!("details must be an object");
    };
    assert_eq!(details.get("area"), Some(&Value::String("lock".to_owned())));
    assert!(std::error::Error::source(&handler).is_some());
}
