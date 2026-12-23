//! Help, version and argument errors of the binary and of the injectable entry point.

use std::cell::RefCell;
use std::ffi::OsString;
use std::io::{self, Write};
use std::path::PathBuf;
use std::process::{Command, ExitCode};
use std::rc::Rc;

use mdctrl_cli::{CliEnv, CliIo, run};

const VERSION: &str = concat!("mdctrl ", env!("CARGO_PKG_VERSION"), "\n");
const HELP: &str = concat!(
    "mdctrl ",
    env!("CARGO_PKG_VERSION"),
    "\nUsage: mdctrl [--version] [--help]\n"
);

/// Arguments, standard output, standard error and success.
type Case = (&'static [&'static str], &'static str, &'static str, bool);

const CASES: &[Case] = &[
    (&[], HELP, "", true),
    (&["--help"], HELP, "", true),
    (&["-h"], HELP, "", true),
    (&["--version"], VERSION, "", true),
    (&["-V"], VERSION, "", true),
    (&["--bogus"], HELP, "unknown argument: --bogus\n", false),
    // Commands must not look available before they are.
    (&["init"], HELP, "unknown argument: init\n", false),
    (&["open", "a.md"], HELP, "unknown argument: open\n", false),
    (
        &["search", "全文"],
        HELP,
        "unknown argument: search\n",
        false,
    ),
    (&["find", "a"], HELP, "unknown argument: find\n", false),
    (&["status"], HELP, "unknown argument: status\n", false),
];

#[derive(Clone, Default)]
struct Buffer(Rc<RefCell<Vec<u8>>>);

impl Buffer {
    fn text(&self) -> String {
        String::from_utf8(self.0.borrow().clone()).unwrap()
    }
}

impl Write for Buffer {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.0.borrow_mut().write(bytes)
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

struct Failing(io::ErrorKind);

impl Write for Failing {
    fn write(&mut self, _bytes: &[u8]) -> io::Result<usize> {
        Err(self.0.into())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

fn cli_io(out: impl Write + 'static, err: impl Write + 'static) -> CliIo {
    CliIo {
        out: Box::new(out),
        err: Box::new(err),
        cwd: PathBuf::from("."),
        env: CliEnv::default(),
        interrupt: Default::default(),
    }
}

#[test]
fn the_binary_keeps_its_output_and_exit_codes() {
    for (args, out, err, success) in CASES {
        let output = Command::new(env!("CARGO_BIN_EXE_mdctrl"))
            .args(*args)
            .output()
            .unwrap();
        assert_eq!(String::from_utf8(output.stdout).unwrap(), *out, "{args:?}");
        assert_eq!(String::from_utf8(output.stderr).unwrap(), *err, "{args:?}");
        assert_eq!(output.status.code(), Some(i32::from(!success)), "{args:?}");
    }
}

#[test]
fn the_entry_point_uses_only_the_given_streams() {
    for (args, out, err, success) in CASES {
        let (stdout, stderr) = (Buffer::default(), Buffer::default());
        let code = run(
            args.iter().map(OsString::from),
            &mut cli_io(stdout.clone(), stderr.clone()),
        );
        assert_eq!(
            (stdout.text().as_str(), stderr.text().as_str()),
            (*out, *err)
        );
        let expected = if *success {
            ExitCode::SUCCESS
        } else {
            ExitCode::FAILURE
        };
        assert_eq!(code, expected, "{args:?}");
    }
}

#[test]
fn a_closed_pipe_is_not_a_failure_but_other_write_errors_are() {
    let version = || [OsString::from("--version")];
    let mut closed = cli_io(Failing(io::ErrorKind::BrokenPipe), Buffer::default());
    assert_eq!(run(version(), &mut closed), ExitCode::SUCCESS);
    let mut full = cli_io(Failing(io::ErrorKind::StorageFull), Buffer::default());
    assert_eq!(run(version(), &mut full), ExitCode::FAILURE);
}
