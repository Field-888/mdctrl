//! In-process command, query and event dispatch.
//!
//! A bus belongs to one thread. Services register handlers, commands run one at a time, and events
//! reach their subscribers after the command that published them has succeeded.

mod error;
mod ids;
mod message;
mod registry;
mod runtime;

pub use error::{BusError, HandlerError};
pub use ids::{CommandId, EventTopic, QueryId, ServiceId};
pub use message::{BusCommand, BusEvent, BusQuery, CommandHandler, EventHandler, QueryHandler};
pub use registry::{Registrar, Registration, Service};
pub use runtime::{Bus, BusDiagnostic, EventPublisher};
