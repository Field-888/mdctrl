//! History service: the answers of the history thread and `history.changed`.

use std::rc::Rc;

use mdctrl_protocol::domain::history::{HistoryChangedEvent, HistoryChangedReason, topics};
use mdctrl_protocol::{DocumentPath, EventScope, Timestamp};

use super::{HistoryAck, HistoryResult, Recorded};
use crate::assembly::{ServiceContext, ServiceSpec};
use crate::dispatch::CommandBody;
use crate::workspace::{SharedState, handle};

/// Answers of the history thread, in the order of the observations.
pub(crate) struct HistoryReport {
    pub acks: Vec<HistoryAck>,
}

impl CommandBody for HistoryReport {
    const NAME: &'static str = "history.report";
}

/// Somebody has looked at a document.
pub(crate) struct ObserveView {
    pub path: DocumentPath,
    pub at: Timestamp,
}

impl CommandBody for ObserveView {
    const NAME: &'static str = "history.observe_view";
}

/// Describes the service. It has no queries yet.
pub(crate) fn service(context: &ServiceContext, state: &SharedState) -> ServiceSpec {
    let (state, events) = (Rc::clone(state), context.links.events.clone());
    ServiceSpec::new("history", move |scope| {
        handle(scope, &state, move |state, report: HistoryReport| {
            for ack in &report.acks {
                if let HistoryResult::Committed(Some(recorded)) = &ack.result {
                    let event = changed(&ack.path, recorded);
                    events.publish(topics::CHANGED, EventScope::Workspace, &event);
                }
            }
            state.on_history(&report.acks);
        })?;
        handle(scope, &state, |state, view: ObserveView| {
            state.observe_view(&view.path, &view.at);
        })
    })
}

fn changed(path: &DocumentPath, recorded: &Recorded) -> HistoryChangedEvent {
    HistoryChangedEvent {
        reason: if recorded.is_new_node {
            HistoryChangedReason::Node
        } else {
            HistoryChangedReason::Change
        },
        path: Some(path.clone()),
        node_id: Some(recorded.node_id.clone()),
        absorbed_node_ids: None,
        archived_node_ids: None,
        provenance_id: None,
        identity_from: None,
        identity_to: None,
        observed_at: recorded.observed_at.clone(),
    }
}
