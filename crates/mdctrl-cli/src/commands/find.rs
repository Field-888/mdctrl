//! `find` command.

use std::io::Write;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Instant;

use mdctrl_protocol::PageRequest;
use mdctrl_protocol::Primitive;
use mdctrl_protocol::domain::index::IndexStatusPrimitive;
use mdctrl_protocol::domain::search::{SearchFindPrimitive, SearchFindReply, SearchFindRequest};
use mdctrl_server::{ServerOptions, StartupMode};

use crate::app::{ServerSession, cli_hello};
use crate::cli::{FindArgs, GlobalOptions};
use crate::commands::finish_session;
use crate::error::CliFailure;
use crate::output::{CliEnvelope, human, write_envelope};
use crate::path;
use crate::wait::{self, CommandSession, Notice, WaitOutcome, WaitPolicy};
use crate::{CliIo, output};

/// Executes `find`.
pub(crate) fn run(
    global: &GlobalOptions,
    io: &mut CliIo,
    args: &FindArgs,
) -> Result<(), CliFailure> {
    if io.interrupt.load(Ordering::Relaxed) {
        return Err(CliFailure::Interrupted);
    }
    if global.verbose {
        let _ = writeln!(
            io.err,
            "verbose: find pattern_bytes={} limit={}",
            args.pattern.len(),
            args.limit
        );
    }
    let prefix = match args.path.as_deref() {
        Some(raw) => path::normalize_prefix(raw)?,
        None => None,
    };
    let policy = WaitPolicy::default();
    let deadline = Instant::now() + policy.command_timeout;
    let options = ServerOptions {
        root_hint: global.workspace.clone(),
        cwd: io.cwd.clone(),
        mode: StartupMode::Full,
    };
    let hello = cli_hello(vec![
        SearchFindPrimitive::descriptor().id.clone(),
        IndexStatusPrimitive::descriptor().id.clone(),
    ]);
    let mut session = ServerSession::start(options, hello)?;
    let interrupt = io.interrupt.clone();
    let result = {
        let mut notice = |notice: Notice| write_notice(&mut *io.err, notice, global.quiet);
        run_with_session(
            &mut session,
            args,
            prefix,
            deadline,
            &policy,
            &interrupt,
            &mut notice,
        )
    };
    let outcome = finish_session(session, result)?;
    write_outcome(global, io, outcome)
}

fn run_with_session<S: CommandSession>(
    session: &mut S,
    args: &FindArgs,
    prefix: Option<String>,
    deadline: Instant,
    policy: &WaitPolicy,
    interrupt: &AtomicBool,
    notice: &mut dyn FnMut(Notice),
) -> Result<WaitOutcome<SearchFindReply>, CliFailure> {
    wait::require_limit(args.limit, session.max_results())?;
    let request = build_request(args, prefix);
    wait::execute_index_query::<S, SearchFindPrimitive>(
        session, request, deadline, policy, interrupt, notice,
    )
}

fn build_request(args: &FindArgs, prefix: Option<String>) -> SearchFindRequest {
    SearchFindRequest {
        pattern: args.pattern.clone(),
        path: prefix,
        page: PageRequest {
            offset: 0,
            limit: args.limit,
        },
    }
}

fn write_notice(err: &mut dyn Write, notice: Notice, quiet: bool) {
    if quiet {
        return;
    }
    match notice {
        Notice::BuildingIndex => {
            let _ = writeln!(err, "index is being built; waiting for results...");
            let _ = err.flush();
        }
    }
}

