//! Generated identifiers.

use std::sync::atomic::{AtomicU64, Ordering};

use mdctrl_protocol::JobId;

/// Allocates identifiers that are unique within one server run.
#[derive(Debug, Default)]
pub(crate) struct IdSource {
    next_job: AtomicU64,
}

#[cfg_attr(
    not(test),
    expect(dead_code, reason = "called through ServerCore from clients task 3 on")
)]
impl IdSource {
    /// Returns an unused job identifier for a manual or automatic job.
    pub(crate) fn next_job_id(&self) -> JobId {
        loop {
            let number = self.next_job.fetch_add(1, Ordering::Relaxed);
            // The text is always valid. Skipping a rejected number avoids a panic path.
            if let Ok(id) = JobId::new(format!("job-{number}")) {
                return id;
            }
        }
    }
}
