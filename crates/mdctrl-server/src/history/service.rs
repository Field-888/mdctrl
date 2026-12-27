//! History service: the answers of the history thread and `history.changed`.

use std::rc::Rc;

use mdctrl_protocol::domain::history::{HistoryChangedEvent, HistoryChangedReason, topics};
use mdctrl_protocol::{DocumentPath, EventScope, Timestamp};

use super::{HistoryAck, HistoryNotice, HistoryResult, Recorded};
use crate::assembly::{ServiceContext, ServiceSpec};
use crate::dispatch::CommandBody;
use crate::workspace::{SharedState, handle};

/// Answers of the history thread, in the order of the observations.
pub(crate) struct HistoryReport {
    pub acks: Vec<HistoryAck>,
    pub notice: Option<HistoryNotice>,
}

impl CommandBody for HistoryReport {
    const NAME: &'static str = "history.report";
}

/// Timer: tries again to record what is missing.
pub(crate) struct ReplayLagged;

impl CommandBody for ReplayLagged {
    const NAME: &'static str = "history.replay_lagged";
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
            state.on_history(&report.acks, report.notice);
        })?;
        handle(scope, &state, |state, _: ReplayLagged| {
            state.replay_history();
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
