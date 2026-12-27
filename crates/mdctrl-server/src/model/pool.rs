//! Threads that parse documents.

use std::sync::Arc;

use mdctrl_core::{DocumentMetadata, ErrorReport};
use mdctrl_protocol::{DocumentFingerprint, DocumentPath};
use mdctrl_render::{DocModel, ParseError, RenderError, build_doc_model, parse};

use super::limits::parse_options;
use crate::assembly::{Priority, PriorityPool, Threads, report_end};
use crate::dispatch::{CommandBody, WorkerInbox};
use crate::logging::Log;
use crate::workspace::SourceBytes;

/// Turns the text of a document into its model. Replaced in tests.
pub(crate) type Parse = Arc<dyn Fn(Arc<str>) -> Result<DocModel, RenderError> + Send + Sync>;

/// Why a readable document has no model.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum ParseFailure {
    /// Too many nodes, or nested too deeply.
    Limit,
    /// Defect of the parser.
    Internal,
}

/// Everything that a content supplies. Model and metadata always belong together.
#[derive(Clone, Debug)]
pub(crate) struct ParsedDocument {
    pub fingerprint: DocumentFingerprint,
    pub model: Result<Arc<DocModel>, ParseFailure>,
    /// Empty when parsing failed.
    pub metadata: DocumentMetadata,
}

impl ParsedDocument {
    pub(crate) fn new(
        fingerprint: DocumentFingerprint,
        model: Result<Arc<DocModel>, ParseFailure>,
    ) -> Self {
        let metadata = model.as_ref().map(|model| DocumentMetadata {
            title: model.metadata.title.clone(),
            tags: model.metadata.tags.clone(),
            lifecycle: model.metadata.lifecycle.clone(),
            frontmatter: model.metadata.frontmatter.clone(),
        });
        Self {
            fingerprint,
            metadata: metadata.unwrap_or_default(),
            model,
        }
    }
}

/// Order to parse one content of a document.
pub(crate) struct ParseJob {
    pub path: DocumentPath,
    pub run_id: u64,
    pub source: SourceBytes,
}

/// Result of a [`ParseJob`].
pub(crate) struct ParseDone {
    pub path: DocumentPath,
    pub run_id: u64,
    pub parsed: ParsedDocument,
}

impl CommandBody for ParseDone {
    const NAME: &'static str = "workspace.parse_done";
}

impl ParseJob {
    /// Parses and reports the end exactly once, also when the parser panics.
    pub(super) fn run(self, parse: &Parse, inbox: &WorkerInbox, log: &Log) {
        let done = |model| ParseDone {
            path: self.path.clone(),
            run_id: self.run_id,
            parsed: ParsedDocument::new(self.source.fingerprint.clone(), model),
        };
        let work = || {
            let model = parse(Arc::clone(&self.source.text)).map_err(|error| {
                let failure = classify(&error);
                if failure == ParseFailure::Internal {
                    let log = log.for_path(&self.path);
                    log.error(&format!("cannot parse {}: {error}", self.path));
                }
                failure
            });
            Some(done(model.map(Arc::new)))
        };
        report_end(inbox, log, work, || done(Err(ParseFailure::Internal)));
    }
}

/// Parses with the limits of the server.
pub(crate) fn parse_document(text: Arc<str>) -> Result<DocModel, RenderError> {
    let output = parse(text, &parse_options())?;
    Ok(build_doc_model(output)?)
}

fn classify(error: &RenderError) -> ParseFailure {
    match error {
        RenderError::Parse(
            ParseError::InputTooLarge { .. }
            | ParseError::NodeLimitExceeded { .. }
            | ParseError::DepthLimitExceeded { .. },
        ) => ParseFailure::Limit,
        _ => ParseFailure::Internal,
    }
}

pub(crate) struct ParsePool(PriorityPool<ParseJob>);

