//! Dispatch and event delivery.

use std::any::Any;
use std::cell::RefCell;
use std::collections::VecDeque;
use std::fmt;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::rc::Rc;

use super::error::BusError;
use super::ids::{EventTopic, ServiceId};
use super::message::{BusCommand, BusEvent, BusQuery};
use super::registry::{Handlers, Registrar, Registration, Service};
use crate::error::ErrorReport;

type EventQueue = Rc<RefCell<VecDeque<(EventTopic, Box<dyn Any>)>>>;

/// Problem in an event handler. It never affects the command that published the event.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct BusDiagnostic {
    /// Topic of the event.
    pub topic: EventTopic,
    /// Service whose handler failed.
    pub service_id: Option<ServiceId>,
    /// English description.
    pub message: String,
}

/// Publishes events on a bus. Delivery waits for the current command to succeed.
#[derive(Clone)]
pub struct EventPublisher {
    queue: EventQueue,
}

impl EventPublisher {
    /// Queues an event.
    pub fn publish<E: BusEvent + 'static>(&self, event: E) {
        self.queue
            .borrow_mut()
            .push_back((event.topic(), Box::new(event)));
    }
}

/// Dispatches commands, queries and events between services.
#[derive(Default)]
pub struct Bus {
    handlers: Handlers,
    queue: EventQueue,
    diagnostics: Vec<BusDiagnostic>,
    is_closed: bool,
}

impl fmt::Debug for Bus {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("Bus")
            .field("services", &self.handlers.service_ids())
            .field("is_closed", &self.is_closed)
            .finish_non_exhaustive()
    }
}

impl Bus {
    /// Registers all handlers of a service, or none when any of them is rejected.
    pub fn register_service(&mut self, service: &dyn Service) -> Result<Registration, ErrorReport> {
        self.stage_and_commit(service).map_err(ErrorReport::new)
    }

    fn stage_and_commit(&mut self, service: &dyn Service) -> Result<Registration, BusError> {
        if self.is_closed {
            return Err(BusError::RegistrationClosed);
        }
        let service_id = service.id();
        if self.handlers.services.contains_key(&service_id) {
            return Err(BusError::NamespaceConflict {
                key: service_id.to_string(),
                service_id,
            });
        }
        let token = Rc::new(());
        let mut staged = Handlers::default();
        let registration = service.register(Registrar {
            service_id,
            token: Rc::clone(&token),
            committed: &self.handlers,
            staged: &mut staged,
            publisher: EventPublisher {
                queue: Rc::clone(&self.queue),
            },
        })?;
        if !Rc::ptr_eq(&registration.token, &token) {
            return Err(BusError::InvalidRegistration);
        }
        self.handlers.commit(&registration, staged);
        Ok(registration)
    }

    /// Removes the handlers of a registration.
    pub fn unregister(&mut self, registration: Registration) -> Result<(), ErrorReport> {
        let is_owned = self
            .handlers
            .services
            .get(&registration.service_id)
            .is_some_and(|token| Rc::ptr_eq(token, &registration.token));
        if !is_owned {
            return Err(ErrorReport::new(BusError::InvalidRegistration));
        }
        self.handlers.remove(&registration.service_id);
        Ok(())
    }

    /// Runs a command. Events it published are delivered on success and dropped on failure.
    pub fn dispatch_command<C: BusCommand + 'static>(
        &mut self,
        command: C,
    ) -> Result<C::Output, ErrorReport> {
        let id = command.id();
        let Some(entry) = self.handlers.commands.get_mut(&id) else {
            return Err(ErrorReport::new(BusError::UnknownCommand { id }));
        };
        let queued = self.queue.borrow().len();
        match downcast(entry.handler.call(Box::new(command)), id.as_str()) {
            Ok(output) => {
                self.flush_events();
                Ok(output)
            }
            Err(error) => {
                self.queue.borrow_mut().truncate(queued);
                Err(ErrorReport::new(error))
            }
        }
    }

    /// Runs a query. Events stay queued.
    pub fn dispatch_query<Q: BusQuery + 'static>(
        &self,
        query: Q,
    ) -> Result<Q::Output, ErrorReport> {
        let id = query.id();
        let Some(entry) = self.handlers.queries.get(&id) else {
            return Err(ErrorReport::new(BusError::UnknownQuery { id }));
        };
        downcast(entry.handler.call(Box::new(query)), id.as_str()).map_err(ErrorReport::new)
    }

    /// Delivers the queued events. Events published meanwhile wait for the next delivery.
    pub fn flush_events(&mut self) {
        let batch = std::mem::take(&mut *self.queue.borrow_mut());
        for (topic, event) in batch {
            for entry in self.handlers.events.get(&topic).into_iter().flatten() {
                let result = catch_unwind(AssertUnwindSafe(|| entry.handler.call(event.as_ref())));
                let message = match result {
                    Ok(true) => continue,
                    Ok(false) => "event type does not match the subscription",
                    Err(_) => "event handler panicked",
                };
                self.diagnostics.push(BusDiagnostic {
                    topic: topic.clone(),
                    service_id: Some(entry.service_id.clone()),
                    message: message.to_owned(),
                });
            }
        }
    }

    /// Returns and clears the collected diagnostics.
    pub fn take_diagnostics(&mut self) -> Vec<BusDiagnostic> {
        std::mem::take(&mut self.diagnostics)
    }

    /// Rejects further registrations. Existing handlers keep working.
    pub fn close(&mut self) {
        self.is_closed = true;
    }
}

fn downcast<T: 'static>(
    output: Option<Result<Box<dyn Any>, BusError>>,
    key: &str,
) -> Result<T, BusError> {
    let mismatch = || BusError::TypeMismatch {
        key: key.to_owned(),
    };
    let output = output.ok_or_else(mismatch)??;
    output
        .downcast::<T>()
        .map(|output| *output)
        .map_err(|_| mismatch())
}
