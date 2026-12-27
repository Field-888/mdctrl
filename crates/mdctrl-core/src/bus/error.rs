//! Bus errors.

use std::error::Error;
use std::fmt;

use mdctrl_protocol::{ErrorCode, Value};

use super::ids::{CommandId, EventTopic, QueryId, ServiceId};
use crate::error::CoreError;

/// Failure of registration or dispatch.
#[derive(Debug, thiserror::Error)]
pub enum BusError {
    /// The command already has a handler.
    #[error("command is already registered: {id}")]
    DuplicateCommand {
        /// Command.
        id: CommandId,
    },
    /// The query already has a handler.
    #[error("query is already registered: {id}")]
    DuplicateQuery {
        /// Query.
        id: QueryId,
    },
    /// The service already subscribes to the topic.
    #[error("service already subscribes to topic: {topic}")]
    DuplicateEvent {
        /// Topic.
        topic: EventTopic,
    },
    /// The service is registered already, or a key lies outside its namespace.
    #[error("namespace conflict in service {service_id}: {key}")]
    NamespaceConflict {
        /// Registering service.
        service_id: ServiceId,
        /// Conflicting identifier.
        key: String,
    },
    /// No handler exists for the command.
    #[error("unknown command: {id}")]
    UnknownCommand {
        /// Command.
        id: CommandId,
    },
    /// No handler exists for the query.
    #[error("unknown query: {id}")]
    UnknownQuery {
        /// Query.
        id: QueryId,
    },
    /// A handler returned a domain error.
    #[error("{source}")]
    HandlerFailed {
        /// Domain error.
        #[source]
        source: HandlerError,
    },
    /// The handler is registered for another Rust type.
    #[error("handler type does not match: {key}")]
    TypeMismatch {
        /// Identifier used for the call.
        key: String,
    },
    /// The identifier is malformed.
    #[error("invalid bus identifier: {value:?}")]
    InvalidId {
        /// Rejected value.
        value: String,
    },
    /// The registration does not belong to this bus or batch.
    #[error("invalid registration")]
    InvalidRegistration,
    /// The bus no longer accepts registrations.
    #[error("registration is closed")]
    RegistrationClosed,
}

impl BusError {
    /// Wraps the domain error of a handler.
    pub fn handler<E: CoreError + 'static>(error: E) -> Self {
        Self::HandlerFailed {
            source: HandlerError(Box::new(error)),
        }
    }
}

impl CoreError for BusError {
    fn code(&self) -> ErrorCode {
        match self {
            Self::HandlerFailed { source } => source.0.code(),
            _ => mdctrl_protocol::base::error::INTERNAL,
        }
    }

    fn details(&self) -> Option<Value> {
        match self {
            Self::HandlerFailed { source } => source.0.details(),
            _ => None,
        }
    }
}

/// Domain error returned by a handler.
#[derive(Debug)]
pub struct HandlerError(Box<dyn CoreError>);

impl fmt::Display for HandlerError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(formatter)
    }
}

impl Error for HandlerError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        self.0.source()
    }
}
