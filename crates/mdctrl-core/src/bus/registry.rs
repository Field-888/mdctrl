//! Service registration and type-erased handler storage.

use std::any::Any;
use std::collections::{BTreeMap, BTreeSet};
use std::marker::PhantomData;
use std::rc::Rc;

use super::error::BusError;
use super::ids::{CommandId, EventTopic, QueryId, ServiceId};
use super::message::{BusCommand, BusEvent, BusQuery, CommandHandler, EventHandler, QueryHandler};
use super::runtime::EventPublisher;

/// Groups the handlers of one namespace.
pub trait Service {
    /// Service identifier. Commands and queries must start with it.
    fn id(&self) -> ServiceId;

    /// Registers the handlers and returns [`Registrar::finish`].
    fn register(&self, registrar: Registrar<'_>) -> Result<Registration, BusError>;
}

/// Proof of a registration, used to remove it.
#[derive(Debug)]
pub struct Registration {
    pub(super) service_id: ServiceId,
    /// Unique allocation, so identity does not depend on a counter.
    pub(super) token: Rc<()>,
}

/// Collects the handlers of one service. Nothing is active until registration succeeds.
pub struct Registrar<'a> {
    pub(super) service_id: ServiceId,
    pub(super) token: Rc<()>,
    pub(super) committed: &'a Handlers,
    pub(super) staged: &'a mut Handlers,
    pub(super) publisher: EventPublisher,
}

impl Registrar<'_> {
    /// Registers the handler of a command.
    pub fn register_command<C, H>(&mut self, id: CommandId, handler: H) -> Result<(), BusError>
    where
        C: BusCommand + 'static,
        H: CommandHandler<C> + 'static,
    {
        self.check_namespace(id.as_str())?;
        if self.committed.commands.contains_key(&id) || self.staged.commands.contains_key(&id) {
            return Err(BusError::DuplicateCommand { id });
        }
        let handler = Box::new(CommandAdapter::<C, H>(handler, PhantomData));
        let entry = self.entry(handler as Box<dyn ErasedCommand>);
        self.staged.commands.insert(id, entry);
        Ok(())
    }

    /// Registers the handler of a query.
    pub fn register_query<Q, H>(&mut self, id: QueryId, handler: H) -> Result<(), BusError>
    where
        Q: BusQuery + 'static,
        H: QueryHandler<Q> + 'static,
    {
        self.check_namespace(id.as_str())?;
        if self.committed.queries.contains_key(&id) || self.staged.queries.contains_key(&id) {
            return Err(BusError::DuplicateQuery { id });
        }
        let handler = Box::new(QueryAdapter::<Q, H>(handler, PhantomData));
        let entry = self.entry(handler as Box<dyn ErasedQuery>);
        self.staged.queries.insert(id, entry);
        Ok(())
    }

    /// Subscribes to a topic, which may belong to another service.
    pub fn register_event<E, H>(&mut self, topic: EventTopic, handler: H) -> Result<(), BusError>
    where
        E: BusEvent + 'static,
        H: EventHandler<E> + 'static,
    {
        if self.staged.events.contains_key(&topic) {
            return Err(BusError::DuplicateEvent { topic });
        }
        let handler = Box::new(EventAdapter::<E, H>(handler, PhantomData));
        let entry = self.entry(handler as Box<dyn ErasedEvent>);
        self.staged.events.insert(topic, vec![entry]);
        Ok(())
    }

    /// Returns a handle that publishes events on this bus.
    pub fn publisher(&self) -> EventPublisher {
        self.publisher.clone()
    }

    /// Ends the registration.
    pub fn finish(self) -> Registration {
        Registration {
            service_id: self.service_id,
            token: self.token,
        }
    }

    fn check_namespace(&self, key: &str) -> Result<(), BusError> {
        if self.service_id.owns(key) {
            return Ok(());
        }
        Err(BusError::NamespaceConflict {
            service_id: self.service_id.clone(),
            key: key.to_owned(),
        })
    }

    fn entry<T: ?Sized>(&self, handler: Box<T>) -> Entry<T> {
        Entry {
            service_id: self.service_id.clone(),
            handler,
        }
    }
}

pub(super) struct Entry<T: ?Sized> {
    pub service_id: ServiceId,
    pub handler: Box<T>,
}

#[derive(Default)]
pub(super) struct Handlers {
    pub services: BTreeMap<ServiceId, Rc<()>>,
    pub commands: BTreeMap<CommandId, Entry<dyn ErasedCommand>>,
    pub queries: BTreeMap<QueryId, Entry<dyn ErasedQuery>>,
    pub events: BTreeMap<EventTopic, Vec<Entry<dyn ErasedEvent>>>,
}

impl Handlers {
    pub fn commit(&mut self, registration: &Registration, staged: Self) {
        self.services.insert(
            registration.service_id.clone(),
            Rc::clone(&registration.token),
        );
        self.commands.extend(staged.commands);
        self.queries.extend(staged.queries);
        for (topic, entries) in staged.events {
            self.events.entry(topic).or_default().extend(entries);
        }
    }

    pub fn remove(&mut self, service_id: &ServiceId) {
        self.services.remove(service_id);
        self.commands
            .retain(|_, entry| entry.service_id != *service_id);
        self.queries
            .retain(|_, entry| entry.service_id != *service_id);
        self.events.retain(|_, entries| {
            entries.retain(|entry| entry.service_id != *service_id);
            !entries.is_empty()
        });
    }

    /// Returns the services that are currently registered.
    pub fn service_ids(&self) -> BTreeSet<&ServiceId> {
        self.services.keys().collect()
    }
}

/// Output of an erased handler. `None` means that the message had another type.
type Erased = Option<Result<Box<dyn Any>, BusError>>;

pub(super) trait ErasedCommand {
    fn call(&mut self, command: Box<dyn Any>) -> Erased;
}

pub(super) trait ErasedQuery {
    fn call(&self, query: Box<dyn Any>) -> Erased;
}

pub(super) trait ErasedEvent {
    /// Returns whether the event had the expected type.
    fn call(&self, event: &dyn Any) -> bool;
}

struct CommandAdapter<C, H>(H, PhantomData<fn(C)>);
struct QueryAdapter<Q, H>(H, PhantomData<fn(Q)>);
struct EventAdapter<E, H>(H, PhantomData<fn(E)>);

impl<C: BusCommand + 'static, H: CommandHandler<C>> ErasedCommand for CommandAdapter<C, H> {
    fn call(&mut self, command: Box<dyn Any>) -> Erased {
        let command = command.downcast::<C>().ok()?;
        Some(self.0.handle(*command).map(|output| Box::new(output) as _))
    }
}

impl<Q: BusQuery + 'static, H: QueryHandler<Q>> ErasedQuery for QueryAdapter<Q, H> {
    fn call(&self, query: Box<dyn Any>) -> Erased {
        let query = query.downcast::<Q>().ok()?;
        Some(self.0.handle(*query).map(|output| Box::new(output) as _))
    }
}

impl<E: BusEvent + 'static, H: EventHandler<E>> ErasedEvent for EventAdapter<E, H> {
    fn call(&self, event: &dyn Any) -> bool {
        let event = event.downcast_ref::<E>();
        if let Some(event) = event {
            self.0.handle(event);
        }
        event.is_some()
    }
}
