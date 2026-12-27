//! Diagnostics that must not change the result of an operation.
//!
//! Every part of a server reports to a [`Log`]. It passes `tracing` events to the subscriber of this
//! one server, which removes what must not be stored and hands finished lines to the thread that
//! owns the file below `.mdctrl/logs/`. There is no global subscriber, so several servers in one
//! process never share a file and the subscriber of the host application stays untouched.
//!
//! Nothing is written to the standard streams, and no caller ever waits for the disk.

mod layer;
mod redact;
mod rotate;
#[cfg(test)]
mod tests;
mod writer;

use std::cell::RefCell;
use std::panic::Location;
use std::sync::{Arc, Once};
use std::time::Duration;

use mdctrl_core::ErrorReport;
use mdctrl_core::workspace::LoggingConfig;
use mdctrl_protocol::{DocumentPath, JobId, PrimitiveId, RequestId, SessionId};
use tracing::{Dispatch, Span, dispatcher};
use tracing_subscriber::layer::SubscriberExt;

use crate::dispatch::describe_for_log;
use layer::RecordLayer;
pub(crate) use writer::{LOG_THREAD, LogEnd, LogHandle, LogPlace};
use writer::{Limits, Outlet};

/// Importance of a diagnostic, most important first.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub(crate) enum Level {
    Error,
    Warn,
    Info,
    Debug,
    Trace,
}

impl Level {
    const ALL: [Self; 5] = [
        Self::Error,
        Self::Warn,
        Self::Info,
        Self::Debug,
        Self::Trace,
    ];

    fn name(self) -> &'static str {
        match self {
            Self::Error => "error",
            Self::Warn => "warn",
            Self::Info => "info",
            Self::Debug => "debug",
            Self::Trace => "trace",
        }
    }

    /// Level of the configuration. `None` for a name that does not exist.
    fn parse(name: &str) -> Option<Self> {
        let mut levels = Self::ALL.into_iter();
        levels.find(|level| level.name().eq_ignore_ascii_case(name.trim()))
    }
}

struct Target {
    dispatch: Dispatch,
    outlet: Arc<Outlet>,
}

/// Cloneable handle that every part of a server reports to. The default one drops everything.
#[derive(Clone)]
pub(crate) struct Log {
    target: Option<Arc<Target>>,
    /// Request or job that the diagnostics belong to.
    context: Span,
    #[cfg(test)]
    recorder: Option<Arc<std::sync::Mutex<Vec<String>>>>,
}

impl Default for Log {
    fn default() -> Self {
        Self {
            target: None,
            context: Span::none(),
            #[cfg(test)]
            recorder: None,
        }
    }
}

/// What an event says besides its message.
#[derive(Default)]
struct Details<'a> {
    code: Option<&'a str>,
    duration: Option<Duration>,
}

impl Log {
    /// Creates the log of one server. Nothing is written before [`LogHandle::open`].
    pub(crate) fn start(&self, clock: Arc<dyn crate::util::Clock>) -> LogHandle {
        self.start_with(clock, Limits::default())
    }

    fn start_with(&self, clock: Arc<dyn crate::util::Clock>, limits: Limits) -> LogHandle {
        install_panic_hook();
        let outlet = Arc::new(Outlet::new(clock, limits));
        let layer = RecordLayer::new(Arc::clone(&outlet));
        let dispatch = Dispatch::new(tracing_subscriber::registry().with(layer));
        let target = Target {
            dispatch,
            outlet: Arc::clone(&outlet),
        };
        let log = Self {
            target: Some(Arc::new(target)),
            ..self.clone()
        };
        LogHandle::new(log, outlet)
    }

    /// Reports a failure that the caller cannot return.
    #[track_caller]
    pub(crate) fn error(&self, message: &str) {
        self.write(Level::Error, message, Details::default());
    }

    /// Reports a condition that the server works around.
    #[track_caller]
    pub(crate) fn warn(&self, message: &str) {
        self.write(Level::Warn, message, Details::default());
    }

    /// Reports a step in the life of the server.
    #[track_caller]
    pub(crate) fn info(&self, message: &str) {
        self.write(Level::Info, message, Details::default());
    }

    /// Reports the end of work that took a while.
    #[track_caller]
    pub(crate) fn info_after(&self, message: &str, duration: Duration) {
        let details = Details {
            duration: Some(duration),
            ..Details::default()
        };
        self.write(Level::Info, message, details);
    }

    /// Reports a detail that only a search for a defect needs.
    #[track_caller]
    pub(crate) fn debug(&self, message: &str) {
        self.write(Level::Debug, message, Details::default());
    }

    /// Reports an error with its code and its causes.
    #[track_caller]
    pub(crate) fn failed(&self, what: &str, report: &ErrorReport) {
        let code = report.primary().code();
        let details = Details {
            code: Some(code.as_ref()),
            ..Details::default()
        };
        let message = format!("{what} failed: {}", describe_for_log(report));
        self.write(Level::Error, &message, details);
    }

