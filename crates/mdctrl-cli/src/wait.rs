//! Command deadlines, index waiting, and query settling for read-only commands.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use mdctrl_protocol::domain::index::{self, IndexState, IndexStatusPrimitive, IndexStatusRequest};
use mdctrl_protocol::domain::search::{SearchFindReply, SearchQueryReply};
use mdctrl_protocol::{ErrorInfo, IndexVersion, Primitive, Reply, Value, Warning};
use mdctrl_server::ClientError;

use crate::app::ServerSession;
use crate::cli::UsageError;
use crate::error::{CliFailure, internal, local_timeout};

/// Command deadline from start through the last request.
pub(crate) const COMMAND_TIMEOUT: Duration = Duration::from_secs(30);
/// Margin that is kept for closing the session and outputting the result.
pub(crate) const MIN_REMAINING: Duration = Duration::from_millis(500);
/// Maximum time spent confirming that a successful result is current.
pub(crate) const SETTLE_WINDOW: Duration = Duration::from_secs(2);
/// How long a wait may run before the building notice is shown once.
pub(crate) const BUILDING_NOTICE_AFTER: Duration = Duration::from_secs(1);
/// Maximum number of requeries while the index version keeps changing.
const MAX_SETTLE_REQUERIES: u32 = 5;
/// Polling backoff for index waits.
const INDEX_BACKOFF: [Duration; 4] = [
    Duration::from_millis(100),
    Duration::from_millis(200),
    Duration::from_millis(400),
    Duration::from_millis(500),
];

/// A session that can wait for one typed reply.
pub(crate) trait CommandSession {
    /// Sends a request and waits until `deadline`.
    fn wait<P: Primitive>(
        &mut self,
        request: P::Request,
        deadline: Instant,
    ) -> Result<Reply<P::Reply>, ClientError>;

    /// Largest number of results the server allows in one page.
    fn max_results(&self) -> u32;
}

impl CommandSession for ServerSession {
    fn wait<P: Primitive>(
        &mut self,
        request: P::Request,
        deadline: Instant,
    ) -> Result<Reply<P::Reply>, ClientError> {
        ServerSession::wait::<P>(self, request, deadline)
    }

    fn max_results(&self) -> u32 {
        ServerSession::max_results(self)
    }
}

/// Timing values for an indexed query. Tests replace these with short values.
#[derive(Clone, Debug)]
pub(crate) struct WaitPolicy {
    /// Total command deadline from the moment execution starts.
    pub command_timeout: Duration,
    /// Time spent confirming a successful result.
    pub settle_window: Duration,
    /// Margin kept for closing the session.
    pub min_remaining: Duration,
    /// Wait before the one-time building notice.
    pub building_notice_after: Duration,
    /// Backoff sequence for index polling.
    pub backoff: Vec<Duration>,
}

impl Default for WaitPolicy {
    fn default() -> Self {
        Self {
            command_timeout: COMMAND_TIMEOUT,
            settle_window: SETTLE_WINDOW,
            min_remaining: MIN_REMAINING,
            building_notice_after: BUILDING_NOTICE_AFTER,
            backoff: INDEX_BACKOFF.to_vec(),
        }
    }
}

impl WaitPolicy {
    fn backoff(&self, index: usize) -> Duration {
        self.backoff
            .get(index)
            .or_else(|| self.backoff.last())
            .copied()
            .unwrap_or(Duration::ZERO)
    }
}

/// Non-error progress emitted while a query waits for the index.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Notice {
    /// The wait exceeded the configured threshold and the index is still being built.
    BuildingIndex,
}

/// Successful indexed reply needed by the polling loop.
pub(crate) trait IndexedReply {
    /// Version reported by the successful reply.
    fn index_version(&self) -> IndexVersion;
}

impl IndexedReply for SearchQueryReply {
    fn index_version(&self) -> IndexVersion {
        self.index_version
    }
}

impl IndexedReply for SearchFindReply {
    fn index_version(&self) -> IndexVersion {
        self.index_version
    }
}

/// Result of waiting for and settling an indexed query.
#[derive(Clone, Debug)]
pub(crate) struct WaitOutcome<T> {
    /// Last successful reply.
    pub data: T,
    /// Warnings collected from replies.
    pub warnings: Vec<Warning>,
    /// Whether the result matches a ready index version.
    pub latest: bool,
    /// Why the check for a newer result ended early. The result still counts.
    pub later_error: Option<ErrorInfo>,
}

/// Rejects a page limit above the negotiated server limit.
pub(crate) fn require_limit(limit: u32, max_results: u32) -> Result<(), CliFailure> {
    if limit > max_results {
        return Err(CliFailure::Usage(UsageError::new(format!(
            "--limit {limit} exceeds the server limit of {max_results}"
        ))));
    }
    Ok(())
}

