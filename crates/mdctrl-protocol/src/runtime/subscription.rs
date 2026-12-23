//! Subscription payloads.

use serde::{Deserialize, Serialize};

use super::message::EventScope;
use crate::error::always_valid;
use crate::ids::{EventTopic, SubscriptionId};

/// Request of `runtime.subscribe`.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct Subscribe {
    /// Objects to observe.
    pub scopes: Vec<EventScope>,
    /// Topics to deliver. Absent means every topic of the scopes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub topics: Option<Vec<EventTopic>>,
}

/// Reply of `runtime.subscribe`.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct Subscribed {
    /// New subscription.
    pub subscription_id: SubscriptionId,
    /// Accepted scopes.
    pub scopes: Vec<EventScope>,
    /// Accepted topic filter. Empty means every topic.
    pub topics: Vec<EventTopic>,
}

/// Request of `runtime.unsubscribe`.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct Unsubscribe {
    /// Subscription to close.
    pub subscription_id: SubscriptionId,
}

/// Reply of `runtime.unsubscribe`.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct Unsubscribed {
    /// Closed subscription.
    pub subscription_id: SubscriptionId,
}

/// Payload of `runtime.resync_required`. Events of these scopes were dropped.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct ResyncRequired {
    /// Scopes the client must query again.
    pub scopes: Vec<EventScope>,
}

always_valid!(
    Subscribe,
    Subscribed,
    Unsubscribe,
    Unsubscribed,
    ResyncRequired,
);
