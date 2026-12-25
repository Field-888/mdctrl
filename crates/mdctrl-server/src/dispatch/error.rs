//! Server errors and their projection to the wire.

use std::error::Error;
use std::fmt;

use mdctrl_core::{CoreError, ErrorReport};
use mdctrl_protocol::base::error as base;
use mdctrl_protocol::domain::index::{self, IndexState, IndexTaskKind};
use mdctrl_protocol::domain::{document, history, workspace};
use mdctrl_protocol::runtime::errors as runtime;
use mdctrl_protocol::{DocumentPath, ErrorCode, ErrorInfo, JobId, LimitKind, Value, codec};

type BoxedSource = Box<dyn Error + Send + Sync>;

/// Failure that belongs to the server rather than to a core domain.
#[derive(Debug, thiserror::Error)]
#[cfg_attr(
    not(test),
    expect(dead_code, reason = "index errors are built by the index, SV-10 on")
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

/// Describes a report with its causes for the log, which removes absolute paths itself.
pub(crate) fn describe_for_log(report: &ErrorReport) -> String {
    let mut text = String::new();
    for error in report.entries() {
        if !text.is_empty() {
            text.push_str("; ");
        }
        text.push_str(&format!("{}: {error}", error.code()));
        let mut source = error.source();
        while let Some(cause) = source {
            text.push_str(&format!(": {cause}"));
            source = cause.source();
        }
    }
    text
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
        details: error.details().map(|details| redact_details("", details)),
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
    const HINTS: &[(ErrorCode, &str)] = &[
        (
            workspace::errors::NOT_FOUND,
            "run `mdctrl init` to create a workspace",
        ),
        (
            workspace::errors::NOT_INITIALIZED,
            "run `mdctrl init` to create a workspace",
        ),
        (
            index::errors::UNAVAILABLE,
            "run `mdctrl open` and keep it open until the index is built",
        ),
    ];
    let found = HINTS.iter().find(|(known, _)| known == code);
    found.map(|(_, hint)| *hint)
}

/// Replaces absolute paths in the details of an error, on every level.
fn redact_details(key: &str, value: Value) -> Value {
    match value {
        // A legal document path is relative, whatever its names look like.
        Value::String(text) if key == "path" && DocumentPath::new(&text).is_ok() => {
            Value::String(text)
        }
        Value::String(text) if key == "key_path" => Value::String(redact_key_path(&text)),
        Value::String(text) => Value::String(redact_paths(&text)),
        Value::Array(items) => {
            let items = items.into_iter().map(|item| redact_details(key, item));
            Value::Array(items.collect())
        }
        Value::Object(entries) => {
            let entries = entries.into_iter().map(|(key, value)| {
                let value = redact_details(&key, value);
                (key, value)
            });
            Value::Object(entries.collect())
        }
        other => other,
    }
}

/// Replaces absolute paths that a configuration file uses as keys.
///
/// Keys can contain every character. Without quotes nothing shows where such a key ends, so the
/// rest is left out.
pub(crate) fn redact_key_path(path: &str) -> String {
    let starts = path.char_indices().filter(|(index, _)| {
        let before = &path[..*index];
        before.is_empty() || before.ends_with(['.', '"', '\''])
    });
    for (start, _) in starts {
        let (before, rest) = path.split_at(start);
        if is_absolute_path(rest) {
            let quote = before.chars().last().filter(|last| *last != '.');
            let after = quote.and_then(|quote| rest.find(quote).map(|end| &rest[end..]));
            let after = after.map(redact_key_path).unwrap_or_default();
            return format!("{before}<path>{after}");
        }
    }
    path.to_owned()
}

/// Replaces absolute paths in a message for clients.
fn redact_paths(message: &str) -> String {
    replace_paths(message, |_| "<path>".to_owned())
}

/// Replaces absolute paths in a message.
///
/// Inside quotes or backticks a path ends with them, otherwise at whitespace or closing
/// punctuation.
pub(crate) fn replace_paths(message: &str, replacement: impl Fn(&str) -> String) -> String {
    let mut output = String::with_capacity(message.len());
    // The last two characters.
    let mut previous: [Option<char>; 2] = [None, None];
    // An apostrophe is no reliable quote, so it counts only directly before the path.
    let mut open_quote = None;
    let mut rest = message;
    while let Some(character) = rest.chars().next() {
        let is_name =
            |character: char| character.is_alphanumeric() || matches!(character, '_' | '-');
        let is_word = match previous {
            // The dot of a key path such as `index./srv/a`, not the one of `./a` or `../a`.
            [Some(before), Some('.')] if is_name(before) || before == '"' => false,
            [_, Some(last)] => is_name(last) || matches!(last, '/' | '\\' | '.' | '~'),
            _ => false,
        };
        let is_url = previous[1] == Some(':') && rest.starts_with("//");
        if !is_word && !is_url && is_absolute_path(rest) {
            let quote = previous[1].filter(|last| matches!(last, '"' | '\'' | '`'));
            let end_of = |quote: Option<char>| quote.and_then(|quote| rest.find(quote));
            let length = end_of(quote).or_else(|| end_of(open_quote)).or_else(|| {
                rest.find(|end: char| {
                    end.is_whitespace() || matches!(end, '"' | '\'' | '`' | ')' | ',' | ';')
                })
            });
            let (path, after) = rest.split_at(length.unwrap_or(rest.len()));
            output.push_str(&replacement(path));
            rest = after;
            previous = [None, Some('>')];
            continue;
        }
        if matches!(character, '"' | '`') {
            open_quote = match open_quote {
                None => Some(character),
                Some(open) if open == character => None,
                open => open,
            };
        }
        output.push(character);
        previous = [previous[1], Some(character)];
        rest = &rest[character.len_utf8()..];
    }
    output
}