/// Runs an indexed query with waiting and settle logic.
pub(crate) fn execute_index_query<S, P>(
    session: &mut S,
    request: P::Request,
    deadline: Instant,
    policy: &WaitPolicy,
    interrupt: &AtomicBool,
    notice: &mut dyn FnMut(Notice),
) -> Result<WaitOutcome<P::Reply>, CliFailure>
where
    S: CommandSession + ?Sized,
    P: Primitive,
    P::Request: Clone,
    P::Reply: IndexedReply,
{
    if deadline.saturating_duration_since(Instant::now()) <= policy.min_remaining {
        return Err(CliFailure::from_error(local_timeout()));
    }
    check_interrupt(interrupt)?;

    let mut warnings = Vec::new();
    let mut last_status_error = None;
    let reply = session
        .wait::<P>(request.clone(), deadline)
        .map_err(|error| CliFailure::from_client(error, warnings.clone()))?;
    check_interrupt(interrupt)?;
    let (mut best, mut current_error, reply_warnings) = split_reply(reply);
    merge_warnings(&mut warnings, &reply_warnings);
    if let Some(error) = &current_error
        && !is_index_unavailable(error)
    {
        return Err(CliFailure::from_error_with_warnings(
            current_error
                .take()
                .unwrap_or_else(|| internal("reply failed")),
            warnings,
        ));
    }
    if best.is_none() && current_error.is_none() {
        return Err(CliFailure::from_error_with_warnings(
            internal("reply has no data"),
            warnings,
        ));
    }

    if best.is_none() {
        let mut timeout_exhausted = false;
        let mut backoff_index = 0usize;
        let wait_start = Instant::now();
        let mut notice_sent = false;
        loop {
            check_interrupt(interrupt)?;
            let Some(error) = current_error.as_ref() else {
                break;
            };
            if !is_index_unavailable(error) {
                break;
            }
            if deadline.saturating_duration_since(Instant::now()) <= policy.min_remaining {
                timeout_exhausted = true;
                break;
            }
            maybe_send_building_notice(notice, &mut notice_sent, wait_start, policy);
            let status_reply = session
                .wait::<IndexStatusPrimitive>(IndexStatusRequest {}, deadline)
                .map_err(|error| CliFailure::from_client(error, warnings.clone()))?;
            check_interrupt(interrupt)?;
            let (status, status_error, status_warnings) = split_reply(status_reply);
            merge_warnings(&mut warnings, &status_warnings);
            if let Some(error) = status_error {
                return Err(CliFailure::from_error_with_warnings(error, warnings));
            }
            let Some(status) = status else {
                return Err(CliFailure::from_error_with_warnings(
                    internal("reply has no data"),
                    warnings,
                ));
            };
            if status.last_error.is_some() {
                last_status_error = status.last_error.clone();
            }
            let retry_now = matches!(status.state, IndexState::Ready | IndexState::Stale)
                || status.task.is_none();
            if retry_now {
                if deadline.saturating_duration_since(Instant::now()) <= policy.min_remaining {
                    timeout_exhausted = true;
                    break;
                }
                check_interrupt(interrupt)?;
                let next_reply = session
                    .wait::<P>(request.clone(), deadline)
                    .map_err(|error| CliFailure::from_client(error, warnings.clone()))?;
                check_interrupt(interrupt)?;
                let (next_best, next_error, next_warnings) = split_reply(next_reply);
                merge_warnings(&mut warnings, &next_warnings);
                if let Some(data) = next_best {
                    best = Some(data);
                    break;
                }
                if let Some(error) = next_error {
                    if is_index_unavailable(&error) {
                        current_error = Some(error);
                        if status.task.is_none() {
                            break;
                        }
                    } else {
                        return Err(CliFailure::from_error_with_warnings(error, warnings));
                    }
                } else {
                    return Err(CliFailure::from_error_with_warnings(
                        internal("reply has no data"),
                        warnings,
                    ));
                }
            }
            let budget = deadline
                .saturating_duration_since(Instant::now())
                .saturating_sub(policy.min_remaining);
            if budget.is_zero() {
                timeout_exhausted = true;
                break;
            }
            let delay = policy.backoff(backoff_index).min(budget);
            backoff_index = backoff_index.saturating_add(1);
            sleep_interruptible(delay, interrupt)?;
            maybe_send_building_notice(notice, &mut notice_sent, wait_start, policy);
        }
        if best.is_none() {
            if timeout_exhausted {
                maybe_send_building_notice(notice, &mut notice_sent, wait_start, policy);
            }
            if let Some(mut error) = current_error {
                attach_last_error(&mut error, last_status_error.as_ref());
                if timeout_exhausted {
                    ensure_timeout_hint(&mut error);
                }
                return Err(CliFailure::from_error_with_warnings(error, warnings));
            }
            return Err(CliFailure::from_error_with_warnings(
                internal("index query ended without a result"),
                warnings,
            ));
        }
    }

    let mut best = best.ok_or_else(|| {
        CliFailure::from_error_with_warnings(
            internal("index query ended without a result"),
            warnings.clone(),
        )
    })?;
    let mut latest = false;
    let mut later_error = None;
    let until = (Instant::now() + policy.settle_window).min(deadline);
    let mut requeries = 0u32;
    let mut backoff_index = 0usize;
    loop {
        if Instant::now() >= until {
            break;
        }
        check_interrupt(interrupt)?;
        let status_reply = match session.wait::<IndexStatusPrimitive>(IndexStatusRequest {}, until)
        {
            Ok(reply) => reply,
            Err(error) => {
                later_error = CliFailure::from_client(error, Vec::new()).error_info();
                break;
            }
        };
        check_interrupt(interrupt)?;
        let (status, status_error, status_warnings) = split_reply(status_reply);
        if status_error.is_some() {
            later_error = status_error;
            break;
        }
        let Some(status) = status else {
            break;
        };
        if Instant::now() >= until {
            break;
        }
        merge_warnings(&mut warnings, &status_warnings);
        if status.index_version == best.index_version() {
            match status.state {
                IndexState::Ready => {
                    latest = true;
                    break;
                }
                IndexState::Error => break,
                IndexState::Missing | IndexState::Stale => {}
            }
        } else {
            if requeries >= MAX_SETTLE_REQUERIES || Instant::now() >= until {
                break;
            }
            requeries = requeries.saturating_add(1);
            let next_reply = match session.wait::<P>(request.clone(), until) {
                Ok(reply) => reply,
                Err(error) => {
                    later_error = CliFailure::from_client(error, Vec::new()).error_info();
                    break;
                }
            };
            check_interrupt(interrupt)?;
            let (next_best, next_error, next_warnings) = split_reply(next_reply);
            if let Some(data) = next_best {
                best = data;
                merge_warnings(&mut warnings, &next_warnings);
                continue;
            }
            later_error = next_error;
            break;
        }
        let budget = until.saturating_duration_since(Instant::now());
        if budget.is_zero() {
            break;
        }
        let delay = policy.backoff(backoff_index).min(budget);
        backoff_index = backoff_index.saturating_add(1);
        sleep_interruptible(delay, interrupt)?;
    }
    check_interrupt(interrupt)?;
    Ok(WaitOutcome {
        data: best,
        warnings,
        latest,
        later_error,
    })
}

