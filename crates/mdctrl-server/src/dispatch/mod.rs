//! Contract between the transport and the dispatcher thread.
//!
//! This is the only definition of the shared types. The transport sees [`ServerCore`] and
//! implements [`ReplySink`], [`EventSink`] and [`JobSink`]. Changes need both sides.

mod context;
mod core;
mod error;
mod event;
#[cfg(test)]
pub(crate) mod testing;

#[cfg(test)]
pub(crate) use self::context::RequestMessage;
pub(crate) use self::context::{
    CancelToken, DispatchContext, JobOutcome, JobSink, JobTicket, ReplySink,
};
#[cfg(test)]
pub(crate) use self::core::{CoreMessage, CoreSetup};
pub(crate) use self::core::{DispatchError, ServerCore};
pub use self::error::report_to_error_info;
pub(crate) use self::error::{ServerError, internal, is_retryable};
pub(crate) use self::event::{EventSink, ServerEvent};