fn write_outcome(
    global: &GlobalOptions,
    io: &mut CliIo,
    outcome: WaitOutcome<SearchFindReply>,
) -> Result<(), CliFailure> {
    if global.json {
        let envelope = CliEnvelope::success("find", &outcome.data, outcome.warnings.clone());
        write_envelope(&mut *io.out, &envelope).map_err(CliFailure::Io)?;
    } else {
        human::write_find(&mut *io.out, &outcome.data).map_err(CliFailure::Io)?;
        output::error::write_warnings(&mut *io.err, &outcome.warnings, global.quiet)
            .map_err(CliFailure::Io)?;
    }
    if global.verbose
        && let Some(error) = &outcome.later_error
    {
        output::error::write_later_error(&mut *io.err, error).map_err(CliFailure::Io)?;
    }
    if !outcome.latest && !global.quiet {
        let _ = writeln!(
            io.err,
            "hint: index is still updating; results may be stale; run `mdctrl open <path>` and keep it open until the index panel is ready"
        );
        let _ = io.err.flush();
    }
    io.out.flush().map_err(CliFailure::Io)
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use mdctrl_protocol::IndexVersion;
    use mdctrl_server::ClientError;

    use super::*;
    use crate::wait::IndexedReply;

    struct LimitSession {
        max_results: u32,
        queried: bool,
    }

    impl CommandSession for LimitSession {
        fn wait<P: Primitive>(
            &mut self,
            _request: P::Request,
            _deadline: Instant,
        ) -> Result<mdctrl_protocol::Reply<P::Reply>, ClientError> {
            self.queried = true;
            Err(ClientError::InvalidState("unexpected request"))
        }

        fn max_results(&self) -> u32 {
            self.max_results
        }
    }

    #[test]
    fn requests_preserve_the_normalized_prefix_and_page_limit() {
        let args = FindArgs {
            pattern: "readme".to_owned(),
            limit: 9,
            path: Some("./docs".to_owned()),
        };
        let request = build_request(&args, Some("docs".to_owned()));
        assert_eq!(request.pattern, "readme");
        assert_eq!(request.path.as_deref(), Some("docs"));
        assert_eq!(
            request.page,
            PageRequest {
                offset: 0,
                limit: 9
            }
        );
    }

    #[test]
    fn a_limit_above_the_server_limit_is_a_usage_error_without_a_request() {
        let mut session = LimitSession {
            max_results: 10,
            queried: false,
        };
        let args = FindArgs {
            pattern: "readme".to_owned(),
            limit: 11,
            path: None,
        };
        let policy = WaitPolicy::default();
        let error = run_with_session(
            &mut session,
            &args,
            None,
            Instant::now() + Duration::from_secs(1),
            &policy,
            &AtomicBool::new(false),
            &mut |_| {},
        )
        .unwrap_err();
        assert_eq!(error.exit_code(), 2);
        assert!(error.as_usage().is_some());
        assert!(!session.queried);
    }

    #[test]
    fn a_later_error_is_only_told_with_verbose() {
        let path = std::env::temp_dir().join(format!("mdctrl-later-find-{}", std::process::id()));
        for (verbose, json) in [(false, false), (true, false), (false, true), (true, true)] {
            let mut error = crate::error::local_timeout();
            error.message = "too\u{1b}[31m late".to_owned();
            let outcome = WaitOutcome {
                data: SearchFindReply {
                    hits: Vec::new(),
                    page: mdctrl_protocol::PageInfo {
                        truncated: false,
                        total: Some(0),
                    },
                    index_version: IndexVersion(3),
                },
                warnings: Vec::new(),
                latest: false,
                later_error: Some(error),
            };
            let global = GlobalOptions {
                verbose,
                json,
                ..GlobalOptions::default()
            };
            let mut io = CliIo {
                out: Box::new(std::io::sink()),
                err: Box::new(std::fs::File::create(&path).unwrap()),
                cwd: std::path::PathBuf::new(),
                env: crate::CliEnv::default(),
                interrupt: std::sync::Arc::default(),
            };
            write_outcome(&global, &mut io, outcome).unwrap();
            drop(io);
            let text = std::fs::read_to_string(&path).unwrap();
            assert!(text.contains("results may be stale"), "{text}");
            assert_eq!(text.contains("too\u{FFFD}[31m late"), verbose, "{text}");
        }
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn index_version_is_read_from_the_reply() {
        let data = SearchFindReply {
            hits: Vec::new(),
            page: mdctrl_protocol::PageInfo {
                truncated: false,
                total: None,
            },
            index_version: IndexVersion(2),
        };
        assert_eq!(data.index_version(), IndexVersion(2));
    }
}
