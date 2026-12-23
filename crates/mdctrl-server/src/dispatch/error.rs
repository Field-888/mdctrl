//! Server errors and their projection to the wire.

use std::error::Error;
use std::fmt;

use mdctrl_core::{CoreError, ErrorReport};
use mdctrl_protocol::base::error as base;
use mdctrl_protocol::domain::index::{self, IndexState, IndexTaskKind};
use mdctrl_protocol::domain::{document, history, workspace};
use mdctrl_protocol::runtime::errors as runtime;
use mdctrl_protocol::{ErrorCode, ErrorInfo, JobId, LimitKind, Value, codec};

type BoxedSource = Box<dyn Error + Send + Sync>;

/// Failure that belongs to the server rather than to a core domain.
#[derive(Debug, thiserror::Error)]
#[cfg_attr(
    not(test),
    expect(dead_code, reason = "built by the dispatcher and index, SV-03 on")
)]
pub(crate) enum ServerError {
    #[error("request timed out")]
    Timeout,
    #[error("request was cancelled")]
    Cancelled,
    #[error("session is closed")]
    SessionClosed,
    #[error("index is unavailable")]
    IndexUnavailable { state: IndexState },
    #[error("an index task is already running")]
    IndexBusy { kind: IndexTaskKind, job_id: JobId },
    #[error("index task failed: {reason}")]
    IndexFailed { reason: String },
    #[error("limit exceeded: {kind:?}")]
    LimitExceeded { kind: LimitKind },
    #[error("invalid message: {reason}")]
    InvalidMessage { reason: String },
    #[error("internal error")]
    Internal {
        #[source]
        source: BoxedSource,
    },
}

/// Builds an `internal` report. `reason` reaches the log only.
pub(crate) fn internal(reason: impl Into<BoxedSource>) -> ErrorReport {
    ErrorReport::new(ServerError::Internal {
        source: reason.into(),
    })
}

impl CoreError for ServerError {
    fn code(&self) -> ErrorCode {
        match self {
            Self::Timeout => runtime::TIMEOUT,
            Self::Cancelled => runtime::CANCELLED,
            Self::SessionClosed => runtime::SESSION_CLOSED,
            Self::IndexUnavailable { .. } => index::errors::UNAVAILABLE,
            Self::IndexBusy { .. } => index::errors::BUSY,
            Self::IndexFailed { .. } => index::errors::FAILED,
            Self::LimitExceeded { .. } => base::LIMIT_EXCEEDED,
            Self::InvalidMessage { .. } => base::INVALID_MESSAGE,
            Self::Internal { .. } => base::INTERNAL,
        }
    }

    fn details(&self) -> Option<Value> {
        let entries = match self {
            Self::IndexUnavailable { state } => vec![("state", codec::encode_value(state))],
            Self::IndexBusy { kind, job_id } => vec![
                ("kind", codec::encode_value(kind)),
                ("job_id", codec::encode_value(job_id)),
            ],
            Self::IndexFailed { reason } | Self::InvalidMessage { reason } => {
                vec![("reason", codec::encode_value(&redact_paths(reason)))]
            }
            Self::LimitExceeded { kind } => vec![("kind", codec::encode_value(kind))],
            Self::Timeout | Self::Cancelled | Self::SessionClosed | Self::Internal { .. } => {
                return None;
            }
        };
        let entries = entries
            .into_iter()
            .filter_map(|(key, value)| Some((key.to_owned(), value.ok()?)));
        Some(Value::Object(entries.collect()))
    }
}

/// Carries a whole report through the bus, which accepts single errors only.
#[derive(Debug)]
#[cfg_attr(not(test), expect(dead_code, reason = "wraps handler errors, SV-03"))]
pub(crate) struct ReportError(pub ErrorReport);

impl fmt::Display for ReportError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Display::fmt(self.0.primary(), formatter)
    }
}

impl Error for ReportError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        self.0.primary().source()
    }
}

impl CoreError for ReportError {
    fn code(&self) -> ErrorCode {
        self.0.primary().code()
    }

    fn details(&self) -> Option<Value> {
        project(&self.0).details
    }
}

/// Converts a report to the error sent to clients. This is the only projection.
///
/// The first error supplies code, message and details. The others follow in `details.related`.
/// Source chains are left out, because they may contain local paths.
pub fn report_to_error_info(report: ErrorReport) -> ErrorInfo {
    project(&report)
}

fn project(report: &ErrorReport) -> ErrorInfo {
    let info = project_entry(report.primary());
    let others = report.entries().skip(1).map(project_entry);
    // An entry that passed through the bus may already carry related errors.
    let related: Vec<_> = info
        .related()
        .unwrap_or_default()
        .into_iter()
        .chain(others)
        .collect();
    let without_related = info.clone();
    info.with_related(related).unwrap_or(without_related)
}

