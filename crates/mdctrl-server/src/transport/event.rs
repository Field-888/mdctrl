//! Bounded event queue and the event sink attached to the server core.

use std::collections::VecDeque;
use std::sync::Weak;

use mdctrl_protocol::domain::{document, index, workspace};
use mdctrl_protocol::runtime::topics;
use mdctrl_protocol::{EventScope, WireEvent};

use super::endpoint::Endpoint;
use crate::dispatch::{EventSink, ServerEvent};

/// Event queue of one session, including the control markers that bypass its capacity.
pub(super) struct EventQueue {
    events: VecDeque<WireEvent>,
    max_events: usize,
    resync_scopes: Option<Vec<EventScope>>,
    closing: bool,
}

impl EventQueue {
    pub(super) fn new(max_events: usize) -> Self {
        Self {
            events: VecDeque::new(),
            max_events,
            resync_scopes: None,
            closing: false,
        }
    }

    /// Adds an event. Returns the affected scopes when the queue overflowed.
    pub(super) fn push(&mut self, event: WireEvent) -> Option<Vec<EventScope>> {
        self.merge_and_remove_older(&event);
        if self.events.len() >= self.max_events {
            let mut scopes = Vec::new();
            for dropped in self.events.drain(..) {
                push_unique_scope(&mut scopes, dropped.scope);
            }
            push_unique_scope(&mut scopes, event.scope);
            return Some(scopes);
        }
        self.events.push_back(event);
        None
    }

    pub(super) fn add_resync(&mut self, scopes: Vec<EventScope>) {
        match &mut self.resync_scopes {
            Some(existing) => {
                for scope in scopes {
                    push_unique_scope(existing, scope);
                }
            }
            None => self.resync_scopes = Some(scopes),
        }
    }

    pub(super) fn has_resync(&self) -> bool {
        self.resync_scopes.is_some()
    }

    pub(super) fn take_resync(&mut self) -> Option<Vec<EventScope>> {
        self.resync_scopes.take()
    }

    pub(super) fn set_closing(&mut self) {
        self.closing = true;
    }

    pub(super) fn has_closing(&self) -> bool {
        self.closing
    }

    pub(super) fn take_closing(&mut self) -> bool {
        std::mem::replace(&mut self.closing, false)
    }

    pub(super) fn pop_front(&mut self) -> Option<WireEvent> {
        self.events.pop_front()
    }

    pub(super) fn clear(&mut self) {
        self.events.clear();
        self.resync_scopes = None;
        self.closing = false;
    }

    fn merge_and_remove_older(&mut self, event: &WireEvent) {
        let merge_same_scope = event.topic == document::topics::CHANGED
            || event.topic == workspace::topics::SCAN_UPDATED
            || event.topic == index::topics::UPDATED;
        let merge_progress = event.topic == topics::JOB_PROGRESS;
        if merge_same_scope || merge_progress {
            self.events
                .retain(|old| !(old.topic == event.topic && old.scope == event.scope));
        }
    }
}

fn push_unique_scope(scopes: &mut Vec<EventScope>, scope: EventScope) {
    if !scopes.contains(&scope) {
        scopes.push(scope);
    }
}

/// Forwards server events into the endpoint. Dropping it signals an abnormal server stop.
pub(super) struct EventForwarder {
    endpoint: Weak<Endpoint>,
}

impl EventForwarder {
    pub(super) fn new(endpoint: Weak<Endpoint>) -> Self {
        Self { endpoint }
    }
}

impl EventSink for EventForwarder {
    fn publish(&self, event: ServerEvent) {
        if let Some(endpoint) = self.endpoint.upgrade() {
            endpoint.publish_event(event);
        }
    }
}

impl Drop for EventForwarder {
    fn drop(&mut self) {
        if let Some(endpoint) = self.endpoint.upgrade() {
            endpoint.server_ended();
        }
    }
}
