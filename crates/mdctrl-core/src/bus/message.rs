//! Typed messages and handlers.

use super::error::BusError;
use super::ids::{CommandId, EventTopic, QueryId};

/// Request that may change state.
pub trait BusCommand {
    /// Result of the command.
    type Output: 'static;

    /// Identifier the command is dispatched by.
    fn id(&self) -> CommandId;
}

/// Request that only reads state.
pub trait BusQuery {
    /// Result of the query.
    type Output: 'static;

    /// Identifier the query is dispatched by.
    fn id(&self) -> QueryId;
}

/// Notification about a committed change.
pub trait BusEvent {
    /// Topic the event is routed by.
    fn topic(&self) -> EventTopic;
}

/// Handles a command type.
pub trait CommandHandler<C: BusCommand> {
    /// Runs the command.
    fn handle(&mut self, command: C) -> Result<C::Output, BusError>;
}

/// Handles a query type.
pub trait QueryHandler<Q: BusQuery> {
    /// Runs the query.
    fn handle(&self, query: Q) -> Result<Q::Output, BusError>;
}

/// Receives an event type.
pub trait EventHandler<E: BusEvent> {
    /// Receives the event.
    fn handle(&self, event: &E);
}

impl<C: BusCommand, F: FnMut(C) -> Result<C::Output, BusError>> CommandHandler<C> for F {
    fn handle(&mut self, command: C) -> Result<C::Output, BusError> {
        self(command)
    }
}

impl<Q: BusQuery, F: Fn(Q) -> Result<Q::Output, BusError>> QueryHandler<Q> for F {
    fn handle(&self, query: Q) -> Result<Q::Output, BusError> {
        self(query)
    }
}

impl<E: BusEvent, F: Fn(&E)> EventHandler<E> for F {
    fn handle(&self, event: &E) {
        self(event);
    }
}