fn split_reply<T>(reply: Reply<T>) -> (Option<T>, Option<ErrorInfo>, Vec<Warning>) {
    let warnings = reply.warnings().to_vec();
    let error = reply.error().cloned();
    let data = reply.into_data();
    (data, error, warnings)
}

fn is_index_unavailable(error: &ErrorInfo) -> bool {
    error.code == index::errors::UNAVAILABLE
}

fn merge_warnings(target: &mut Vec<Warning>, incoming: &[Warning]) {
    for warning in incoming {
        if !target.contains(warning) {
            target.push(warning.clone());
        }
    }
}

fn check_interrupt(interrupt: &AtomicBool) -> Result<(), CliFailure> {
    if interrupt.load(Ordering::Relaxed) {
        Err(CliFailure::Interrupted)
    } else {
        Ok(())
    }
}

fn sleep_interruptible(duration: Duration, interrupt: &AtomicBool) -> Result<(), CliFailure> {
    let deadline = Instant::now() + duration;
    loop {
        check_interrupt(interrupt)?;
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Ok(());
        }
        thread::sleep(remaining.min(Duration::from_millis(20)));
    }
}

fn maybe_send_building_notice(
    notice: &mut dyn FnMut(Notice),
    sent: &mut bool,
    started: Instant,
    policy: &WaitPolicy,
) {
    if !*sent && started.elapsed() >= policy.building_notice_after {
        *sent = true;
        notice(Notice::BuildingIndex);
    }
}

fn ensure_timeout_hint(error: &mut ErrorInfo) {
    if error.hint.is_none() {
        error.hint = Some(
            "run `mdctrl open <path>` and keep it open until the index panel shows ready"
                .to_owned(),
        );
    }
}

fn attach_last_error(error: &mut ErrorInfo, last_error: Option<&ErrorInfo>) {
    let Some(last_error) = last_error else {
        return;
    };
    let mut details = match error.details.take() {
        None => BTreeMap::new(),
        Some(Value::Object(map)) => map,
        Some(other) => {
            error.details = Some(other);
            return;
        }
    };
    if details.contains_key("last_error") {
        error.details = Some(Value::Object(details));
        return;
    }
    if let Ok(value) = mdctrl_protocol::codec::encode_value(last_error) {
        details.insert("last_error".to_owned(), value);
        error.details = Some(Value::Object(details));
    }
}

