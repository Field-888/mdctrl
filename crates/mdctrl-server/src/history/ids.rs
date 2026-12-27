//! Identifiers of nodes and changes.

use mdctrl_core::HistoryIdSource;
use mdctrl_protocol::{ChangeId, HistoryNodeId, ValidationError};

use crate::util::Clock;
use crate::workspace::random_hex;

const RANDOM_DIGITS: usize = 8;
/// Longest era that this server accepts. The longest one it makes has 23 characters.
const MAX_ERA: usize = 40;

/// Names a new database: the time in milliseconds and eight random hexadecimal digits.
///
/// Row numbers start again in every database. The era keeps their identifiers apart.
pub(super) fn new_era(clock: &dyn Clock) -> String {
    let millis = clock.now().unix_millis().unwrap_or_default().max(0);
    format!("{millis}{}", random_hex(clock, RANDOM_DIGITS))
}

pub(super) fn is_era(text: &str) -> bool {
    (1..=MAX_ERA).contains(&text.len()) && text.bytes().all(|byte| byte.is_ascii_alphanumeric())
}

/// Identifiers for the next node and the next change.
///
/// One observation makes at most one of each, so core never asks twice.
pub(super) struct NextIds {
    pub node_id: HistoryNodeId,
    pub change_id: ChangeId,
}

impl NextIds {
    pub(super) fn new(era: &str, node: i64, change: i64) -> Result<Self, ValidationError> {
        Ok(Self {
            node_id: HistoryNodeId::new(format!("hn{era}-{node}"))?,
            change_id: ChangeId::new(format!("hc{era}-{change}"))?,
        })
    }
}

impl HistoryIdSource for NextIds {
    fn next_node_id(&mut self) -> HistoryNodeId {
        self.node_id.clone()
    }

    fn next_change_id(&mut self) -> ChangeId {
        self.change_id.clone()
    }
}
