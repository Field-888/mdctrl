//! Human-readable errors and warnings on stderr.

use std::io::{self, Write};

use mdctrl_protocol::{ErrorInfo, Value, Warning, codec};

use crate::cli::UsageError;
use crate::error::CliFailure;
use crate::output::sanitize::sanitize;

/// Writes a usage error before a command starts.
pub(crate) fn write_usage(err: &mut dyn Write, error: &UsageError) -> io::Result<()> {
    writeln!(err, "error: {}", sanitize(&error.to_string()))?;
    writeln!(err, "Run 'mdctrl --help' for usage.")
}

/// Writes one protocol/server error line, why the index could not be built, and the optional hint.
pub(crate) fn write_error(err: &mut dyn Write, error: &ErrorInfo) -> io::Result<()> {
    writeln!(
        err,
        "error[{}]: {}",
        sanitize(error.code.as_ref()),
        sanitize(&error.message)
    )?;
    if let Some(cause) = last_error(error) {
        writeln!(
            err,
            "cause[{}]: {}",
            sanitize(cause.code.as_ref()),
            sanitize(&cause.message)
        )?;
    }
    if let Some(hint) = &error.hint {
        writeln!(err, "hint: {}", sanitize(hint))?;
    }
    Ok(())
}

/// Returns the failure of the index that a command has added to its error.
fn last_error(error: &ErrorInfo) -> Option<ErrorInfo> {
    let Some(Value::Object(details)) = &error.details else {
        return None;
    };
    codec::decode_value(details.get("last_error")?).ok()
}

/// Writes why a command could not check for a newer result. Only for `--verbose`, because the result
/// is valid.
pub(crate) fn write_later_error(err: &mut dyn Write, error: &ErrorInfo) -> io::Result<()> {
    writeln!(
        err,
        "verbose: no newer result: [{}] {}",
        sanitize(error.code.as_ref()),
        sanitize(&error.message)
    )
}

/// Writes warnings unless `--quiet` suppressed non-error output.
pub(crate) fn write_warnings(
    err: &mut dyn Write,
    warnings: &[Warning],
    quiet: bool,
) -> io::Result<()> {
    if quiet {
        return Ok(());
    }
    for warning in warnings {
        writeln!(
            err,
            "warning[{}]: {}",
            sanitize(warning.code.as_ref()),
            sanitize(&warning.message)
        )?;
    }
    Ok(())
}

/// Writes a command failure without a JSON envelope.
pub(crate) fn write_failure(
    err: &mut dyn Write,
    failure: &CliFailure,
    quiet: bool,
) -> io::Result<()> {
    if let Some(usage) = failure.as_usage() {
        return write_usage(err, usage);
    }
    if let Some(error) = failure.error_info() {
        write_error(err, &error)?;
    }
    write_warnings(err, failure.warnings(), quiet)
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::rc::Rc;

    use mdctrl_protocol::ErrorCode;

    use super::*;

    #[derive(Clone, Default)]
    struct Sink(Rc<RefCell<Vec<u8>>>);

    impl Write for Sink {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            self.0.borrow_mut().extend_from_slice(bytes);
            Ok(bytes.len())
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    impl Sink {
        fn text(&self) -> String {
            String::from_utf8(self.0.borrow().clone()).unwrap()
        }
    }

    #[test]
    fn errors_and_hints_are_sanitized() {
        let mut sink = Sink::default();
        let error = ErrorInfo {
            code: ErrorCode::new("workspace.not_found").unwrap(),
            message: "bad\u{1b}[31m\nmessage".to_owned(),
            retryable: false,
            details: None,
            hint: Some("run\rinit".to_owned()),
        };
        write_error(&mut sink, &error).unwrap();
        let text = sink.text();
        assert!(text.contains("error[workspace.not_found]:"));
        assert!(!text.contains('\u{1b}'));
        assert!(text.contains('\n'));
        assert_eq!(text.lines().count(), 2);
        assert!(text.contains("hint: run\u{FFFD}init"));
    }

    #[test]
    fn the_failure_of_the_index_is_shown_between_error_and_hint() {
        let cause = ErrorInfo {
            code: ErrorCode::new("index.failed").unwrap(),
            message: "the disk is\u{1b}[31m full".to_owned(),
            retryable: true,
            details: None,
            hint: None,
        };
        let mut error = ErrorInfo {
            code: ErrorCode::new("index.unavailable").unwrap(),
            message: "no index".to_owned(),
            hint: Some("open it".to_owned()),
            details: Some(Value::Object(
                [(
                    "last_error".to_owned(),
                    codec::encode_value(&cause).unwrap(),
                )]
                .into(),
            )),
            ..cause
        };
        let mut sink = Sink::default();
        write_error(&mut sink, &error).unwrap();
        assert_eq!(
            sink.text(),
            "error[index.unavailable]: no index\n\
             cause[index.failed]: the disk is\u{FFFD}[31m full\n\
             hint: open it\n"
        );
        // Anything else in its place is left to `--json`.
        error.details = Some(Value::Object(
            [("last_error".to_owned(), Value::Bool(true))].into(),
        ));
        let mut sink = Sink::default();
        write_error(&mut sink, &error).unwrap();
        assert_eq!(sink.text().lines().count(), 2);
    }

    #[test]
    fn warnings_are_suppressed_by_quiet() {
        let warning = Warning {
            code: "index.pinyin_unsupported".parse().unwrap(),
            message: "ignored setting".to_owned(),
            details: None,
        };
        let mut sink = Sink::default();
        write_warnings(&mut sink, std::slice::from_ref(&warning), true).unwrap();
        assert!(sink.text().is_empty());
        write_warnings(&mut sink, &[warning], false).unwrap();
        assert!(sink.text().contains("warning[index.pinyin_unsupported]:"));
    }

    #[test]
    fn usage_failures_never_write_a_json_envelope() {
        let mut sink = Sink::default();
        write_failure(&mut sink, &CliFailure::Usage(UsageError::default()), false).unwrap();
        let text = sink.text();
        assert!(text.starts_with("error: "));
        assert!(text.contains("Run 'mdctrl --help' for usage."));
        assert!(!text.contains('{'));
    }
}
