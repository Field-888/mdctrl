//! `search` command.

use std::io::Write;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Instant;

use mdctrl_protocol::PageRequest;
use mdctrl_protocol::Primitive;
use mdctrl_protocol::domain::index::IndexStatusPrimitive;
use mdctrl_protocol::domain::search::{SearchQueryPrimitive, SearchQueryReply, SearchQueryRequest};
use mdctrl_server::{ServerOptions, StartupMode};

use crate::app::{ServerSession, cli_hello};
use crate::cli::{GlobalOptions, SearchArgs};
use crate::commands::finish_session;
use crate::error::CliFailure;
use crate::output::{CliEnvelope, human, write_envelope};
use crate::path;
use crate::wait::{self, CommandSession, Notice, WaitOutcome, WaitPolicy};
use crate::{CliIo, output};

/// Executes `search`.
pub(crate) fn run(
    global: &GlobalOptions,
    io: &mut CliIo,
    args: &SearchArgs,
) -> Result<(), CliFailure> {
    if io.interrupt.load(Ordering::Relaxed) {
        return Err(CliFailure::Interrupted);
    }
    if global.verbose {
        let _ = writeln!(
            io.err,
            "verbose: search query_bytes={} limit={}",
            args.query.len(),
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
        SearchQueryPrimitive::descriptor().id.clone(),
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
    args: &SearchArgs,
    prefix: Option<String>,
    deadline: Instant,
    policy: &WaitPolicy,
    interrupt: &AtomicBool,
    notice: &mut dyn FnMut(Notice),
) -> Result<WaitOutcome<SearchQueryReply>, CliFailure> {
    wait::require_limit(args.limit, session.max_results())?;
    let request = build_request(args, prefix);
    wait::execute_index_query::<S, SearchQueryPrimitive>(
        session, request, deadline, policy, interrupt, notice,
    )
}

fn build_request(args: &SearchArgs, prefix: Option<String>) -> SearchQueryRequest {
    SearchQueryRequest {
        query: args.query.clone(),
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
    outcome: WaitOutcome<SearchQueryReply>,
) -> Result<(), CliFailure> {
    if global.json {
        let envelope = CliEnvelope::success("search", &outcome.data, outcome.warnings.clone());
        write_envelope(&mut *io.out, &envelope).map_err(CliFailure::Io)?;
    } else {
        human::write_search(&mut *io.out, &outcome.data).map_err(CliFailure::Io)?;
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

    use mdctrl_protocol::domain::index::{IndexState, IndexStatusRequest};
    use mdctrl_protocol::{IndexVersion, Reply};
    use mdctrl_server::{ClientError, InitOptions, init_workspace};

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
        let args = SearchArgs {
            query: "rust".to_owned(),
            limit: 7,
            path: Some("./docs/".to_owned()),
        };
        let request = build_request(&args, Some("docs/".to_owned()));
        assert_eq!(request.query, "rust");
        assert_eq!(request.path.as_deref(), Some("docs/"));
        assert_eq!(
            request.page,
            PageRequest {
                offset: 0,
                limit: 7
            }
        );
    }

    #[test]
    fn a_limit_above_the_server_limit_is_a_usage_error_without_a_request() {
        let mut session = LimitSession {
            max_results: 5,
            queried: false,
        };
        let args = SearchArgs {
            query: "rust".to_owned(),
            limit: 6,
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

    /// A session with a real server. Between the first result and whatever comes next, a document
    /// is added and its version of the index is committed.
    struct BarrierSession {
        inner: ServerSession,
        root: std::path::PathBuf,
        /// Version at the barrier.
        committed: Option<IndexVersion>,
        calls: Vec<String>,
    }

    impl BarrierSession {
        fn commit_another_version(&mut self) {
            let limit = Instant::now() + Duration::from_secs(20);
            let mut status = || {
                let request = IndexStatusRequest {};
                let reply = self.inner.wait::<IndexStatusPrimitive>(request, limit);
                reply.unwrap().into_data().unwrap()
            };
            let old = status().index_version;
            std::fs::write(self.root.join("b.md"), "# B\n\nneedle\n").unwrap();
            loop {
                let found = status();
                if found.index_version > old && found.state == IndexState::Ready {
                    self.committed = Some(found.index_version);
                    return;
                }
                assert!(Instant::now() < limit, "{found:?}");
                std::thread::sleep(Duration::from_millis(10));
            }
        }
    }

    impl CommandSession for BarrierSession {
        fn wait<P: Primitive>(
            &mut self,
            request: P::Request,
            deadline: Instant,
        ) -> Result<Reply<P::Reply>, ClientError> {
            let id = P::descriptor().id.to_string();
            let reply = self.inner.wait::<P>(request, deadline)?;
            if id == "search.query" && reply.is_ok() && self.committed.is_none() {
                self.commit_another_version();
            }
            self.calls.push(id);
            Ok(reply)
        }

        fn max_results(&self) -> u32 {
            self.inner.max_results()
        }
    }

    /// E-17, end to end.
    #[test]
    fn a_version_committed_after_the_result_is_in_the_output() {
        let root = std::env::temp_dir().join(format!("mdctrl-barrier-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join("a.md"), "# A\n\nneedle\n").unwrap();
        let init = InitOptions {
            root_hint: Some(root.clone()),
            cwd: root.clone(),
        };
        init_workspace(init).unwrap();
        let options = ServerOptions {
            root_hint: Some(root.clone()),
            cwd: root.clone(),
            mode: StartupMode::Full,
        };
        let required = vec![
            SearchQueryPrimitive::descriptor().id.clone(),
            IndexStatusPrimitive::descriptor().id.clone(),
        ];
        let mut session = BarrierSession {
            inner: ServerSession::start(options, cli_hello(required)).unwrap(),
            root: root.clone(),
            committed: None,
            calls: Vec::new(),
        };
        let args = SearchArgs {
            query: "needle".to_owned(),
            limit: 20,
            path: None,
        };
        let policy = WaitPolicy::default();
        let outcome = run_with_session(
            &mut session,
            &args,
            None,
            Instant::now() + policy.command_timeout,
            &policy,
            &AtomicBool::new(false),
            &mut |_| {},
        )
        .unwrap();
        session.inner.finish().unwrap();
        assert_eq!(Some(outcome.data.index_version), session.committed);
        assert!(outcome.latest);
        let mut paths: Vec<_> = outcome
            .data
            .hits
            .iter()
            .map(|hit| hit.path.as_str())
            .collect();
        paths.sort_unstable();
        assert_eq!(paths, ["a.md", "b.md"]);
        // The first index may have had to be waited for. After its result, one more query is enough.
        let ends = [
            "search.query",
            "index.status",
            "search.query",
            "index.status",
        ];
        assert!(
            session.calls.ends_with(&ends.map(str::to_owned)),
            "{:?}",
            session.calls
        );

        let [out, err] = ["out.txt", "err.txt"].map(|name| root.join(name));
        let mut io = CliIo {
            out: Box::new(std::fs::File::create(&out).unwrap()),
            err: Box::new(std::fs::File::create(&err).unwrap()),
            cwd: root.clone(),
            env: crate::CliEnv::default(),
            interrupt: std::sync::Arc::default(),
        };
        write_outcome(&GlobalOptions::default(), &mut io, outcome).unwrap();
        drop(io);
        let text = std::fs::read_to_string(out).unwrap();
        assert!(text.contains("a.md") && text.contains("b.md"), "{text}");
        assert_eq!(std::fs::read_to_string(err).unwrap(), "");
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn a_later_error_is_only_told_with_verbose() {
        let path = std::env::temp_dir().join(format!("mdctrl-later-search-{}", std::process::id()));
        for (verbose, json) in [(false, false), (true, false), (false, true), (true, true)] {
            let mut error = crate::error::local_timeout();
            error.message = "too\u{1b}[31m late".to_owned();
            let outcome = WaitOutcome {
                data: SearchQueryReply {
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
        let data = SearchQueryReply {
            hits: Vec::new(),
            page: mdctrl_protocol::PageInfo {
                truncated: false,
                total: Some(0),
            },
            index_version: IndexVersion(3),
        };
        assert_eq!(data.index_version(), IndexVersion(3));
    }
}