    /// Notes the answer to a request.
    #[track_caller]
    pub(crate) fn answered(&self, code: Option<&str>, duration: Duration) {
        let details = Details {
            code,
            duration: Some(duration),
        };
        self.write(Level::Debug, "request answered", details);
    }

    /// Log for everything that happens because of one request.
    pub(crate) fn for_request(
        &self,
        session_id: &SessionId,
        request_id: &RequestId,
        primitive: &PrimitiveId,
    ) -> Self {
        self.within(|parent| {
            tracing::error_span!(
                parent: parent,
                "request",
                session_id = session_id.as_ref(),
                request_id = request_id.as_ref(),
                primitive = primitive.as_ref(),
            )
        })
    }

    pub(crate) fn for_job(&self, job_id: &JobId) -> Self {
        self.within(|parent| tracing::error_span!(parent: parent, "job", job_id = job_id.as_ref()))
    }

    pub(crate) fn for_path(&self, path: &DocumentPath) -> Self {
        self.within(|parent| tracing::error_span!(parent: parent, "document", path = path.as_str()))
    }

    /// Uses other settings from now on.
    pub(crate) fn reload(&self, config: &LoggingConfig) {
        if let Some(target) = &self.target {
            let level = Level::parse(&config.level);
            target.outlet.configure(level, config.format);
            if level.is_none() {
                self.warn("logging.level has an unknown value, `info` is used");
            }
        }
    }

    fn within(&self, span: impl FnOnce(&Span) -> Span) -> Self {
        let mut log = self.clone();
        if let Some(target) = &self.target {
            log.context = dispatcher::with_default(&target.dispatch, || span(&self.context));
        }
        log
    }

    #[track_caller]
    fn write(&self, level: Level, message: &str, details: Details<'_>) {
        let origin = module_of(Location::caller().file());
        self.write_from(&origin, level, message, details);
    }

    fn write_from(&self, origin: &str, level: Level, message: &str, details: Details<'_>) {
        #[cfg(test)]
        if let Some(recorder) = self.recorder.as_ref().filter(|_| level <= Level::Warn) {
            let message = redact::Cleaner::default().clean(message);
            let mut messages = recorder.lock().unwrap();
            messages.push(format!("{level:?}: {message}"));
        }
        let Some(target) = &self.target else {
            return;
        };
        let Details { code, duration } = details;
        let duration_ms =
            duration.map(|spent| u64::try_from(spent.as_millis()).unwrap_or(u64::MAX));
        // Every level needs its own call, because it is part of the static description.
        macro_rules! emit {
            ($level:ident) => {
                tracing::event!(
                    parent: &self.context,
                    tracing::Level::$level,
                    origin,
                    code,
                    duration_ms,
                    message,
                )
            };
        }
        dispatcher::with_default(&target.dispatch, || match level {
            Level::Error => emit!(ERROR),
            Level::Warn => emit!(WARN),
            Level::Info => emit!(INFO),
            Level::Debug => emit!(DEBUG),
            Level::Trace => emit!(TRACE),
        });
    }

    /// Makes this the log for panics of the current thread.
    pub(crate) fn watch_thread(&self) {
        THREAD_LOG.with(|log| *log.borrow_mut() = Some(self.clone()));
    }

    /// Creates a handle and the list of warnings and errors that it collects.
    #[cfg(test)]
    pub(crate) fn recording() -> (Self, Arc<std::sync::Mutex<Vec<String>>>) {
        let messages = Arc::new(std::sync::Mutex::new(Vec::new()));
        let log = Self {
            recorder: Some(Arc::clone(&messages)),
            ..Self::default()
        };
        (log, messages)
    }
}

/// Turns the path of a source file into a module path. The directory in which the server was built
/// is nobody's business.
fn module_of(file: &str) -> String {
    let file = file.replace('\\', "/");
    let Some((before, module)) = file.rsplit_once("src/") else {
        return "unknown".to_owned();
    };
    let is_own = before.is_empty() || before.ends_with("mdctrl-server/");
    if !is_own {
        return "dependency".to_owned();
    }
    let module = module.trim_end_matches(".rs");
    let module = module.trim_end_matches("/mod").trim_end_matches("lib");
    format!("mdctrl_server::{}", module.replace('/', "::"))
}

thread_local! {
    static THREAD_LOG: RefCell<Option<Log>> = const { RefCell::new(None) };
}

/// Notes where a thread of a server panicked, and then does what was done before.
///
/// The message of the panic stays out of the log. The standard library quotes the text that an
/// operation failed on, so it may contain a part of a document.
fn install_panic_hook() {
    static HOOK: Once = Once::new();
    HOOK.call_once(|| {
        let previous = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            let log = THREAD_LOG.try_with(|log| log.try_borrow().ok()?.clone());
            if let Ok(Some(log)) = log {
                let (origin, line) = info.location().map_or_else(
                    || ("unknown".to_owned(), 0),
                    |place| (module_of(place.file()), place.line()),
                );
                let thread = std::thread::current();
                let name = thread.name().unwrap_or("unnamed");
                let message = format!("thread {name} panicked in line {line}");
                log.write_from(&origin, Level::Error, &message, Details::default());
            }
            previous(info);
        }));
    });
}
