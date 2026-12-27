use std::env;
use std::io::{self, Write};
use std::panic::{self, AssertUnwindSafe};
use std::path::PathBuf;
use std::process::ExitCode;

use mdctrl_cli::{CliEnv, CliIo, install_signals};

fn main() -> ExitCode {
    let interrupt = match install_signals() {
        Ok(flag) => flag,
        Err(error) => {
            let _ = writeln!(io::stderr(), "failed to install signal handlers: {error}");
            return ExitCode::from(1);
        }
    };
    panic::set_hook(Box::new(|_| {
        let _ = writeln!(io::stderr(), "error[internal]: unexpected internal failure");
    }));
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
        interrupt,
    };
    match panic::catch_unwind(AssertUnwindSafe(|| {
        mdctrl_cli::run(env::args_os().skip(1), &mut io)
    })) {
        Ok(code) => code,
        Err(_) => ExitCode::from(1),
    }
}
