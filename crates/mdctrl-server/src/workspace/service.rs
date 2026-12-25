//! Workspace service: status, scans and the document list behind them.

use std::cell::RefCell;
use std::collections::BTreeSet;
use std::rc::Rc;

use mdctrl_core::{BusError, ConfigWarningKind, ErrorReport};
use mdctrl_protocol::Warning;
use mdctrl_protocol::domain::history::warnings::LAGGED;
use mdctrl_protocol::domain::workspace::{self as wire, WorkspaceStatus, WorkspaceStatusPrimitive};

use super::Reconcile;
use super::config::{ConfigRead, ConfigStore};
use super::open::wire_state;
use super::refresh::{Configure, Poll, ReadAll, ReadHinted, Rescan};
use super::scan::{ScanBatch, ScanConfirmed, ScanFinished};
use super::state::{
    CompareHistory, Demand, PublishLate, ReadDone, RefreshListing, RetryReads, WorkspaceState,
    wire_layer,
};
use super::watch::WatchHints;
use crate::assembly::{RegistrationScope, ServiceContext, ServiceSpec};
use crate::dispatch::{Answer, CommandBody, QueryOutput, redact_key_path};
use crate::model::{ModelRequest, ParseDone};

/// Workspace state shared by the services on the dispatcher thread.
pub(crate) type SharedState = Rc<RefCell<WorkspaceState>>;

/// Describes the service. The state is started already.
pub(crate) fn service(context: &ServiceContext, state: &SharedState) -> ServiceSpec {
    let status = WorkspaceStatus {
        workspace_id: context.workspace.id().clone(),
        schema_version: context.workspace.schema_version(),
        state: wire_state(context.workspace.state()),
        display_name: context.display_name.clone(),
        config_summary: config_summary(&context.config),
        scan_summary: state.borrow().summary(),
        lock: Some(context.lock.clone()),
    };
    let state = Rc::clone(state);
    let config = context.config.clone();
    ServiceSpec::new("workspace", move |scope| {
        let shared = Rc::clone(&state);
        scope.query::<WorkspaceStatusPrimitive>(move |_| {
            let status = WorkspaceStatus {
                scan_summary: shared.borrow().summary(),
                config_summary: config_summary(&config),
                ..status.clone()
            };
            let mut warnings: Vec<_> = config.active().pinyin_warning().into_iter().collect();
            if shared.borrow().is_history_behind() {
                warnings.push(Warning {
                    code: LAGGED,
                    message: "some changes are not recorded in the history yet".to_owned(),
                    details: None,
                });
            }
            Ok(QueryOutput::Ready(Answer {
                value: status,
                warnings,
            }))
        })?;
        handle(scope, &state, |state, _: Reconcile| state.scan())?;
        handle(scope, &state, |state, _: Poll| state.scan())?;
        handle(scope, &state, |state, _: Rescan| state.scan())?;
        handle(scope, &state, |state, _: ReadAll| state.read_all())?;
        handle(scope, &state, |state, _: ReadHinted| state.read_hinted())?;
        handle(scope, &state, |state, _: Configure| state.configure())?;
        handle(scope, &state, |state, hints: WatchHints| {
            state.on_hints(hints);
        })?;
        handle(scope, &state, |state, read: ConfigRead| {
            state.on_config(read);
        })?;
        handle(scope, &state, |state, batch: ScanBatch| {
            state.on_batch(batch);
        })?;
        handle(scope, &state, |state, finished: ScanFinished| {
            state.on_finished(finished);
        })?;
        handle(scope, &state, |state, confirmed: ScanConfirmed| {
            state.on_confirmed(confirmed);
        })?;
        handle(scope, &state, |state, done: ReadDone| state.on_read(done))?;
        handle(scope, &state, |state, done: ParseDone| {
            state.on_parsed(done);
        })?;
        handle(scope, &state, |state, demand: Demand| {
            state.demand(&demand.path);
        })?;
        handle(scope, &state, |state, request: ModelRequest| {
            state.request_model(request);
        })?;
        handle(scope, &state, |state, _: RetryReads| state.retry_reads())?;
        handle(scope, &state, |state, _: PublishLate| state.publish_late())?;
        handle(scope, &state, |state, _: CompareHistory| {
            state.compare_history();
        })?;
        handle(scope, &state, |state, _: RefreshListing| {
            state.refresh_listing();
        })
    })
    .query::<WorkspaceStatusPrimitive>()
}

/// Registers a command that changes the state, and publishes the changes that it leads to.
pub(crate) fn handle<T: CommandBody>(
    scope: &mut RegistrationScope<'_, '_>,
    state: &SharedState,
    action: impl Fn(&mut WorkspaceState, T) + 'static,
) -> Result<(), BusError> {
    let state = Rc::clone(state);
    let publisher = scope.publisher();
    scope.command(move |command: T| {
        let mut state = state.borrow_mut();
        action(&mut state, command);
        for changed in state.take_changed() {
            publisher.publish(changed);
        }
        if let Some(completed) = state.take_completed() {
            publisher.publish(completed);
        }
        Ok(())
    })
}

fn config_summary(store: &ConfigStore) -> wire::ConfigSummary {
    let config = store.active();
    let layers = &config.effective.layers;
    let sections: BTreeSet<_> = layers
        .iter()
        .flat_map(|layer| layer.values.keys())
        .collect();
    let warnings = config.warnings.iter().map(|warning| wire::ConfigWarning {
        layer: wire_layer(warning.layer),
        // A key can be an absolute path by mistake, and the status is sent to every client.
        key_path: redact_key_path(&warning.key_path),
        kind: match warning.kind {
            ConfigWarningKind::UnknownKey => wire::ConfigWarningKind::UnknownKey,
            ConfigWarningKind::SuspectedCredential => wire::ConfigWarningKind::SuspectedCredential,
        },
        message: None,
    });
    let failure = store.failure().map(|failure| wire::ConfigWarning {
        layer: wire_layer(failure.layer),
        key_path: failure.key_path,
        kind: wire::ConfigWarningKind::ReloadFailed,
        message: Some(failure.message),
    });
    wire::ConfigSummary {
        sections: sections
            .into_iter()
            .map(|section| redact_key_path(section))
            .collect(),
        warnings: failure.into_iter().chain(warnings).collect(),
    }
}

/// Starts the state that [`service`] and the document service share.
pub(crate) fn start(context: &mut ServiceContext) -> Result<SharedState, ErrorReport> {
    Ok(Rc::new(RefCell::new(WorkspaceState::start(context)?)))
}
