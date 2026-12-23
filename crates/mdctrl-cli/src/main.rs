use std::env;
use std::io;
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use mdctrl_cli::{CliEnv, CliIo};

fn main() -> ExitCode {
    let mut io = CliIo {
        out: Box::new(io::stdout()),
        err: Box::new(io::stderr()),
        // Help and version work without a current directory. Commands resolve `.` themselves and
        // report the failure.
        cwd: env::current_dir().unwrap_or_else(|_| PathBuf::from(".")),
        env: CliEnv {
            no_color: env::var_os("NO_COLOR").is_some_and(|value| !value.is_empty()),
            term: env::var_os("TERM"),
        },
        // Clients task 4 connects the flag to SIGINT and SIGTERM.
        interrupt: Arc::new(AtomicBool::new(false)),
    };
    mdctrl_cli::run(env::args_os().skip(1), &mut io)
}
