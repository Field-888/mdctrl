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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ids::SubscriptionId;

    #[test]
    fn subscribe_distinguishes_absent_and_empty_topic_filters() {
        let absent = Subscribe {
            scopes: vec![EventScope::Session, EventScope::Workspace],
            topics: None,
        };
        let encoded = serde_json::to_string(&absent).unwrap();
        assert!(!encoded.contains("topics"));
        assert_eq!(serde_json::from_str::<Subscribe>(&encoded).unwrap(), absent);

        let empty = Subscribe {
            topics: Some(Vec::new()),
            ..absent
        };
        let encoded = serde_json::to_string(&empty).unwrap();
        assert!(encoded.contains(r#""topics":[]"#));
        assert_eq!(serde_json::from_str::<Subscribe>(&encoded).unwrap(), empty);
    }

    #[test]
    fn subscription_replies_keep_array_shapes() {
        let subscribed = Subscribed {
            subscription_id: SubscriptionId::new("sub-1").unwrap(),
            scopes: vec![EventScope::Session],
            topics: Vec::new(),
        };
        let encoded = serde_json::to_string(&subscribed).unwrap();
        assert!(encoded.contains(r#""topics":[]"#));
        assert_eq!(
            serde_json::from_str::<Subscribed>(&encoded).unwrap(),
            subscribed
        );

        let resync = ResyncRequired {
            scopes: vec![EventScope::Session, EventScope::Workspace],
        };
        assert_eq!(
            serde_json::from_str::<ResyncRequired>(&serde_json::to_string(&resync).unwrap())
                .unwrap(),
            resync
        );
        let unsubscribe = Unsubscribe {
            subscription_id: SubscriptionId::new("sub-1").unwrap(),
        };
        assert_eq!(
            serde_json::from_str::<Unsubscribe>(&serde_json::to_string(&unsubscribe).unwrap())
                .unwrap(),
            unsubscribe
        );
        let unsubscribed = Unsubscribed {
            subscription_id: SubscriptionId::new("sub-1").unwrap(),
        };
        assert_eq!(
            serde_json::from_str::<Unsubscribed>(&serde_json::to_string(&unsubscribed).unwrap())
                .unwrap(),
            unsubscribed
        );
    }
}
