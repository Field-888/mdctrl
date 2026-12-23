//! Bus registration, dispatch and event delivery through the public API.

use std::cell::RefCell;
use std::rc::Rc;

use mdctrl_core::{
    Bus, BusCommand, BusError, BusEvent, BusQuery, CommandId, ErrorReport, EventTopic, QueryId,
    Registrar, Registration, Service, ServiceId, WorkspaceError,
};

struct Add(i32);
struct Total;
struct Added(i32);

impl BusCommand for Add {
    type Output = i32;

    fn id(&self) -> CommandId {
        CommandId::new("counter.add").unwrap()
    }
}

impl BusQuery for Total {
    type Output = i32;

    fn id(&self) -> QueryId {
        QueryId::new("counter.total").unwrap()
    }
}

impl BusEvent for Added {
    fn topic(&self) -> EventTopic {
        EventTopic::new("counter.added").unwrap()
    }
}

/// Adds positive numbers. Publishes before it rejects a negative one.
struct Counter(Rc<RefCell<i32>>);

impl Service for Counter {
    fn id(&self) -> ServiceId {
        ServiceId::new("counter").unwrap()
    }

    fn register(&self, mut registrar: Registrar<'_>) -> Result<Registration, BusError> {
        let publisher = registrar.publisher();
        let total = Rc::clone(&self.0);
        registrar.register_command::<Add, _>(CommandId::new("counter.add")?, move |add: Add| {
            publisher.publish(Added(add.0));
            if add.0 < 0 {
                return Err(BusError::handler(WorkspaceError::NotInitialized));
            }
            *total.borrow_mut() += add.0;
            Ok(*total.borrow())
        })?;
        let total = Rc::clone(&self.0);
        registrar.register_query::<Total, _>(QueryId::new("counter.total")?, move |_: Total| {
            Ok(*total.borrow())
        })?;
        Ok(registrar.finish())
    }
}

/// Subscribes to a topic of another service.
struct Listener(Rc<RefCell<Vec<i32>>>);

impl Service for Listener {
    fn id(&self) -> ServiceId {
        ServiceId::new("listener").unwrap()
    }

    fn register(&self, mut registrar: Registrar<'_>) -> Result<Registration, BusError> {
        let seen = Rc::clone(&self.0);
        let topic = EventTopic::new("counter.added")?;
        registrar.register_event::<Added, _>(topic.clone(), move |event: &Added| {
            assert_ne!(event.0, 13, "unlucky number");
            seen.borrow_mut().push(event.0);
        })?;
        assert!(matches!(
            registrar.register_event::<Added, _>(topic, |_: &Added| {}),
            Err(BusError::DuplicateEvent { .. })
        ));
        Ok(registrar.finish())
    }
}

/// Registers one valid and one foreign command.
struct Intruder;

impl Service for Intruder {
    fn id(&self) -> ServiceId {
        ServiceId::new("intruder").unwrap()
    }

    fn register(&self, mut registrar: Registrar<'_>) -> Result<Registration, BusError> {
        registrar.register_command::<Add, _>(CommandId::new("intruder.add")?, |_: Add| Ok(0))?;
        registrar.register_command::<Add, _>(CommandId::new("counter.other")?, |_: Add| Ok(0))?;
        Ok(registrar.finish())
    }
}

fn code<T>(result: Result<T, ErrorReport>) -> String {
    match result {
        Ok(_) => "ok".to_owned(),
        Err(report) => report.primary().code().to_string(),
    }
}

#[test]
fn events_follow_the_outcome_of_their_command() {
    let seen = Rc::new(RefCell::new(Vec::new()));
    let mut bus = Bus::default();
    bus.register_service(&Counter(Rc::default())).unwrap();
    bus.register_service(&Listener(Rc::clone(&seen))).unwrap();

    assert_eq!(bus.dispatch_command(Add(2)).unwrap(), 2);
    assert_eq!(
        code(bus.dispatch_command(Add(-1))),
        "workspace.not_initialized"
    );
    assert_eq!(bus.dispatch_command(Add(13)).unwrap(), 15);
    assert_eq!(bus.dispatch_query(Total).unwrap(), 15);
    assert_eq!(*seen.borrow(), [2]);

    let diagnostics = bus.take_diagnostics();
    assert_eq!(diagnostics.len(), 1);
    assert_eq!(
        diagnostics[0].service_id,
        Some(ServiceId::new("listener").unwrap())
    );
    assert!(bus.take_diagnostics().is_empty());
}

#[test]
fn registration_is_atomic_and_can_be_released() {
    let mut bus = Bus::default();
    assert_eq!(code(bus.register_service(&Intruder)), "internal");
    assert!(format!("{bus:?}").contains("services: {}"));

    let registration = bus.register_service(&Counter(Rc::default())).unwrap();
    assert_eq!(
        code(bus.register_service(&Counter(Rc::default()))),
        "internal"
    );
    let mut other = Bus::default();
    let foreign = other.register_service(&Counter(Rc::default())).unwrap();
    assert_eq!(code(bus.unregister(foreign)), "internal");
    bus.unregister(registration).unwrap();
    assert_eq!(code(bus.dispatch_command(Add(1))), "internal");

    bus.register_service(&Counter(Rc::default())).unwrap();
    bus.close();
    assert_eq!(
        code(bus.register_service(&Listener(Rc::default()))),
        "internal"
    );
    assert_eq!(bus.dispatch_command(Add(1)).unwrap(), 1);
}

#[test]
fn identifiers_reject_malformed_segments() {
    assert!(ServiceId::new("plugin.a-b_1").is_ok());
    for invalid in ["", "A", "a..b", ".a", "a b"] {
        assert!(matches!(
            CommandId::new(invalid),
            Err(BusError::InvalidId { .. })
        ));
    }
}