/// Recognizes the beginning of an absolute path, also in the form of a `file:` URL.
fn is_absolute_path(text: &str) -> bool {
    let bytes = text.as_bytes();
    let is_file_url =
        bytes.len() > 5 && bytes[..5].eq_ignore_ascii_case(b"file:") && bytes[5] == b'/';
    let has_drive = bytes.len() > 2
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && matches!(bytes[2], b'/' | b'\\');
    let has_root = text.starts_with('/')
        && text[1..].starts_with(|next: char| !next.is_whitespace() && next != ')');
    is_file_url || has_drive || has_root || text.starts_with("\\\\")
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

    /// Every error code of MVP1 and whether the protocol marks it as retryable.
    const CODES: &[(ErrorCode, bool)] = &[
        (base::INVALID_MESSAGE, false),
        (base::VERSION_MISMATCH, false),
        (base::UNSUPPORTED_PRIMITIVE, false),
        (base::UNSUPPORTED_CAPABILITY, false),
        (base::LIMIT_EXCEEDED, false),
        (base::INTERNAL, false),
        (runtime::HANDSHAKE_REQUIRED, false),
        (runtime::HANDSHAKE_TIMEOUT, true),
        (runtime::SESSION_CLOSED, true),
        (runtime::CANCELLED, false),
        (runtime::TIMEOUT, true),
        (runtime::REQUEST_ID_CONFLICT, false),
        (runtime::REQUEST_IN_PROGRESS, true),
        (runtime::REQUEST_NOT_FOUND, false),
        (runtime::JOB_NOT_FOUND, false),
        (runtime::SUBSCRIPTION_NOT_FOUND, false),
        (runtime::OVERLOADED, true),
        (workspace::errors::NOT_FOUND, false),
        (workspace::errors::NOT_INITIALIZED, false),
        (workspace::errors::LOCKED, true),
        (workspace::errors::CONFIG_INVALID, false),
        (workspace::errors::CONFIG_CONFLICT, true),
        (workspace::errors::CONFIG_FORBIDDEN, false),
        (workspace::errors::SCHEMA_UNSUPPORTED, false),
        (workspace::errors::SCHEMA_MIGRATION_FAILED, false),
        (workspace::errors::STATE_INVALID, false),
        (workspace::errors::NOT_WRITABLE, false),
        (workspace::errors::PATH_REJECTED, false),
        (workspace::errors::PERMISSION_DENIED, false),
        (document::errors::NOT_FOUND, false),
        (document::errors::UNREADABLE, false),
        (document::errors::STATE_UNKNOWN, true),
        (document::errors::VERSION_MISMATCH, false),
        (index::errors::UNAVAILABLE, false),
        (index::errors::BUSY, true),
        (index::errors::FAILED, false),
        (history::errors::NOT_FOUND, false),
        (history::errors::NODE_NOT_FOUND, false),
        (history::errors::PROVENANCE_NOT_FOUND, false),
        (history::errors::UNAVAILABLE, true),
    ];

    /// Error with an arbitrary code, because no single type can produce all of them.
    #[derive(Debug, thiserror::Error)]
    #[error("cannot open {place}")]
    struct Coded {
        code: ErrorCode,
        place: &'static str,
        #[source]
        source: std::io::Error,
    }

    impl Coded {
        fn new(code: &ErrorCode, place: &'static str) -> Self {
            Self {
                code: code.clone(),
                place,
                source: std::io::Error::other("/home/user/secret.md"),
            }
        }
    }

    impl CoreError for Coded {
        fn code(&self) -> ErrorCode {
            self.code.clone()
        }

        fn details(&self) -> Option<Value> {
            Some(Value::Object(
                [("key".to_owned(), Value::Bool(true))].into(),
            ))
        }
    }

    #[test]
    fn every_code_is_projected_as_the_protocol_defines() {
        for place in ["/srv/private/a.md", r"C:\private\a.md", r"\\host\private"] {
            for (index, (code, retryable)) in CODES.iter().enumerate() {
                let (other, other_retryable) = &CODES[(index + 1) % CODES.len()];
                let mut report = ErrorReport::new(Coded::new(code, place));
                report.push(Coded::new(other, place));
                let info = report_to_error_info(report);
                assert_eq!((&info.code, info.retryable), (code, *retryable));
                assert_eq!(info.message, "cannot open <path>");
                let Some(Value::Object(details)) = &info.details else {
                    panic!("{code} lost its details");
                };
                assert_eq!(details.get("key"), Some(&Value::Bool(true)));
                let related = info.related().unwrap();
                assert_eq!(related.len(), 1);
                assert_eq!(
                    (&related[0].code, related[0].retryable),
                    (other, *other_retryable)
                );
                let text = format!("{info:?}");
                assert!(!text.contains("private") && !text.contains("secret"));
            }
        }
        assert!(!is_retryable(&ErrorCode::new("future.condition").unwrap()));
    }

    #[test]
    fn the_code_table_covers_every_declared_error() {
        let declared = [
            mdctrl_protocol::runtime::descriptors(),
            workspace::descriptors(),
            document::descriptors(),
            mdctrl_protocol::domain::search::descriptors(),
            index::descriptors(),
        ];
        for descriptor in declared.into_iter().flatten() {
            for code in &descriptor.errors {
                assert!(
                    CODES.iter().any(|(known, _)| known == code),
                    "{} declares {code}",
                    descriptor.id
                );
            }
        }
        let distinct: std::collections::BTreeSet<_> = CODES.iter().map(|(code, _)| code).collect();
        assert_eq!(distinct.len(), CODES.len());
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

    /// Errors of the domains whose text comes from files or from the system (A-13).
    #[test]
    fn absolute_paths_are_removed_from_details() {
        let layer = mdctrl_core::ConfigLayerKind::Shared;
        let secret = "/srv/private docs/a.md";
        let document = mdctrl_protocol::DocumentPath::new("docs/a.md").unwrap();
        let reports = [
            ErrorReport::new(WorkspaceError::ConfigInvalid {
                layer: Some(layer),
                key_path: Some(format!("index.{secret}")),
                reason: format!("`{secret}` is no number"),
            }),
            ErrorReport::new(WorkspaceError::ConfigForbidden {
                layer,
                key_path: format!("index.\"{secret}\".x"),
                reason: "not here".to_owned(),
            }),
            ErrorReport::new(WorkspaceError::ConfigForbidden {
                layer,
                key_path: format!("index.\"file://{secret}\".x"),
                reason: "not here".to_owned(),
            }),
            ErrorReport::new(WorkspaceError::StateInvalid {
                reason: format!("cannot open '{secret}'"),
            }),
            ErrorReport::new(WorkspaceError::NotWritable {
                area: secret.to_owned(),
            }),
            ErrorReport::new(WorkspaceError::PathRejected {
                path: Some(secret.to_owned()),
                reason: "outside".to_owned(),
            }),
            ErrorReport::new(mdctrl_core::DocumentError::Unreadable {
                path: document.clone(),
                reason: format!("'{secret}' is locked"),
            }),
            ErrorReport::new(ServerError::IndexFailed {
                reason: format!("cannot open \"{secret}\""),
            }),
        ];
        for report in reports {
            let code = report.primary().code();
            let mut outer = ErrorReport::new(WorkspaceError::NotFound);
            outer.push(BusError::handler(ReportError(report)));
            let info = report_to_error_info(outer);
            let text = String::from_utf8(codec::encode_json(&info).unwrap()).unwrap();
            assert_eq!(info.related().unwrap()[0].code, code);
            assert!(!text.contains("private") && !text.contains("srv"), "{text}");
            assert!(text.contains("<path>"), "{text}");
        }
    }

    #[test]
    fn details_keep_relative_paths_and_other_values() {
        // Valid names that look like the beginning of an absolute path.
        for name in ["docs/a.md", "notes /srv/a.md", "a.b./c.md"] {
            let path = mdctrl_protocol::DocumentPath::new(name).unwrap();
            let info =
                report_to_error_info(ErrorReport::new(mdctrl_core::DocumentError::NotFound {
                    path,
                }));
            let Some(Value::Object(details)) = info.details else {
                panic!("the error has details");
            };
            assert_eq!(details["path"], Value::String(name.to_owned()));
        }
        let info = report_to_error_info(ErrorReport::new(WorkspaceError::ConfigInvalid {
            layer: None,
            key_path: Some("index.weights.title".to_owned()),
            reason: "the number is outside the supported range".to_owned(),
        }));
        let Some(Value::Object(details)) = info.details else {
            panic!("the error has details");
        };
        let key_path = Value::String("index.weights.title".to_owned());
        assert_eq!(details["key_path"], key_path);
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
            ("open file:///srv/a.md: denied", "open <path> denied"),
            ("open 'File:///srv/my docs/a.md'", "open '<path>'"),
            ("(file://host/a), file:/srv/a", "(<path>), <path>"),
            ("file:///C:/docs/a.md", "<path>"),
            ("read the file: a / b", "read the file: a / b"),
            ("a / b", "a / b"),
            ("see ./docs/a.md or ../b.md", "see ./docs/a.md or ../b.md"),
            ("key index./srv/a is unknown", "key index.<path> is unknown"),
            (r"key index.C:\a is unknown", "key index.<path> is unknown"),
            ("key `index./srv/my docs/a` is", "key `index.<path>` is"),
            (
                "key `index.\"/srv/my docs\".a` is",
                "key `index.\"<path>\".a` is",
            ),
        ] {
            assert_eq!(redact_paths(input), expected);
        }
    }
}
