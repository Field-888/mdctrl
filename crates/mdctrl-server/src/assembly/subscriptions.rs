//! Work and news that services hand over instead of acting themselves.
//!
//! An event handler must not dispatch, because the bus is still busy. It may only queue a
//! follow-up command here, or pass a finished event on to the transport.

use std::cell::RefCell;
use std::collections::{BTreeMap, VecDeque};
use std::rc::Rc;
use std::time::Instant;

use mdctrl_protocol::{DocumentPath, EventScope, EventTopic, codec};
use serde::Serialize;

use crate::dispatch::{CommandBody, EventSink, InternalCommand, PathReady, ServerEvent};
use crate::logging::Log;

/// Largest number of queued follow-up commands.
pub(crate) const FOLLOW_UP_LIMIT: usize = 8192;

/// Two commands with the same key do the same work, so the later one replaces the earlier one.
type Key = (&'static str, Option<DocumentPath>);

/// Creates the command that makes up for dropped path commands.
pub(crate) type FullReconcile = fn() -> Box<dyn InternalCommand>;

struct FollowUps {
    order: VecDeque<Key>,
    commands: BTreeMap<Key, Box<dyn InternalCommand>>,
    limit: usize,
    reconcile: FullReconcile,
}

/// Commands that run after the current message.
#[derive(Clone)]
pub(crate) struct FollowUpQueue(Rc<RefCell<FollowUps>>);

impl FollowUpQueue {
    pub(crate) fn new(limit: usize, reconcile: FullReconcile) -> Self {
        Self(Rc::new(RefCell::new(FollowUps {
            order: VecDeque::new(),
            commands: BTreeMap::new(),
            limit,
            reconcile,
        })))
    }

    /// Queues a command that concerns the whole workspace.
    #[cfg_attr(not(test), expect(dead_code, reason = "used by the watcher, SV-14"))]
    pub(crate) fn push(&self, command: impl CommandBody) {
        self.insert(None, Box::new(command));
    }

    /// Queues a command that concerns one document.
    #[cfg_attr(not(test), expect(dead_code, reason = "used by the pipeline, SV-05"))]
    pub(crate) fn push_for(&self, path: DocumentPath, command: impl CommandBody) {
        self.insert(Some(path), Box::new(command));
    }

    pub(crate) fn insert(&self, path: Option<DocumentPath>, command: Box<dyn InternalCommand>) {
        let mut queue = self.0.borrow_mut();
        let key = (command.name(), path);
        if let Some(queued) = queue.commands.get_mut(&key) {
            *queued = command;
            return;
        }
        if queue.order.len() < queue.limit {
            queue.order.push_back(key.clone());
            queue.commands.insert(key, command);
            return;
        }
        // Too many documents changed at once. Reading all of them again covers every one.
        queue.order.retain(|(_, path)| path.is_none());
        queue.commands.retain(|(_, path), _| path.is_none());
        let reconcile = (queue.reconcile)();
        let mut replacements = vec![((reconcile.name(), None), reconcile)];
        if key.1.is_none() {
            replacements.push((key, command));
        }
        for (key, command) in replacements {
            if queue.commands.insert(key.clone(), command).is_none() {
                queue.order.push_back(key);
            }
        }
    }

    pub(crate) fn pop(&self) -> Option<Box<dyn InternalCommand>> {
        let mut queue = self.0.borrow_mut();
        let key = queue.order.pop_front()?;
        queue.commands.remove(&key)
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.0.borrow().order.is_empty()
    }

    #[cfg(test)]
    pub(crate) fn len(&self) -> usize {
        self.0.borrow().order.len()
    }
}

/// Commands that run at a given time. A name has at most one timer.
#[derive(Clone, Default)]
pub(crate) struct TimerQueue(Rc<RefCell<BTreeMap<&'static str, (Instant, TimedCommand)>>>);

type TimedCommand = Box<dyn InternalCommand>;

impl TimerQueue {
    /// Runs the command at `at`. An earlier timer of the same name is replaced.
    pub(crate) fn set(&self, at: Instant, command: impl CommandBody) {
        let command: TimedCommand = Box::new(command);
        self.0.borrow_mut().insert(command.name(), (at, command));
    }

    pub(crate) fn is_set<T: CommandBody>(&self) -> bool {
        self.0.borrow().contains_key(T::NAME)
    }

    pub(crate) fn clear<T: CommandBody>(&self) {
        self.0.borrow_mut().remove(T::NAME);
    }

    pub(crate) fn next(&self) -> Option<Instant> {
        self.0.borrow().values().map(|(at, _)| *at).min()
    }

    /// Moves the commands that are due into the follow-up queue.
    pub(crate) fn fire(&self, now: Instant, queue: &FollowUpQueue) {
        let mut timers = self.0.borrow_mut();
        while let Some(name) = timers
            .iter()
            .find(|(_, (at, _))| *at <= now)
            .map(|(name, _)| *name)
        {
            if let Some((_, command)) = timers.remove(name) {
                queue.insert(None, command);
            }
        }
    }
}

/// Documents that became stable since the last look.
#[derive(Clone, Default)]
pub(crate) struct PathSignals(Rc<RefCell<Vec<PathReady>>>);

impl PathSignals {
    #[cfg_attr(not(test), expect(dead_code, reason = "sent by the pipeline, SV-05"))]
    pub(crate) fn send(&self, ready: PathReady) {
        self.0.borrow_mut().push(ready);
    }

    pub(crate) fn take(&self) -> Vec<PathReady> {
        std::mem::take(&mut self.0.borrow_mut())
    }
}

/// Way out for events. Events are dropped until the transport attaches its sink, because a client
/// reads the current state after it has subscribed.
#[derive(Clone)]
pub(crate) struct EventOutlet {
    sink: Rc<RefCell<Option<Box<dyn EventSink>>>>,
    log: Log,
}

impl EventOutlet {
    pub(crate) fn new(log: Log) -> Self {
        Self {
            sink: Rc::default(),
            log,
        }
    }

    pub(crate) fn attach(&self, sink: Box<dyn EventSink>) {
        *self.sink.borrow_mut() = Some(sink);
    }

    /// Sends a committed change in wire form.
    pub(crate) fn publish(&self, topic: EventTopic, scope: EventScope, payload: &impl Serialize) {
        let Some(sink) = &*self.sink.borrow() else {
            return;
        };
        match codec::encode_value(payload) {
            Ok(payload) => sink.publish(ServerEvent {
                topic,
                scope,
                payload,
            }),
            Err(_) => self
                .log
                .error(&format!("cannot encode an event of {topic}")),
        }
    }
}
