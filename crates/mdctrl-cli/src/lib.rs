//! Command-line client for mdctrl.

#![forbid(unsafe_code)]

mod app;
mod cli;
mod client;
mod commands;
mod error;
mod output;
mod path;
mod signal;
mod tui_backend;
mod wait;

pub use signal::install_signals;

use std::ffi::OsString;
use std::io::{self, Write};
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use cli::{Command, GlobalOptions};
use error::{CliFailure, internal};
use output::CliEnvelope;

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
pub fn run(args: impl IntoIterator<Item = OsString>, io: &mut CliIo) -> ExitCode {
    let parsed = match cli::parse(args) {
        Ok(parsed) => parsed,
        Err(error) => {
            let failure = CliFailure::Usage(error);
            if let Some(usage) = failure.as_usage() {
                let _ = output::error::write_usage(&mut *io.err, usage);
                let _ = io.err.flush();
            }
            return ExitCode::from(failure.exit_code());
        }
    };
    let command_name = parsed.command.name();
    let json_mode = parsed.global.json;
    let quiet = parsed.global.quiet;
    let result = execute_command(parsed.command, parsed.global, io)
        .and_then(|()| io.out.flush().map_err(CliFailure::Io));
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(CliFailure::Io(error)) if error.kind() == io::ErrorKind::BrokenPipe => {
            ExitCode::SUCCESS
        }
        Err(failure) => {
            write_failure(&failure, command_name, json_mode, quiet, io);
            ExitCode::from(failure.exit_code())
        }
    }
}

fn execute_command(
    command: Command,
    global: GlobalOptions,
    io: &mut CliIo,
) -> Result<(), CliFailure> {
    if global.verbose {
        let _ = writeln!(
            io.err,
            "verbose: json={} no_color={} quiet={} workspace_explicit={}",
            global.json,
            global.no_color,
            global.quiet,
            global.workspace.is_some()
        );
    }
    match command {
        Command::Help(name) => write!(io.out, "{}", cli::help_text(name)).map_err(CliFailure::Io),
        Command::Version => {
            writeln!(io.out, "mdctrl {}", env!("CARGO_PKG_VERSION")).map_err(CliFailure::Io)
        }
        Command::Init => commands::init::run(&global, io),
        Command::Status => commands::status::run(&global, io),
        Command::Open(args) => {
            let _ = path::document_path(&args.path)?;
            if global.verbose {
                let _ = writeln!(io.err, "verbose: open pane={:?}", args.pane);
            }
            Err(placeholder("open", 8))
        }
        Command::Search(args) => commands::search::run(&global, io, &args),
        Command::Find(args) => commands::find::run(&global, io, &args),
    }
}

fn placeholder(command: &str, task: u8) -> CliFailure {
    CliFailure::from_error(internal(format!(
        "{command} is implemented in clients task {task}"
    )))
}

fn write_failure(
    failure: &CliFailure,
    command_name: Option<&'static str>,
    json_mode: bool,
    quiet: bool,
    io: &mut CliIo,
) {
    if let Some(usage) = failure.as_usage() {
        let _ = output::error::write_usage(&mut *io.err, usage);
        let _ = io.err.flush();
        return;
    }
    if json_mode {
        if let (Some(command), Some(error)) = (command_name, failure.error_info()) {
            let envelope = CliEnvelope::<serde_json::Value>::failure(
                command,
                error,
                failure.warnings().to_vec(),
            );
            let _ = output::write_envelope(&mut *io.out, &envelope);
            let _ = io.out.flush();
        }
    } else {
        let _ = output::error::write_failure(&mut *io.err, failure, quiet);
        let _ = io.err.flush();
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::rc::Rc;

    use super::*;

    #[derive(Clone, Default)]
    struct Buffer(Rc<RefCell<Vec<u8>>>);

    impl Write for Buffer {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            self.0.borrow_mut().write(bytes)
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    impl Buffer {
        fn text(&self) -> String {
            String::from_utf8(self.0.borrow().clone()).unwrap()
        }
    }

    #[test]
    fn post_handshake_usage_errors_use_stderr_even_in_json_mode() {
        let (out, err) = (Buffer::default(), Buffer::default());
        let mut io = CliIo {
            out: Box::new(out.clone()),
            err: Box::new(err.clone()),
            cwd: PathBuf::from("."),
            env: CliEnv::default(),
            interrupt: Arc::new(AtomicBool::new(false)),
        };
        let failure = CliFailure::Usage(cli::UsageError::new(
            "--limit 51 exceeds the server limit of 50",
        ));
        write_failure(&failure, Some("search"), true, false, &mut io);
        assert!(out.text().is_empty());
        let stderr = err.text();
        assert!(stderr.starts_with("error: --limit 51 exceeds"));
        assert!(stderr.contains("Run 'mdctrl --help' for usage."));
    }
}
