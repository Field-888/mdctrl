//! Table of in-flight requests, their slots and idempotency records.

use std::collections::{HashMap, VecDeque};

use mdctrl_protocol::runtime::RuntimeLimits;
use mdctrl_protocol::{PrimitiveId, Reply, RequestId, Value, WireResponse};

/// Most completed idempotency results kept for one session.
const MAX_IDEMPOTENCY_RESULTS: usize = 64;

/// State of one request slot.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum SlotState {
    /// Accepted by the endpoint, no reply yet.
    Dispatched,
    /// The reply is queued in `responses`, not taken by the client yet.
    Completed,
    /// `request_wait` gave up. A later reply is dropped and releases the slot.
    Abandoned,
}

struct InFlightRequest {
    primitive: PrimitiveId,
    state: SlotState,
    /// Present only when this request owns the idempotency record.
    idempotency_key: Option<String>,
    idempotency_owned: bool,
}

enum IdempotencyEntry {
    InProgress(RequestId),
    Done(Reply<Value>),
}

/// What a repeated idempotency key refers to.
pub(super) enum IdempotencyLookup {
    None,
    InProgress,
    Done(Reply<Value>),
}

/// Requests and replies of one session.
pub(super) struct RequestTable {
    inflight: HashMap<RequestId, InFlightRequest>,
    idempotency: HashMap<(PrimitiveId, String), IdempotencyEntry>,
    completed_order: VecDeque<(PrimitiveId, String)>,
    responses: VecDeque<WireResponse>,
    max_inflight: usize,
}

impl RequestTable {
    pub(super) fn new(limits: RuntimeLimits) -> Self {
        Self {
            inflight: HashMap::new(),
            idempotency: HashMap::new(),
            completed_order: VecDeque::new(),
            responses: VecDeque::new(),
            max_inflight: limits.max_inflight_requests as usize,
        }
    }

    pub(super) fn contains(&self, id: &RequestId) -> bool {
        self.inflight.contains_key(id)
    }

    pub(super) fn is_full(&self) -> bool {
        self.inflight.len() >= self.max_inflight
    }

    pub(super) fn is_dispatched(&self, id: &RequestId) -> bool {
        self.inflight
            .get(id)
            .is_some_and(|request| request.state == SlotState::Dispatched)
    }

    pub(super) fn register(&mut self, id: RequestId, primitive: PrimitiveId) {
        self.inflight.insert(
            id,
            InFlightRequest {
                primitive,
                state: SlotState::Dispatched,
                idempotency_key: None,
                idempotency_owned: false,
            },
        );
    }

    pub(super) fn lookup_idempotency(
        &self,
        primitive: &PrimitiveId,
        key: &str,
    ) -> IdempotencyLookup {
        match self.idempotency.get(&(primitive.clone(), key.to_owned())) {
            None => IdempotencyLookup::None,
            Some(IdempotencyEntry::InProgress(_)) => IdempotencyLookup::InProgress,
            Some(IdempotencyEntry::Done(reply)) => IdempotencyLookup::Done(reply.clone()),
        }
    }

    pub(super) fn claim_idempotency(
        &mut self,
        id: &RequestId,
        primitive: &PrimitiveId,
        key: String,
    ) {
        self.idempotency.insert(
            (primitive.clone(), key.clone()),
            IdempotencyEntry::InProgress(id.clone()),
        );
        if let Some(request) = self.inflight.get_mut(id) {
            request.idempotency_key = Some(key);
            request.idempotency_owned = true;
        }
    }

    /// Marks a dispatched request as abandoned. Returns whether it was dispatched.
    pub(super) fn mark_abandoned(&mut self, id: &RequestId) -> bool {
        match self.inflight.get_mut(id) {
            Some(request) if request.state == SlotState::Dispatched => {
                request.state = SlotState::Abandoned;
                true
            }
            _ => false,
        }
    }

