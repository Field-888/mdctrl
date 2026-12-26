//! Command handlers.

use crate::app::ServerSession;
use crate::error::CliFailure;

pub(crate) mod find;
pub(crate) mod init;
pub(crate) mod open;
pub(crate) mod search;
pub(crate) mod status;

/// Stops the server after the command body and preserves the command result.
///
/// A failed stop is reported as `internal` unless the command was interrupted,
/// in which case the interrupt exit code takes precedence.
pub(crate) fn finish_session<T>(
    session: ServerSession,
    result: Result<T, CliFailure>,
) -> Result<T, CliFailure> {
    let finished = session.finish();
    match result {
        Ok(value) => {
            finished?;
            Ok(value)
        }
        Err(failure) => {
            if let Err(finish_failure) = finished
                && !matches!(failure, CliFailure::Interrupted)
            {
                return Err(finish_failure);
            }
            Err(failure)
        }
    }
}
