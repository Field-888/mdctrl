//! Domain events handed to the transport.

use mdctrl_protocol::{EventScope, EventTopic, Value};

/// Committed change. Topic, scope and payload are already in wire form.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct ServerEvent {
    pub topic: EventTopic,
    pub scope: EventScope,
    pub payload: Value,
}

/// Receives events in commit order.
pub(crate) trait EventSink: Send {
    /// Must not block and must not call back into `ServerCore`.
    fn publish(&self, event: ServerEvent);
}
