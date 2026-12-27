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

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;

    #[test]
    fn runtime_topics_are_valid_and_unique() {
        let topics = [
            SESSION_CLOSING,
            RESYNC_REQUIRED,
            JOB_QUEUED,
            JOB_PROGRESS,
            JOB_CANCELLING,
            JOB_COMPLETED,
            JOB_FAILED,
            JOB_CANCELLED,
        ];
        let unique: BTreeSet<_> = topics.iter().map(|topic| topic.as_ref()).collect();
        assert_eq!(unique.len(), topics.len());
        for topic in topics {
            assert_eq!(EventTopic::new(topic.as_ref()).unwrap(), topic);
        }
    }
}