fn project_entry(error: &(dyn CoreError + 'static)) -> ErrorInfo {
    let code = error.code();
    ErrorInfo {
        message: redact_paths(&error.to_string()),
        retryable: is_retryable(&code),
        details: error.details(),
        hint: hint(&code).map(str::to_owned),
        code,
    }
}

/// Returns whether the same request may succeed later. Unlisted codes are not retryable.
pub(crate) fn is_retryable(code: &ErrorCode) -> bool {
    const RETRYABLE: &[ErrorCode] = &[
        runtime::TIMEOUT,
        runtime::OVERLOADED,
        runtime::HANDSHAKE_TIMEOUT,
        runtime::REQUEST_IN_PROGRESS,
        runtime::SESSION_CLOSED,
        workspace::errors::LOCKED,
        workspace::errors::CONFIG_CONFLICT,
        document::errors::STATE_UNKNOWN,
        index::errors::BUSY,
        history::errors::UNAVAILABLE,
    ];
    RETRYABLE.contains(code)
}

fn hint(code: &ErrorCode) -> Option<&'static str> {
    [
        workspace::errors::NOT_FOUND,
        workspace::errors::NOT_INITIALIZED,
    ]
    .contains(code)
    .then_some("run `mdctrl init` to create a workspace")
}

/// Replaces absolute paths in a message.
///
/// A path ends at whitespace or closing punctuation, or at the closing quote when it is quoted.
fn redact_paths(message: &str) -> String {
    let mut output = String::with_capacity(message.len());
    let mut previous = None;
    let mut rest = message;
    while let Some(character) = rest.chars().next() {
        let is_word = previous.is_some_and(|previous: char| {
            previous.is_alphanumeric() || matches!(previous, '/' | '\\' | '.' | '_' | '-' | '~')
        });
        let is_url = previous == Some(':') && rest.starts_with("//");
        if !is_word && !is_url && is_absolute_path(rest) {
            let quote = previous.filter(|previous| matches!(previous, '"' | '\'' | '`'));
            let length = rest
                .find(|end: char| match quote {
                    Some(quote) => end == quote,
                    None => {
                        end.is_whitespace() || matches!(end, '"' | '\'' | '`' | ')' | ',' | ';')
                    }
                })
                .unwrap_or(rest.len());
            output.push_str("<path>");
            rest = &rest[length..];
            previous = Some('>');
            continue;
        }
        output.push(character);
        previous = Some(character);
        rest = &rest[character.len_utf8()..];
    }
    output
}

fn is_absolute_path(text: &str) -> bool {
    let bytes = text.as_bytes();
    let has_drive = bytes.len() > 2
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && matches!(bytes[2], b'/' | b'\\');
    let has_root = text.starts_with('/')
        && text[1..].starts_with(|next: char| !next.is_whitespace() && next != ')');
    has_drive || has_root || text.starts_with("\\\\")
}

#[cfg(test)]
mod tests {
    use mdctrl_core::{BusError, WorkspaceError};

    use super::*;

    #[test]
    fn server_errors_use_their_wire_codes() {
        let cases = [
            (ServerError::Timeout, "runtime.timeout", true),
            (ServerError::Cancelled, "runtime.cancelled", false),
            (ServerError::SessionClosed, "runtime.session_closed", true),
            (
                ServerError::IndexUnavailable {
                    state: IndexState::Missing,
                },
                "index.unavailable",
                false,
            ),
            (
                ServerError::IndexBusy {
                    kind: IndexTaskKind::Updating,
                    job_id: JobId::new("job-1").unwrap(),
                },
                "index.busy",
                true,
            ),
            (
                ServerError::IndexFailed {
                    reason: "disk full".to_owned(),
                },
                "index.failed",
                false,
            ),
            (
                ServerError::LimitExceeded {
                    kind: LimitKind::ResultCount,
                },
                "protocol.limit_exceeded",
                false,
            ),
            (
                ServerError::InvalidMessage {
                    reason: "bad".to_owned(),
                },
                "protocol.invalid_message",
                false,
            ),
        ];
        for (error, code, retryable) in cases {
            let info = report_to_error_info(ErrorReport::new(error));
            assert_eq!((info.code.as_ref(), info.retryable), (code, retryable));
        }
    }

    #[test]
    fn projection_keeps_related_errors_and_hides_sources() {
        let mut report = ErrorReport::new(WorkspaceError::NotInitialized);
        report.push(ServerError::Timeout);
        let info = report_to_error_info(report);
        assert_eq!(info.code.as_ref(), "workspace.not_initialized");
        assert!(info.hint.is_some_and(|hint| hint.contains("mdctrl init")));

        let mut report = ErrorReport::new(WorkspaceError::NotFound);
        report.push(ServerError::Timeout);
        let mut outer = ErrorReport::new(BusError::handler(ReportError(report)));
        outer.push(ServerError::Cancelled);
        let info = report_to_error_info(outer);
        let related = info.related().unwrap();
        let codes: Vec<_> = related.iter().map(|info| info.code.as_ref()).collect();
        assert_eq!(info.code.as_ref(), "workspace.not_found");
        assert_eq!(codes, ["runtime.timeout", "runtime.cancelled"]);

        let info = report_to_error_info(internal("cannot open /srv/private/meta.db"));
        assert_eq!(info.code.as_ref(), "internal");
        assert!(!format!("{info:?}").contains("private"));
    }

    #[test]
    fn absolute_paths_are_removed_from_messages() {
        for (input, expected) in [
            ("open /srv/a.md: denied", "open <path> denied"),
            ("open '/srv/my docs/a.md': denied", "open '<path>': denied"),
            (r"open C:\docs\a.md", "open <path>"),
            ("(/srv/a), \\\\host\\share", "(<path>), <path>"),
            ("read docs/a.md and/or b", "read docs/a.md and/or b"),
            ("see https://example.com/a", "see https://example.com/a"),
            ("a / b", "a / b"),
        ] {
            assert_eq!(redact_paths(input), expected);
        }
    }
}