#[cfg(test)]
mod tests {
    use std::any::Any;
    use std::collections::VecDeque;
    use std::sync::Arc;

    use mdctrl_protocol::domain::index::{
        IndexCoverage, IndexStatus, IndexStatusRequest, IndexTask, IndexTaskKind, IndexTaskProgress,
    };
    use mdctrl_protocol::domain::search::{
        SearchFindPrimitive, SearchFindReply, SearchFindRequest, SearchQueryPrimitive,
        SearchQueryReply, SearchQueryRequest,
    };
    use mdctrl_protocol::{
        ErrorCode, ErrorInfo, IndexVersion, JobId, PageInfo, PageRequest, Reply, Timestamp, Warning,
    };
    use mdctrl_server::ClientError;

    use super::*;

    #[derive(Default)]
    struct ScriptedSession {
        max_results: u32,
        status: VecDeque<Result<Reply<IndexStatus>, ClientError>>,
        query: VecDeque<Result<Reply<SearchQueryReply>, ClientError>>,
        find: VecDeque<Result<Reply<SearchFindReply>, ClientError>>,
        status_requests: Vec<IndexStatusRequest>,
        query_requests: Vec<SearchQueryRequest>,
        find_requests: Vec<SearchFindRequest>,
        calls: Vec<&'static str>,
        flip_interrupt: Option<Arc<AtomicBool>>,
        /// How long the calls take, in their order. The others are answered at once.
        delays: VecDeque<Duration>,
    }

    impl ScriptedSession {
        fn new(max_results: u32) -> Self {
            Self {
                max_results,
                ..Self::default()
            }
        }

        fn push_status(&mut self, status: IndexStatus) {
            self.status.push_back(Ok(Reply::success(status)));
        }

        fn push_status_error(&mut self, error: ErrorInfo) {
            self.status.push_back(Ok(Reply::failure(error)));
        }

        fn push_query(&mut self, reply: Reply<SearchQueryReply>) {
            self.query.push_back(Ok(reply));
        }

        fn push_query_error(&mut self, error: ClientError) {
            self.query.push_back(Err(error));
        }

        fn push_find(&mut self, reply: Reply<SearchFindReply>) {
            self.find.push_back(Ok(reply));
        }
    }

    impl CommandSession for ScriptedSession {
        fn wait<P: Primitive>(
            &mut self,
            request: P::Request,
            deadline: Instant,
        ) -> Result<Reply<P::Reply>, ClientError> {
            let id = P::descriptor().id.as_ref();
            self.calls.push(id);
            let delay = self.delays.pop_front().unwrap_or_default();
            let remaining = deadline.saturating_duration_since(Instant::now());
            thread::sleep(delay.min(remaining));
            if delay > remaining {
                return Err(ClientError::Timeout);
            }
            let request: Box<dyn Any> = Box::new(request);
            if let Some(request) = request.downcast_ref::<IndexStatusRequest>() {
                self.status_requests.push(*request);
            }
            if let Some(request) = request.downcast_ref::<SearchQueryRequest>() {
                self.query_requests.push(request.clone());
            }
            if let Some(request) = request.downcast_ref::<SearchFindRequest>() {
                self.find_requests.push(request.clone());
            }
            let response: Box<dyn Any> = match id {
                "index.status" => {
                    if let Some(interrupt) = &self.flip_interrupt {
                        interrupt.store(true, Ordering::Relaxed);
                    }
                    Box::new(
                        self.status
                            .pop_front()
                            .unwrap_or(Err(ClientError::InvalidState(
                                "missing scripted index.status response",
                            ))),
                    )
                }
                "search.query" => Box::new(self.query.pop_front().unwrap_or(Err(
                    ClientError::InvalidState("missing scripted search.query response"),
                ))),
                "search.find" => Box::new(self.find.pop_front().unwrap_or(Err(
                    ClientError::InvalidState("missing scripted search.find response"),
                ))),
                other => panic!("unexpected primitive in scripted session: {other}"),
            };
            *response
                .downcast::<Result<Reply<P::Reply>, ClientError>>()
                .expect("scripted response type matches the primitive")
        }

        fn max_results(&self) -> u32 {
            self.max_results
        }
    }

    fn error(code: &str) -> ErrorInfo {
        ErrorInfo {
            code: ErrorCode::new(code).unwrap(),
            message: "failed".to_owned(),
            retryable: false,
            details: None,
            hint: None,
        }
    }

