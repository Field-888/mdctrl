//! State shared by the client and the server side of the session.

use std::sync::{Condvar, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use mdctrl_protocol::runtime::errors;

use super::embedded::ServerMessage;
use super::error::{ClientError, error_info};
use crate::dispatch::{EventSink, ServerCore, ServerEvent};
use crate::policy::PolicyChecker;

/// Life cycle of the session. Clients task 2 adds the active state after the handshake.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum SessionState {
    Handshaking,
    Draining,
    Closed,
}

pub(super) struct Endpoint {
    #[expect(dead_code, reason = "clients task 2 authorizes requests with it")]
    policy: PolicyChecker,
    state: Mutex<SessionState>,
    ready: Condvar,
}

impl Endpoint {
    pub(super) fn new(core: &ServerCore) -> Self {
        Self {
            policy: PolicyChecker::new(core.catalog()),
            state: Mutex::new(SessionState::Handshaking),
            ready: Condvar::new(),
        }
    }

    /// Fails unless a handshake may start.
    pub(super) fn check_handshake(&self) -> Result<(), ClientError> {
        match *self.lock() {
            SessionState::Handshaking => Ok(()),
            SessionState::Draining => {
                Err(ClientError::Protocol(error_info(errors::SESSION_CLOSED)))
            }
            SessionState::Closed => Err(ClientError::Disconnected),
        }
    }

    /// Explains why the session cannot serve requests. No state allows them yet.
    pub(super) fn refusal(&self) -> ClientError {
        match self.check_handshake() {
            Ok(()) => ClientError::Protocol(error_info(errors::HANDSHAKE_REQUIRED)),
            Err(error) => error,
        }
    }

    /// Waits for a message. Before the handshake only the end of the session can arrive.
    pub(super) fn poll(&self, timeout: Duration) -> Result<Option<ServerMessage>, ClientError> {
        let deadline = Instant::now().checked_add(timeout);
        let mut state = self.lock();
        loop {
            match *state {
                SessionState::Closed => return Err(ClientError::Disconnected),
                SessionState::Draining => {
                    *state = SessionState::Closed;
                    return Ok(Some(ServerMessage::Closed {
                        reason: Some(error_info(errors::SESSION_CLOSED)),
                    }));
                }
                SessionState::Handshaking => {}
            }
            let remaining = deadline.map_or(timeout, |deadline| {
                deadline.saturating_duration_since(Instant::now())
            });
            if remaining.is_zero() {
                return Ok(None);
            }
            state = self
                .ready
                .wait_timeout(state, remaining)
                .unwrap_or_else(PoisonError::into_inner)
                .0;
        }
    }

    pub(super) fn begin_drain(&self) {
        let mut state = self.lock();
        if *state == SessionState::Handshaking {
            *state = SessionState::Draining;
            self.ready.notify_all();
        }
    }

    pub(super) fn close(&self) {
        *self.lock() = SessionState::Closed;
        self.ready.notify_all();
    }

    /// The state is a single value, so it stays valid when another thread panicked.
    fn lock(&self) -> MutexGuard<'_, SessionState> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// Receives domain events. Without subscriptions every event is filtered out.
///
/// Clients task 3 connects it to the endpoint and its event queue.
pub(super) struct EventForwarder;

impl EventSink for EventForwarder {
    fn publish(&self, event: ServerEvent) {
        drop(event);
    }
}
