//! Command-line client for mdctrl.

#![forbid(unsafe_code)]

mod app;
mod client;
mod error;
mod signal;
mod tui_backend;

pub use signal::install_signals;

use std::ffi::OsString;
use std::io::{self, Write};
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;

/// Everything a command may use from its process. Tests pass their own values.
pub struct CliIo {
    /// Standard output.
    pub out: Box<dyn Write>,
    /// Standard error.
    pub err: Box<dyn Write>,
    /// Start point of the workspace search.
    pub cwd: PathBuf,
    /// Relevant environment variables.
    pub env: CliEnv,
    /// Set when the process should stop.
    pub interrupt: Arc<AtomicBool>,
}

/// Environment variables that commands read.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct CliEnv {
    /// `NO_COLOR` is set to a non-empty value.
    pub no_color: bool,
    /// Value of `TERM`.
    pub term: Option<OsString>,
}

/// Runs the command line. `args` does not include the program name.
///
/// Workspace commands are not available yet and are reported as unknown arguments. Clients tasks 4
/// and 8 add them.
pub fn run(args: impl IntoIterator<Item = OsString>, io: &mut CliIo) -> ExitCode {
    let argument = args.into_iter().next();
    let (written, code) = match argument.as_ref().map(|argument| argument.to_str()) {
        Some(Some("--version" | "-V")) => (print_version(&mut io.out), ExitCode::SUCCESS),
        Some(Some("--help" | "-h")) | None => (print_help(&mut io.out), ExitCode::SUCCESS),
        Some(_) => {
            let argument = argument.unwrap_or_default();
            let written = writeln!(io.err, "unknown argument: {}", argument.display())
                .and_then(|()| print_help(&mut io.out));
            (written, ExitCode::FAILURE)
        }
    };
    match written.and_then(|()| io.out.flush()) {
        // The reader closed the pipe. That is not a failure of the command.
        Err(error) if error.kind() != io::ErrorKind::BrokenPipe => ExitCode::FAILURE,
        _ => code,
    }
}

fn print_version(out: &mut dyn Write) -> io::Result<()> {
    writeln!(out, "mdctrl {}", env!("CARGO_PKG_VERSION"))
}

fn print_help(out: &mut dyn Write) -> io::Result<()> {
    print_version(out)?;
    writeln!(out, "Usage: mdctrl [--version] [--help]")
}
