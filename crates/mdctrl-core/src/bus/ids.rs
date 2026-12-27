//! Bus-internal identifiers. They are separate from wire identifiers.

use std::fmt;

use super::error::BusError;

macro_rules! bus_id {
    ($($(#[$meta:meta])* $name:ident),+ $(,)?) => {
        $(
            $(#[$meta])*
            #[derive(Clone, Debug, Eq, PartialEq, Ord, PartialOrd, Hash)]
            pub struct $name(String);

            impl $name {
                /// Validates dot-separated segments of `a-z`, `0-9`, `_` and `-`.
                pub fn new(value: impl Into<String>) -> Result<Self, BusError> {
                    let value = value.into();
                    if is_valid(&value) {
                        Ok(Self(value))
                    } else {
                        Err(BusError::InvalidId { value })
                    }
                }

                /// Returns the identifier as text.
                pub fn as_str(&self) -> &str {
                    &self.0
                }
            }

            impl fmt::Display for $name {
                fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                    formatter.write_str(&self.0)
                }
            }
        )+
    };
}

bus_id! {
    /// Identifies a command.
    CommandId,
    /// Identifies a query.
    QueryId,
    /// Names an event.
    EventTopic,
    /// Identifies a service and the namespace of its commands and queries.
    ServiceId,
}

impl ServiceId {
    /// Returns whether `key` lies inside the namespace of the service.
    pub(super) fn owns(&self, key: &str) -> bool {
        key.strip_prefix(&self.0)
            .is_some_and(|rest| rest.starts_with('.'))
    }
}

fn is_valid(value: &str) -> bool {
    value.split('.').all(|segment| {
        !segment.is_empty()
            && segment
                .bytes()
                .all(|byte| matches!(byte, b'a'..=b'z' | b'0'..=b'9' | b'_' | b'-'))
    })
}
