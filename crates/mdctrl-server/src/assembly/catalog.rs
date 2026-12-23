//! Catalog of the primitives offered in one run.

use mdctrl_core::ErrorReport;
use mdctrl_protocol::domain::index::IndexStatusPrimitive;
use mdctrl_protocol::domain::workspace::WorkspaceStatusPrimitive;
use mdctrl_protocol::domain::{document, index, search, workspace};
use mdctrl_protocol::{Primitive, PrimitiveRegistry, runtime};

use super::options::StartupMode;
use crate::dispatch::internal;

/// Registers every control primitive and the service primitives of `mode`.
///
/// SV-03 compares the service part with the routes and the bus registrations at startup.
pub(crate) fn build_catalog(mode: StartupMode) -> Result<PrimitiveRegistry, ErrorReport> {
    let inspected = [
        &WorkspaceStatusPrimitive::descriptor().id,
        &IndexStatusPrimitive::descriptor().id,
    ];
    let services = [
        workspace::descriptors(),
        document::descriptors(),
        search::descriptors(),
        index::descriptors(),
    ]
    .into_iter()
    .flatten()
    .filter(|descriptor| match mode {
        StartupMode::Full => true,
        StartupMode::Inspect => inspected.contains(&&descriptor.id),
    });
    let mut registry = PrimitiveRegistry::new();
    for descriptor in runtime::descriptors().iter().chain(services) {
        registry.register((*descriptor).clone()).map_err(internal)?;
    }
    Ok(registry)
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use super::*;

    fn ids(mode: StartupMode) -> BTreeSet<String> {
        let catalog = build_catalog(mode).unwrap();
        catalog
            .descriptors()
            .map(|descriptor| descriptor.id.to_string())
            .collect()
    }

    #[test]
    fn full_mode_offers_every_mvp1_primitive() {
        let expected = [
            "document.backlinks",
            "document.links",
            "document.list",
            "document.metadata",
            "document.outline",
            "document.view",
            "index.rebuild",
            "index.status",
            "index.update",
            "runtime.cancel",
            "runtime.catalog",
            "runtime.hello",
            "runtime.job.cancel",
            "runtime.job.status",
            "runtime.ping",
            "runtime.status",
            "runtime.subscribe",
            "runtime.unsubscribe",
            "search.find",
            "search.query",
            "workspace.status",
        ];
        assert_eq!(ids(StartupMode::Full), expected.map(String::from).into());
    }

    #[test]
    fn inspect_mode_keeps_control_and_two_status_primitives() {
        let full = ids(StartupMode::Full);
        let mut expected: BTreeSet<_> = full
            .into_iter()
            .filter(|id| id.starts_with("runtime."))
            .collect();
        assert_eq!(expected.len(), 9);
        expected.extend(["index.status".to_owned(), "workspace.status".to_owned()]);
        assert_eq!(ids(StartupMode::Inspect), expected);
    }
}
