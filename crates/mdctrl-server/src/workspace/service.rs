//! Workspace service: status, scans and the document list behind them.

use std::cell::RefCell;
use std::collections::BTreeSet;
use std::rc::Rc;

use mdctrl_core::{ConfigLayerKind, ConfigWarningKind, ErrorReport};
use mdctrl_protocol::domain::workspace::{self as wire, WorkspaceStatus, WorkspaceStatusPrimitive};

use super::Reconcile;
use super::config::ActiveConfig;
use super::open::wire_state;
use super::scan::{ScanBatch, ScanConfirmed, ScanFinished};
use super::state::{ReadDone, RefreshListing, RetryReads, WorkspaceState};
use crate::assembly::{ServiceContext, ServiceSpec};
use crate::dispatch::{QueryOutput, redact_key_path};

/// Workspace state shared by the services on the dispatcher thread.
pub(crate) type SharedState = Rc<RefCell<WorkspaceState>>;

/// Describes the service. The state is started already.
pub(crate) fn service(context: &ServiceContext, state: &SharedState) -> ServiceSpec {
    let status = WorkspaceStatus {
        workspace_id: context.workspace.id().clone(),
        schema_version: context.workspace.schema_version(),
        state: wire_state(context.workspace.state()),
        display_name: context.display_name.clone(),
        config_summary: config_summary(context.config.active()),
        scan_summary: state.borrow().summary(),
        lock: Some(context.lock.clone()),
    };
    let state = Rc::clone(state);
    ServiceSpec::new("workspace", move |scope| {
        let shared = Rc::clone(&state);
        scope.query::<WorkspaceStatusPrimitive>(move |_| {
            let status = WorkspaceStatus {
                scan_summary: shared.borrow().summary(),
                ..status.clone()
            };
            Ok(QueryOutput::Ready(status.into()))
        })?;
        let on = |state: &SharedState| Rc::clone(state);
        let shared = on(&state);
        scope.command(move |_: Reconcile| {
            shared.borrow_mut().scan();
            Ok(())
        })?;
        let shared = on(&state);
        scope.command(move |batch: ScanBatch| {
            shared.borrow_mut().on_batch(batch);
            Ok(())
        })?;
        let shared = on(&state);
        scope.command(move |finished: ScanFinished| {
            shared.borrow_mut().on_finished(finished);
            Ok(())
        })?;
        let shared = on(&state);
        scope.command(move |confirmed: ScanConfirmed| {
            shared.borrow_mut().on_confirmed(confirmed);
            Ok(())
        })?;
        let shared = on(&state);
        scope.command(move |done: ReadDone| {
            shared.borrow_mut().on_read(done);
            Ok(())
        })?;
        let shared = on(&state);
        scope.command(move |_: RetryReads| {
            shared.borrow_mut().retry_reads();
            Ok(())
        })?;
        scope.command(move |_: RefreshListing| {
            state.borrow_mut().refresh_listing();
            Ok(())
        })
    })
    .query::<WorkspaceStatusPrimitive>()
}

fn config_summary(config: &ActiveConfig) -> wire::ConfigSummary {
    let layers = &config.effective.layers;
    let sections: BTreeSet<_> = layers
        .iter()
        .flat_map(|layer| layer.values.keys())
        .collect();
    let warnings = config.warnings.iter().map(|warning| wire::ConfigWarning {
        layer: match warning.layer {
            ConfigLayerKind::Shared => wire::ConfigLayerKind::Shared,
            ConfigLayerKind::Local => wire::ConfigLayerKind::Local,
        },
        // A key can be an absolute path by mistake, and the status is sent to every client.
        key_path: redact_key_path(&warning.key_path),
        kind: match warning.kind {
            ConfigWarningKind::UnknownKey => wire::ConfigWarningKind::UnknownKey,
            ConfigWarningKind::SuspectedCredential => wire::ConfigWarningKind::SuspectedCredential,
        },
        message: None,
    });
    wire::ConfigSummary {
        sections: sections
            .into_iter()
            .map(|section| redact_key_path(section))
            .collect(),
        warnings: warnings.collect(),
    }
}

/// Starts the state that [`service`] and the document service share.
pub(crate) fn start(context: &ServiceContext) -> Result<SharedState, ErrorReport> {
    Ok(Rc::new(RefCell::new(WorkspaceState::start(context)?)))
}
