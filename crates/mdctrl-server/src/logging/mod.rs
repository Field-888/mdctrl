//! Outlet for diagnostics that must not change the result of an operation.
//!
//! SV-17 adds the writer thread, rotation and redaction. Until then a server started without a
//! receiver drops its diagnostics. Nothing is ever written to the standard streams.

use std::sync::Arc;

/// Importance of a diagnostic.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Level {
    #[cfg_attr(
        not(test),
        expect(dead_code, reason = "reported by the dispatcher, SV-03")
    )]
    Error,
    Warn,
}

type Receiver = dyn Fn(Level, &str) + Send + Sync;

/// Cloneable handle that every part of a server reports to.
#[derive(Clone, Default)]
pub(crate) struct Log(Option<Arc<Receiver>>);

impl Log {
    /// Reports a failure that the caller cannot return.
    pub(crate) fn error(&self, message: &str) {
        self.write(Level::Error, message);
    }

    /// Reports a condition that the server works around.
    pub(crate) fn warn(&self, message: &str) {
        self.write(Level::Warn, message);
    }

    fn write(&self, level: Level, message: &str) {
        if let Some(receiver) = &self.0 {
            receiver(level, message);
        }
    }

    /// Creates a handle and the list of messages that it collects.
    #[cfg(test)]
    pub(crate) fn recording() -> (Self, Arc<std::sync::Mutex<Vec<String>>>) {
        let messages = Arc::new(std::sync::Mutex::new(Vec::new()));
        let target = Arc::clone(&messages);
        let receiver = move |level: Level, message: &str| {
            target.lock().unwrap().push(format!("{level:?}: {message}"));
        };
        (Self(Some(Arc::new(receiver))), messages)
    }
}
