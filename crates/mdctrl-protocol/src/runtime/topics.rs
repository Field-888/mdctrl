//! Topics of session control events.

use crate::ids::{EventTopic, string_constants};

string_constants! {
    EventTopic;
    /// The session is about to close.
    SESSION_CLOSING = "runtime.session_closing",
    /// Events were dropped and state must be queried again.
    RESYNC_REQUIRED = "runtime.resync_required",
    /// A job was accepted.
    JOB_QUEUED = "runtime.job.queued",
    /// A job made progress.
    JOB_PROGRESS = "runtime.job.progress",
    /// Cancellation of a job was requested.
    JOB_CANCELLING = "runtime.job.cancelling",
    /// A job succeeded.
    JOB_COMPLETED = "runtime.job.completed",
    /// A job failed.
    JOB_FAILED = "runtime.job.failed",
    /// A job was cancelled.
    JOB_CANCELLED = "runtime.job.cancelled",
}