    fn unavailable() -> ErrorInfo {
        error("index.unavailable")
    }

    fn query_reply(version: u64) -> Reply<SearchQueryReply> {
        Reply::success(SearchQueryReply {
            hits: Vec::new(),
            page: PageInfo {
                truncated: false,
                total: Some(0),
            },
            index_version: IndexVersion(version),
        })
    }

    fn find_reply(version: u64) -> Reply<SearchFindReply> {
        Reply::success(SearchFindReply {
            hits: Vec::new(),
            page: PageInfo {
                truncated: false,
                total: Some(0),
            },
            index_version: IndexVersion(version),
        })
    }

    fn status(state: IndexState, version: u64, task: Option<IndexTask>) -> IndexStatus {
        IndexStatus {
            state,
            task,
            index_version: IndexVersion(version),
            documents: 0,
            updated_at: Timestamp::new("2026-01-02T03:04:05.006Z").unwrap(),
            coverage: IndexCoverage {
                complete: false,
                failed_regions: Vec::new(),
                updated_at: Timestamp::new("2026-01-02T03:04:05.006Z").unwrap(),
            },
            last_error: None,
        }
    }

    fn building_task() -> IndexTask {
        IndexTask {
            kind: IndexTaskKind::Building,
            job_id: JobId::new("job-1").unwrap(),
            progress: IndexTaskProgress {
                done: 0,
                total: Some(10),
                phase: None,
            },
        }
    }

    fn policy() -> WaitPolicy {
        WaitPolicy {
            command_timeout: Duration::from_secs(1),
            settle_window: Duration::from_millis(200),
            min_remaining: Duration::from_millis(100),
            building_notice_after: Duration::from_millis(1),
            backoff: vec![Duration::from_millis(2)],
        }
    }

    fn request() -> SearchQueryRequest {
        SearchQueryRequest {
            query: "rust".to_owned(),
            path: None,
            page: PageRequest {
                offset: 0,
                limit: 20,
            },
        }
    }

    #[test]
    fn ready_index_returns_a_settled_result_immediately() {
        let mut session = ScriptedSession::new(100);
        session.push_query(query_reply(1));
        session.push_status(status(IndexState::Ready, 1, None));
        let policy = policy();
        let deadline = Instant::now() + policy.command_timeout;
        let mut notices = Vec::new();
        let outcome = execute_index_query::<_, SearchQueryPrimitive>(
            &mut session,
            request(),
            deadline,
            &policy,
            &AtomicBool::new(false),
            &mut |notice| notices.push(notice),
        )
        .unwrap();
        assert_eq!(outcome.data.index_version, IndexVersion(1));
        assert!(outcome.latest);
        assert!(notices.is_empty());
        assert_eq!(session.calls, ["search.query", "index.status"]);
        assert_eq!(session.query_requests.len(), 1);
    }

    #[test]
    fn unavailable_index_waits_for_building_then_requeries() {
        let mut session = ScriptedSession::new(100);
        session.push_query(Reply::failure(unavailable()));
        session.push_status(status(IndexState::Missing, 0, Some(building_task())));
        session.push_status(status(IndexState::Ready, 0, None));
        session.push_query(query_reply(1));
        session.push_status(status(IndexState::Ready, 1, None));
        let policy = policy();
        let deadline = Instant::now() + policy.command_timeout;
        let mut notices = Vec::new();
        let outcome = execute_index_query::<_, SearchQueryPrimitive>(
            &mut session,
            request(),
            deadline,
            &policy,
            &AtomicBool::new(false),
            &mut |notice| notices.push(notice),
        )
        .unwrap();
        assert_eq!(outcome.data.index_version, IndexVersion(1));
        assert!(outcome.latest);
        assert_eq!(notices, [Notice::BuildingIndex]);
        assert_eq!(
            session.calls,
            [
                "search.query",
                "index.status",
                "index.status",
                "search.query",
                "index.status"
            ]
        );
        assert_eq!(session.query_requests.len(), 2);
    }

    #[test]
    fn settle_requeries_when_the_index_version_moves() {
        let mut session = ScriptedSession::new(100);
        session.push_query(query_reply(1));
        session.push_status(status(IndexState::Stale, 1, None));
        session.push_status(status(IndexState::Stale, 2, None));
        session.push_query(query_reply(2));
        session.push_status(status(IndexState::Ready, 2, None));
        let policy = policy();
        let deadline = Instant::now() + policy.command_timeout;
        let outcome = execute_index_query::<_, SearchQueryPrimitive>(
            &mut session,
            request(),
            deadline,
            &policy,
            &AtomicBool::new(false),
            &mut |_| {},
        )
        .unwrap();
        assert_eq!(outcome.data.index_version, IndexVersion(2));
        assert!(outcome.latest);
        assert_eq!(session.query_requests.len(), 2);
    }