impl ParsePool {
    /// With more than one thread, one is always free for documents that a request waits for.
    pub(crate) fn start(
        threads: &Threads,
        count: usize,
        inbox: &WorkerInbox,
        log: &Log,
        parse: &Parse,
    ) -> Result<Self, ErrorReport> {
        let (log, parse) = (log.clone(), Arc::clone(parse));
        let work = move |job: ParseJob, inbox: &WorkerInbox| job.run(&parse, inbox, &log);
        let max_background = count.saturating_sub(1).max(1);
        let pool = PriorityPool::start(threads, "mdctrl-parse", count, max_background, inbox, work);
        Ok(Self(pool?))
    }

    pub(crate) fn submit(&self, job: ParseJob, priority: Priority) {
        self.0.submit(job, priority);
    }

    pub(crate) fn promote(&self, path: &DocumentPath) {
        self.0.promote(|job| job.path == *path);
    }

    /// Removes a job that no thread has started. Returns whether there was one.
    pub(crate) fn cancel_queued(&self, path: &DocumentPath, run_id: u64) -> bool {
        self.0
            .cancel(|job| job.run_id == run_id && job.path == *path)
    }

    /// Next job of a pool without threads.
    #[cfg(test)]
    pub(crate) fn take(&self) -> Option<ParseJob> {
        self.0.take()
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;
    use std::sync::mpsc::{Receiver, channel};
    use std::time::Duration;

    use super::*;
    use crate::assembly::StartupMode;
    use crate::dispatch::testing::TestCore;
    use crate::dispatch::{CoreMessage, WorkerMessage};
    use crate::workspace::testing::source;

    const LIMIT: Duration = Duration::from_secs(20);

    struct Bench {
        pool: ParsePool,
        inbox: Receiver<CoreMessage>,
        /// Sources whose parsing has started.
        started: Receiver<String>,
        go_on: std::sync::mpsc::Sender<()>,
        log: Arc<Mutex<Vec<String>>>,
    }

    /// Pool whose parser waits for a permission, and panics on request.
    fn bench(count: usize) -> Bench {
        let TestCore { core, inbox } = TestCore::new(StartupMode::Full, 1024);
        let (sender, started) = channel();
        let (go_on, permission) = channel::<()>();
        let (sender, permission) = (Mutex::new(sender), Mutex::new(permission));
        let parse: Parse = Arc::new(move |text| {
            sender.lock().unwrap().send(text.to_string()).unwrap();
            permission.lock().unwrap().recv_timeout(LIMIT).unwrap();
            assert_ne!(&*text, "panic");
            parse_document(text)
        });
        let (sink, log) = Log::recording();
        let threads = Threads::default();
        let pool = ParsePool::start(&threads, count, &core.worker_inbox(), &sink, &parse);
        Bench {
            pool: pool.unwrap(),
            inbox,
            started,
            go_on,
            log,
        }
    }

    impl Bench {
        fn submit(&self, run_id: u64, text: &str, priority: Priority) {
            let path = DocumentPath::new(format!("{run_id}.md")).unwrap();
            let source = source(text);
            let job = ParseJob {
                path,
                run_id,
                source,
            };
            self.pool.submit(job, priority);
        }

        fn next_start(&self) -> String {
            self.started.recv_timeout(LIMIT).unwrap()
        }

        /// Name of the next command that a thread sent.
        fn next_report(&self) -> &'static str {
            match self.inbox.recv_timeout(LIMIT).unwrap() {
                CoreMessage::Worker(WorkerMessage::Command(command)) => command.name(),
                _ => panic!("expected a result"),
            }
        }
    }

