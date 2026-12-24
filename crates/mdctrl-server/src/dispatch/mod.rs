//! Contract between the transport and the dispatcher thread.
//!
//! This is the only definition of the shared types. The transport sees [`ServerCore`] and
//! implements [`ReplySink`], [`EventSink`] and [`JobSink`]. Changes need both sides.

mod context;
mod core;
mod error;
mod event;
mod output;
#[cfg(test)]
pub(crate) mod testing;
mod worker;

pub(crate) use self::context::{
    CancelToken, DispatchContext, JobOutcome, JobSink, JobTicket, ReplySink, RequestMessage,
};
pub(crate) use self::core::{CoreMessage, CoreSetup, DispatchError, ServerCore};
pub use self::error::report_to_error_info;
pub(crate) use self::error::{
    ReportError, ServerError, describe_for_log, internal, is_retryable, redact_key_path,
};
pub(crate) use self::event::{EventSink, ServerEvent};
#[cfg(test)]
pub(crate) use self::output::Found;
pub(crate) use self::output::{
    Answer, PathReady, QueryContext, QueryOutput, QueryTask, RequestScope,
};
pub(crate) use self::worker::{CommandBody, Internal, InternalCommand, WorkerInbox, WorkerMessage};