    /// Runs a query with the times of the real command and returns how long it took.
    fn settle(
        session: &mut ScriptedSession,
        remaining: Duration,
    ) -> (WaitOutcome<SearchQueryReply>, Duration) {
        let started = Instant::now();
        let outcome = execute_index_query::<_, SearchQueryPrimitive>(
            session,
            request(),
            started + remaining,
            &WaitPolicy::default(),
            &AtomicBool::new(false),
            &mut |_| {},
        );
        (outcome.unwrap(), started.elapsed())
    }

    /// E-17: a version is committed between the reply and the question about the state.
    #[test]
    fn a_result_older_than_a_ready_index_is_queried_once_more() {
        let mut session = ScriptedSession::new(100);
        session.push_query(query_reply(10));
        session.push_status(status(IndexState::Ready, 11, None));
        session.push_query(query_reply(11));
        session.push_status(status(IndexState::Ready, 11, None));
        let (outcome, _) = settle(&mut session, COMMAND_TIMEOUT);
        assert_eq!(outcome.data.index_version, IndexVersion(11));
        assert!(outcome.latest);
        assert_eq!(outcome.later_error, None);
        let round = ["search.query", "index.status"];
        assert_eq!(session.calls, [round, round].concat());
    }

    /// E-17: the state is always one version ahead.
    #[test]
    fn a_version_that_keeps_moving_ends_with_the_last_result() {
        let mut session = ScriptedSession::new(100);
        for version in 10..20 {
            session.push_query(query_reply(version));
            session.push_status(status(IndexState::Ready, version + 1, None));
        }
        let (outcome, _) = settle(&mut session, COMMAND_TIMEOUT);
        assert_eq!(outcome.data.index_version, IndexVersion(15));
        assert!(!outcome.latest);
        assert_eq!(session.query_requests.len(), 6);
    }

    /// E-17: the second query fails, with a reply or without one.
    #[test]
    fn a_failed_requery_keeps_the_last_successful_result() {
        for has_reply in [false, true] {
            let mut session = ScriptedSession::new(100);
            session.push_query(query_reply(10));
            session.push_status(status(IndexState::Ready, 11, None));
            if has_reply {
                session.push_query(Reply::failure(unavailable()));
            } else {
                session.push_query_error(ClientError::Timeout);
            }
            let (outcome, _) = settle(&mut session, COMMAND_TIMEOUT);
            assert_eq!(outcome.data.index_version, IndexVersion(10));
            assert!(!outcome.latest);
            let expected = if has_reply {
                unavailable()
            } else {
                local_timeout()
            };
            assert_eq!(outcome.later_error, Some(expected));
            assert_eq!(session.query_requests.len(), 2);
        }
    }

    /// E-17: 1.9 s after the first result, a request gets no answer any more. The same with less
    /// time left for the command than for this check.
    #[test]
    fn a_blocked_check_ends_with_its_time() {
        const NEVER: Duration = Duration::from_secs(60);
        let millis = Duration::from_millis;
        let stale = status(IndexState::Stale, 10, None);
        let ahead = status(IndexState::Ready, 11, None);
        // The pause before the second status takes the other 100 ms.
        let slow_status = (stale.clone(), vec![millis(0), millis(1800), NEVER]);
        let slow_query = (ahead.clone(), vec![millis(0), millis(1900), NEVER]);
        let cases = [
            (slow_status, COMMAND_TIMEOUT, "index.status", 2000),
            (slow_query, COMMAND_TIMEOUT, "search.query", 2000),
            (
                (stale, vec![millis(0), NEVER]),
                millis(800),
                "index.status",
                800,
            ),
            (
                (ahead, vec![millis(0), millis(0), NEVER]),
                millis(800),
                "search.query",
                800,
            ),
        ];
        let checks = cases.map(|((first, delays), remaining, blocked, limit)| {
            thread::spawn(move || {
                let mut session = ScriptedSession::new(100);
                session.push_query(query_reply(10));
                session.push_status(first);
                session.delays = delays.into();
                let (outcome, took) = settle(&mut session, remaining);
                assert_eq!(outcome.data.index_version, IndexVersion(10));
                assert!(!outcome.latest);
                assert_eq!(session.calls.last(), Some(&blocked));
                // Later only by what the system needs to wake a thread.
                assert!(took >= millis(limit - 5), "{blocked}: {took:?}");
                assert!(took < millis(limit + 250), "{blocked}: {took:?}");
            })
        });
        for check in checks {
            check.join().unwrap();
        }
    }

