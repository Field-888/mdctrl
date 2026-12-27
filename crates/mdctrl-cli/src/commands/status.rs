//! `status` command.

use std::cmp::min;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use mdctrl_protocol::Primitive;
use mdctrl_protocol::Warning;
use mdctrl_protocol::domain::index::{IndexStatus, IndexStatusPrimitive, IndexStatusRequest};
use mdctrl_protocol::domain::workspace::{
    ScanState, WorkspaceStatus, WorkspaceStatusPrimitive, WorkspaceStatusRequest,
};
use serde::Serialize;

use crate::app::{ServerSession, cli_hello};
use crate::cli::GlobalOptions;
use crate::error::{CliFailure, internal};
use crate::output::{CliEnvelope, human, write_envelope};
use crate::{CliIo, output};

/// Command deadline from start through the last request.
const COMMAND_TIMEOUT: Duration = Duration::from_secs(30);
/// Maximum time `status` waits for the background workspace scan.
const SCAN_WAIT_TIMEOUT: Duration = Duration::from_secs(5);
/// Delay between scan status polls.
const SCAN_POLL_INTERVAL: Duration = Duration::from_millis(50);

/// JSON data of `status`.
#[derive(Debug, Serialize)]
pub(crate) struct StatusData {
    pub workspace: WorkspaceStatus,
    pub index: IndexStatus,
}

/// Executes `status`.
pub(crate) fn run(global: &GlobalOptions, io: &mut CliIo) -> Result<(), CliFailure> {
    if io.interrupt.load(Ordering::Relaxed) {
        return Err(CliFailure::Interrupted);
    }
    let deadline = Instant::now() + COMMAND_TIMEOUT;
    let options = mdctrl_server::ServerOptions {
        root_hint: global.workspace.clone(),
        cwd: io.cwd.clone(),
        mode: mdctrl_server::StartupMode::Inspect,
    };
    let hello = cli_hello(vec![
        WorkspaceStatusPrimitive::descriptor().id.clone(),
        IndexStatusPrimitive::descriptor().id.clone(),
    ]);
    let mut session = ServerSession::start(options, hello)?;
    let result = collect(&mut session, &io.interrupt, deadline);
    let finished = session.finish();
    let (data, warnings) = match result {
        Ok(value) => value,
        Err(failure) => {
            if let Err(finish_failure) = finished
                && !matches!(failure, CliFailure::Interrupted)
            {
                return Err(finish_failure);
            }
            return Err(failure);
        }
    };
    finished?;
    if global.json {
        let envelope = CliEnvelope::success("status", &data, warnings);
        write_envelope(&mut *io.out, &envelope).map_err(CliFailure::Io)
    } else {
        human::write_status(&mut *io.out, &data, global.quiet).map_err(CliFailure::Io)?;
        output::error::write_warnings(&mut *io.err, &warnings, global.quiet).map_err(CliFailure::Io)
    }
}

fn collect(
    session: &mut ServerSession,
    interrupt: &AtomicBool,
    deadline: Instant,
) -> Result<(StatusData, Vec<Warning>), CliFailure> {
    let mut warnings = Vec::new();
    check_interrupt(interrupt)?;
    let mut workspace = request::<WorkspaceStatusPrimitive>(
        session,
        WorkspaceStatusRequest {},
        deadline,
        &mut warnings,
    )?;
    let poll_until = min(Instant::now() + SCAN_WAIT_TIMEOUT, deadline);
    while workspace.scan_summary.state == ScanState::Scanning && Instant::now() < poll_until {
        check_interrupt(interrupt)?;
        let remaining = poll_until.saturating_duration_since(Instant::now());
        thread::sleep(remaining.min(SCAN_POLL_INTERVAL));
        if Instant::now() >= poll_until {
            break;
        }
        check_interrupt(interrupt)?;
        workspace = request::<WorkspaceStatusPrimitive>(
            session,
            WorkspaceStatusRequest {},
            poll_until,
            &mut warnings,
        )?;
    }
    check_interrupt(interrupt)?;
    let index =
        request::<IndexStatusPrimitive>(session, IndexStatusRequest {}, deadline, &mut warnings)?;
    Ok((StatusData { workspace, index }, warnings))
}

fn check_interrupt(interrupt: &AtomicBool) -> Result<(), CliFailure> {
    if interrupt.load(Ordering::Relaxed) {
        Err(CliFailure::Interrupted)
    } else {
        Ok(())
    }
}

fn request<P: Primitive>(
    session: &mut ServerSession,
    request: P::Request,
    deadline: Instant,
    warnings: &mut Vec<Warning>,
) -> Result<P::Reply, CliFailure> {
    let reply = session
        .wait::<P>(request, deadline)
        .map_err(|error| CliFailure::from_client(error, warnings.clone()))?;
    warnings.extend_from_slice(reply.warnings());
    if let Some(error) = reply.error() {
        return Err(CliFailure::from_error_with_warnings(
            error.clone(),
            warnings.clone(),
        ));
    }
    reply.into_data().ok_or_else(|| {
        CliFailure::from_error_with_warnings(internal("reply has no data"), warnings.clone())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn timeout_constants_match_the_cli_design() {
        assert_eq!(COMMAND_TIMEOUT, Duration::from_secs(30));
        assert_eq!(SCAN_WAIT_TIMEOUT, Duration::from_secs(5));
        assert_eq!(SCAN_POLL_INTERVAL, Duration::from_millis(50));
    }

    #[test]
    fn an_already_interrupted_command_does_not_start() {
        let interrupt = AtomicBool::new(true);
        let error = check_interrupt(&interrupt).unwrap_err();
        assert!(matches!(error, CliFailure::Interrupted));
        assert_eq!(error.exit_code(), 130);
    }
}
