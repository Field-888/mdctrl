//! Messages between the dispatcher thread and the threads that work for it.

use std::sync::mpsc::SyncSender;

use mdctrl_core::{Bus, BusCommand, CommandId, ErrorReport};
use mdctrl_protocol::{Reply, Value};

use super::core::CoreMessage;

/// Message from a worker thread.
pub(crate) enum WorkerMessage {
    /// A query task ended. `ticket` names the pending request.
    QueryDone { ticket: u64, reply: Reply<Value> },
    /// Result for the service that started the work. The service decides whether it is current.
    #[cfg_attr(not(test), expect(dead_code, reason = "sent by the scanner, SV-04"))]
    Command(Box<dyn InternalCommand + Send>),
    /// The thread is about to end, regularly or after a panic.
    Stopped,
}

/// Sender that worker threads use to reach the dispatcher.
#[derive(Clone)]
pub(crate) struct WorkerInbox(SyncSender<CoreMessage>);

impl WorkerInbox {
    pub(super) fn new(sender: SyncSender<CoreMessage>) -> Self {
        Self(sender)
    }

    /// Waits for space in the queue. Returns `false` when the dispatcher has ended.
    ///
    /// Waiting is safe, because the dispatcher never waits for a worker while it still receives.
    pub(crate) fn send(&self, message: WorkerMessage) -> bool {
        self.0.send(CoreMessage::Worker(message)).is_ok()
    }
}

/// Input of a command that only the server itself can issue.
pub(crate) trait CommandBody: 'static {
    /// Bus key, which starts with the name of the owning service.
    const NAME: &'static str;
}

/// Bus form of a [`CommandBody`].
pub(crate) struct Internal<T> {
    id: CommandId,
    pub body: T,
}

impl<T: CommandBody> BusCommand for Internal<T> {
    type Output = ();

    fn id(&self) -> CommandId {
        self.id.clone()
    }
}

/// Internal command of any type, ready to run.
pub(crate) trait InternalCommand {
    fn name(&self) -> &'static str;
    fn dispatch(self: Box<Self>, bus: &mut Bus) -> Result<(), ErrorReport>;
}

impl<T: CommandBody> InternalCommand for T {
    fn name(&self) -> &'static str {
        T::NAME
    }

    fn dispatch(self: Box<Self>, bus: &mut Bus) -> Result<(), ErrorReport> {
        let id = CommandId::new(T::NAME).map_err(ErrorReport::new)?;
        bus.dispatch_command(Internal { id, body: *self })
    }
}