    #[test]
    fn a_failed_settle_check_keeps_the_last_successful_result() {
        let mut session = ScriptedSession::new(100);
        session.push_query(query_reply(1));
        session.push_status_error(error("workspace.locked"));
        let policy = policy();
        let deadline = Instant::now() + policy.command_timeout;
        let outcome = execute_index_query::<_, SearchQueryPrimitive>(
            &mut session,
            request(),
            deadline,
            &policy,
            &AtomicBool::new(false),
            &mut |_| {},
        )
        .unwrap();
        assert_eq!(outcome.data.index_version, IndexVersion(1));
        assert!(!outcome.latest);
        assert_eq!(outcome.later_error, Some(error("workspace.locked")));
    }

    #[test]
    fn index_unavailable_at_the_deadline_gets_an_open_hint() {
        let mut session = ScriptedSession::new(100);
        session.push_query(Reply::failure(unavailable()));
        session.push_status(status(IndexState::Missing, 0, Some(building_task())));
        let mut policy = policy();
        policy.min_remaining = Duration::from_millis(500);
        policy.backoff = vec![Duration::from_millis(20)];
        let deadline = Instant::now() + Duration::from_millis(510);
        let mut notices = Vec::new();
        let failure = execute_index_query::<_, SearchQueryPrimitive>(
            &mut session,
            request(),
            deadline,
            &policy,
            &AtomicBool::new(false),
            &mut |notice| notices.push(notice),
        )
        .unwrap_err();
        assert_eq!(failure.exit_code(), 4);
        let info = failure.error_info().unwrap();
        assert_eq!(info.code, index::errors::UNAVAILABLE);
        assert!(
            info.hint
                .as_deref()
                .is_some_and(|hint| hint.contains("mdctrl open"))
        );
        assert_eq!(notices, [Notice::BuildingIndex]);
    }

    #[test]
    fn a_failed_status_request_stops_with_its_error() {
        let mut session = ScriptedSession::new(100);
        session.push_query(Reply::failure(unavailable()));
        session.push_status_error(error("workspace.not_found"));
        let policy = policy();
        let deadline = Instant::now() + policy.command_timeout;
        let failure = execute_index_query::<_, SearchQueryPrimitive>(
            &mut session,
            request(),
            deadline,
            &policy,
            &AtomicBool::new(false),
            &mut |_| {},
        )
        .unwrap_err();
        assert_eq!(failure.exit_code(), 3);
        assert_eq!(
            failure.error_info().unwrap().code.as_ref(),
            "workspace.not_found"
        );
    }

    #[test]
    fn failed_build_attaches_last_error_from_index_status() {
        let mut session = ScriptedSession::new(100);
        let query_error = ErrorInfo {
            details: Some(Value::Object(BTreeMap::from([(
                "state".to_owned(),
                Value::String("error".to_owned()),
            )]))),
            ..unavailable()
        };
        session.push_query(Reply::failure(query_error));
        let last_error = error("index.failed");
        let mut failed = status(IndexState::Error, 0, None);
        failed.last_error = Some(last_error);
        session.push_status(failed);
        session.push_query(Reply::failure(unavailable()));
        let policy = policy();
        let deadline = Instant::now() + policy.command_timeout;
        let failure = execute_index_query::<_, SearchQueryPrimitive>(
            &mut session,
            request(),
            deadline,
            &policy,
            &AtomicBool::new(false),
            &mut |_| {},
        )
        .unwrap_err();
        let info = failure.error_info().unwrap();
        let Some(Value::Object(details)) = info.details else {
            panic!("details must be an object");
        };
        let Some(Value::Object(last)) = details.get("last_error") else {
            panic!("last_error must be attached");
        };
        assert_eq!(
            last.get("code"),
            Some(&Value::String("index.failed".to_owned()))
        );
    }

    #[test]
    fn server_timeout_reply_is_preserved() {
        let mut session = ScriptedSession::new(100);
        let server_timeout = ErrorInfo {
            code: mdctrl_protocol::runtime::errors::TIMEOUT,
            message: "the server timed out".to_owned(),
            retryable: true,
            details: None,
            hint: None,
        };
        session.push_query(Reply::failure(server_timeout.clone()));
        let policy = policy();
        let deadline = Instant::now() + policy.command_timeout;
        let failure = execute_index_query::<_, SearchQueryPrimitive>(
            &mut session,
            request(),
            deadline,
            &policy,
            &AtomicBool::new(false),
            &mut |_| {},
        )
        .unwrap_err();
        assert_eq!(failure.exit_code(), 4);
        assert_eq!(failure.error_info().unwrap(), server_timeout);
    }