    /// D-16.
    #[test]
    fn a_requested_document_is_next_on_a_free_thread() {
        for count in [1, 2, 4] {
            let bench = bench(count);
            for number in 0..100 {
                bench.submit(
                    number,
                    &format!("background {number}"),
                    Priority::Background,
                );
            }
            // With several threads one stays free.
            let busy = count.saturating_sub(1).max(1);
            for _ in 0..busy {
                assert!(bench.next_start().starts_with("background"));
            }
            assert!(
                bench
                    .started
                    .recv_timeout(Duration::from_millis(50))
                    .is_err()
            );

            bench.submit(200, "requested", Priority::Interactive);
            bench.pool.promote(&DocumentPath::new("99.md").unwrap());
            if count == 1 {
                bench.go_on.send(()).unwrap();
            }
            assert_eq!(bench.next_start(), "requested");
            bench.go_on.send(()).unwrap();
            // Either the thread of the request or a background thread is done.
            assert_eq!(bench.next_report(), ParseDone::NAME);
            let next = bench.next_start();
            if count == 1 {
                assert_eq!(next, "background 99");
            }
            for _ in 0..200 {
                let _ = bench.go_on.send(());
            }
        }
    }

    #[test]
    fn a_job_can_be_taken_back_until_it_starts() {
        let bench = bench(1);
        bench.submit(1, "one", Priority::Background);
        assert_eq!(bench.next_start(), "one");
        bench.submit(2, "two", Priority::Background);
        bench.submit(3, "three", Priority::Interactive);
        let path = |name| DocumentPath::new(name).unwrap();
        assert!(!bench.pool.cancel_queued(&path("1.md"), 1));
        assert!(!bench.pool.cancel_queued(&path("2.md"), 7));
        assert!(bench.pool.cancel_queued(&path("2.md"), 2));
        assert!(bench.pool.cancel_queued(&path("3.md"), 3));
        bench.submit(4, "four", Priority::Background);
        bench.go_on.send(()).unwrap();
        assert_eq!(bench.next_start(), "four");
        bench.go_on.send(()).unwrap();
    }

    /// D-15: the threads.
    #[test]
    fn a_panic_ends_only_the_job() {
        let bench = bench(1);
        for (run_id, text) in [(1, "panic"), (2, "panic"), (3, "text")] {
            bench.submit(run_id, text, Priority::Background);
            bench.go_on.send(()).unwrap();
        }
        for _ in 0..3 {
            assert_eq!(bench.next_report(), ParseDone::NAME);
        }
        let log = bench.log.lock().unwrap();
        assert_eq!(log.len(), 2, "{log:?}");
        assert!(log.iter().all(|line| line.contains("panicked")));
    }

    /// D-14: what the limits do to a content.
    #[test]
    fn limits_are_fatal_or_lead_to_diagnostics() {
        let failure = |text: &str| classify(&parse_document(text.into()).unwrap_err());
        let nested = |depth: usize| format!("{} text", ">".repeat(depth));
        assert_eq!(failure(&nested(129)), ParseFailure::Limit);
        assert_eq!(failure(&nested(100_000)), ParseFailure::Limit);

        let codes = |text: &str| -> Vec<_> {
            let model = parse_document(text.into()).unwrap();
            let diagnostics = model.diagnostics.iter();
            diagnostics.map(|found| found.code.clone()).collect()
        };
        assert_eq!(codes(&nested(100)), ["parse.deep_nesting"]);
        let line = format!("```\n{}\n```\n", "x".repeat(70 * 1024));
        assert_eq!(codes(&line), ["parse.line_too_long"]);
        let unclosed = "---\ntitle: T\n\n# Heading\n";
        assert_eq!(codes(unclosed), ["parse.invalid_frontmatter"]);
        let large = format!("---\ntitle: {}\n---\n# Heading\n", "x".repeat(65 * 1024));
        let model = parse_document(large.as_str().into()).unwrap();
        assert!(model.metadata.frontmatter.is_empty() && !model.diagnostics.is_empty());
        let block = format!("```\n{}```\n", "line\n".repeat(2000));
        let cells = "| c ".repeat(60);
        let table = format!("{cells}|\n{}|\n{cells}|\n", "|---".repeat(60));
        assert!(codes(&block).is_empty() && codes(&table).is_empty());
    }
}