    /// Completes a request slot. Replies to abandoned requests are dropped.
    pub(super) fn complete(&mut self, id: &RequestId, response: WireResponse) -> bool {
        let Some(request) = self.inflight.get(id) else {
            return false;
        };
        let state = request.state;
        let owned = request.idempotency_owned;
        let primitive = request.primitive.clone();
        let key = request.idempotency_key.clone();
        if owned && let Some(key) = key {
            if response.reply.error().is_some_and(|error| error.retryable) {
                self.remove_in_progress(&primitive, &key, id);
            } else {
                self.store_done(primitive, key, response.reply.clone());
            }
        }
        match state {
            SlotState::Dispatched => {
                if let Some(request) = self.inflight.get_mut(id) {
                    request.state = SlotState::Completed;
                }
                self.responses.push_back(response);
                true
            }
            SlotState::Abandoned => {
                self.inflight.remove(id);
                false
            }
            SlotState::Completed => false,
        }
    }

    pub(super) fn pop_response(&mut self) -> Option<WireResponse> {
        let response = self.responses.pop_front()?;
        if let Some(request) = self.inflight.get(&response.id)
            && request.state == SlotState::Completed
        {
            self.inflight.remove(&response.id);
        }
        Some(response)
    }

    /// Removes and returns the reply with `id`, keeping the order of all others.
    pub(super) fn take_response(&mut self, id: &RequestId) -> Option<WireResponse> {
        let index = self
            .responses
            .iter()
            .position(|response| response.id == *id)?;
        let response = self.responses.remove(index)?;
        if let Some(request) = self.inflight.get(id)
            && request.state == SlotState::Completed
        {
            self.inflight.remove(id);
        }
        Some(response)
    }

    pub(super) fn clear(&mut self) {
        self.inflight.clear();
        self.idempotency.clear();
        self.completed_order.clear();
        self.responses.clear();
    }

    fn remove_in_progress(&mut self, primitive: &PrimitiveId, key: &str, id: &RequestId) {
        let map_key = (primitive.clone(), key.to_owned());
        let matches = matches!(
            self.idempotency.get(&map_key),
            Some(IdempotencyEntry::InProgress(owner)) if owner == id
        );
        if matches {
            self.idempotency.remove(&map_key);
        }
    }

    fn store_done(&mut self, primitive: PrimitiveId, key: String, reply: Reply<Value>) {
        let map_key = (primitive, key);
        self.idempotency
            .insert(map_key.clone(), IdempotencyEntry::Done(reply));
        self.completed_order.push_back(map_key);
        while self.completed_order.len() > MAX_IDEMPOTENCY_RESULTS {
            let Some(oldest) = self.completed_order.pop_front() else {
                break;
            };
            if matches!(
                self.idempotency.get(&oldest),
                Some(IdempotencyEntry::Done(_))
            ) {
                self.idempotency.remove(&oldest);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use mdctrl_protocol::ByteSize;
    use mdctrl_protocol::runtime::RuntimeLimits;

    use super::*;

    fn limits(max_inflight_requests: u32) -> RuntimeLimits {
        RuntimeLimits {
            max_message_bytes: ByteSize(1024 * 1024),
            max_inflight_requests,
            max_event_queue: 16,
            max_results: 100,
            max_view_lines: 100,
        }
    }

    #[test]
    fn completed_idempotency_results_keep_the_latest_64() {
        let mut table = RequestTable::new(limits(128));
        let primitive = PrimitiveId::new("test.op").unwrap();
        table.register(RequestId::new("busy").unwrap(), primitive.clone());
        table.claim_idempotency(
            &RequestId::new("busy").unwrap(),
            &primitive,
            "busy".to_owned(),
        );
        for number in 0..65 {
            let id = RequestId::new(format!("r-{number}")).unwrap();
            table.register(id.clone(), primitive.clone());
            table.claim_idempotency(&id, &primitive, format!("key-{number}"));
            let response = WireResponse {
                id: id.clone(),
                primitive: primitive.clone(),
                meta: None,
                reply: Reply::success(Value::Integer(number)),
            };
            table.complete(&id, response);
            table.pop_response();
        }
        assert!(matches!(
            table.lookup_idempotency(&primitive, "key-0"),
            IdempotencyLookup::None
        ));
        assert!(matches!(
            table.lookup_idempotency(&primitive, "key-1"),
            IdempotencyLookup::Done(_)
        ));
        assert!(matches!(
            table.lookup_idempotency(&primitive, "busy"),
            IdempotencyLookup::InProgress
        ));
    }
}