    #[test]
    fn warnings_are_preserved_from_successful_replies() {
        let mut session = ScriptedSession::new(100);
        let warning = Warning {
            code: ErrorCode::new("index.pinyin_unsupported").unwrap(),
            message: "pinyin is not supported".to_owned(),
            details: None,
        };
        session.push_query(query_reply(1).with_warnings(vec![warning.clone()]));
        session.push_status(status(IndexState::Ready, 1, None));
        let policy = policy();
        let deadline = Instant::now() + policy.command_timeout;
        let outcome = execute_index_query::<_, SearchQueryPrimitive>(
            &mut session,
            request(),
            deadline,
            &policy,
            &AtomicBool::new(false),
            &mut |_| {},
        )
        .unwrap();
        assert_eq!(outcome.warnings, [warning]);
    }

    #[test]
    fn find_uses_the_same_wait_and_settle_logic() {
        let mut session = ScriptedSession::new(100);
        session.push_find(find_reply(5));
        session.push_status(status(IndexState::Ready, 5, None));
        let policy = policy();
        let deadline = Instant::now() + policy.command_timeout;
        let request = SearchFindRequest {
            pattern: "readme".to_owned(),
            path: Some("docs/".to_owned()),
            page: PageRequest {
                offset: 0,
                limit: 50,
            },
        };
        let outcome = execute_index_query::<_, SearchFindPrimitive>(
            &mut session,
            request,
            deadline,
            &policy,
            &AtomicBool::new(false),
            &mut |_| {},
        )
        .unwrap();
        assert_eq!(outcome.data.index_version, IndexVersion(5));
        assert!(outcome.latest);
        assert_eq!(session.find_requests.len(), 1);
        assert_eq!(session.find_requests[0].path.as_deref(), Some("docs/"));
    }

    #[test]
    fn insufficient_start_budget_is_a_local_timeout_without_a_request() {
        let mut session = ScriptedSession::new(100);
        let policy = WaitPolicy {
            min_remaining: Duration::from_millis(100),
            ..policy()
        };
        let deadline = Instant::now() + Duration::from_millis(50);
        let failure = execute_index_query::<_, SearchQueryPrimitive>(
            &mut session,
            request(),
            deadline,
            &policy,
            &AtomicBool::new(false),
            &mut |_| {},
        )
        .unwrap_err();
        assert_eq!(failure.exit_code(), 4);
        assert_eq!(
            failure.error_info().unwrap().code,
            mdctrl_protocol::runtime::errors::TIMEOUT
        );
        assert!(session.calls.is_empty());
    }

    #[test]
    fn interrupt_stops_a_waiting_loop_and_returns_130() {
        let mut session = ScriptedSession::new(100);
        session.push_query(Reply::failure(unavailable()));
        session.push_status(status(IndexState::Missing, 0, Some(building_task())));
        let interrupt = Arc::new(AtomicBool::new(false));
        session.flip_interrupt = Some(Arc::clone(&interrupt));
        let policy = policy();
        let deadline = Instant::now() + policy.command_timeout;
        let failure = execute_index_query::<_, SearchQueryPrimitive>(
            &mut session,
            request(),
            deadline,
            &policy,
            &interrupt,
            &mut |_| {},
        )
        .unwrap_err();
        assert!(matches!(failure, CliFailure::Interrupted));
        assert_eq!(failure.exit_code(), 130);
        assert_eq!(session.calls, ["search.query", "index.status"]);
    }

    #[test]
    fn interrupt_after_a_successful_reply_is_not_masked() {
        let mut session = ScriptedSession::new(100);
        session.push_query(query_reply(1));
        session.push_status(status(IndexState::Ready, 1, None));
        let interrupt = Arc::new(AtomicBool::new(false));
        session.flip_interrupt = Some(Arc::clone(&interrupt));
        let policy = policy();
        let deadline = Instant::now() + policy.command_timeout;
        let failure = execute_index_query::<_, SearchQueryPrimitive>(
            &mut session,
            request(),
            deadline,
            &policy,
            &interrupt,
            &mut |_| {},
        )
        .unwrap_err();
        assert!(matches!(failure, CliFailure::Interrupted));
        assert_eq!(failure.exit_code(), 130);
        assert_eq!(session.calls, ["search.query", "index.status"]);
    }

    #[test]
    fn client_wait_timeout_is_mapped_as_a_local_timeout() {
        let mut session = ScriptedSession::new(100);
        session.push_query_error(ClientError::Timeout);
        let policy = policy();
        let deadline = Instant::now() + policy.command_timeout;
        let failure = execute_index_query::<_, SearchQueryPrimitive>(
            &mut session,
            request(),
            deadline,
            &policy,
            &AtomicBool::new(false),
            &mut |_| {},
        )
        .unwrap_err();
        assert_eq!(failure.exit_code(), 4);
        let info = failure.error_info().unwrap();
        assert_eq!(info.code, mdctrl_protocol::runtime::errors::TIMEOUT);
        assert!(info.retryable);
    }
}
