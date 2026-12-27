//! Event subscriptions of one session.

use std::collections::HashMap;

use mdctrl_protocol::{EventScope, EventTopic, SubscriptionId};

/// Why a subscribe request was refused.
pub(super) enum SubscribeError {
    /// The list shape is wrong.
    Invalid(&'static str),
    /// The session may not observe one of the requested scopes.
    Denied,
}

/// Checks the shape and session policy of a subscribe request.
pub(super) fn validate(
    scopes: &[EventScope],
    topics: &Option<Vec<EventTopic>>,
) -> Result<(), SubscribeError> {
    if scopes.is_empty() {
        return Err(SubscribeError::Invalid(
            "at least one event scope is required",
        ));
    }
    if scopes
        .iter()
        .enumerate()
        .any(|(index, scope)| scopes[..index].contains(scope))
    {
        return Err(SubscribeError::Invalid(
            "subscription scopes must not contain duplicates",
        ));
    }
    if let Some(topics) = topics
        && topics
            .iter()
            .enumerate()
            .any(|(index, topic)| topics[..index].contains(topic))
    {
        return Err(SubscribeError::Invalid(
            "subscription topics must not contain duplicates",
        ));
    }
    for scope in scopes {
        if !matches!(
            scope,
            EventScope::Session
                | EventScope::Workspace
                | EventScope::Document(_)
                | EventScope::Job(_)
        ) {
            return Err(SubscribeError::Denied);
        }
    }
    Ok(())
}

struct Subscription {
    scopes: Vec<EventScope>,
    topics: Option<Vec<EventTopic>>,
}

/// All subscriptions held by a session.
#[derive(Default)]
pub(super) struct SubscriptionTable {
    subscriptions: HashMap<SubscriptionId, Subscription>,
}

impl SubscriptionTable {
    pub(super) fn insert(
        &mut self,
        id: SubscriptionId,
        scopes: Vec<EventScope>,
        topics: Option<Vec<EventTopic>>,
    ) {
        self.subscriptions
            .insert(id, Subscription { scopes, topics });
    }

    pub(super) fn remove(&mut self, id: &SubscriptionId) -> bool {
        self.subscriptions.remove(id).is_some()
    }

    /// Returns whether any subscription accepts the scope and topic.
    pub(super) fn matches(&self, scope: &EventScope, topic: &EventTopic) -> bool {
        self.subscriptions.values().any(|subscription| {
            subscription.scopes.contains(scope) && topic_matches(&subscription.topics, topic)
        })
    }

    pub(super) fn clear(&mut self) {
        self.subscriptions.clear();
    }
}

fn topic_matches(topics: &Option<Vec<EventTopic>>, topic: &EventTopic) -> bool {
    match topics {
        None => true,
        // `Subscribed.topics` documents an empty filter as "every topic".
        Some(topics) => topics.is_empty() || topics.contains(topic),
    }
}
