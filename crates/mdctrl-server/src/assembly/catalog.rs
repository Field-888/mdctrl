//! Catalog of the primitives offered in one run.

use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, BTreeSet};

use mdctrl_core::{
    Bus, BusError, BusEvent, CommandId, ErrorReport, EventPublisher, EventTopic, QueryId,
    Registrar, Registration, Service, ServiceId,
};
use mdctrl_protocol::domain::index::IndexStatusPrimitive;
use mdctrl_protocol::domain::workspace::WorkspaceStatusPrimitive;
use mdctrl_protocol::domain::{document, index, search, workspace};
use mdctrl_protocol::{Execution, Primitive, PrimitiveId, PrimitiveRegistry, runtime};

use super::options::StartupMode;
use super::route::{JobRoute, ProtocolJob, ProtocolQuery, QueryRoute, Route};
use crate::dispatch::{CommandBody, Internal, QueryOutput, ReportError, internal};

/// Routes by primitive.
pub(crate) type RouteTable = BTreeMap<PrimitiveId, Box<dyn Route>>;

/// Kind of every handler that was registered for a primitive. The bus keeps queries and commands
/// apart, so it accepts one of each under the same name.
type Handlers = BTreeMap<PrimitiveId, Vec<Execution>>;

type Register = Box<dyn FnOnce(&mut RegistrationScope<'_, '_>) -> Result<(), BusError>>;

/// What one service contributes: its routes and its bus handlers.
///
/// Both are declared separately and compared at startup, so a primitive without a handler, or a
/// handler that nobody can reach, stops the server instead of failing single requests.
pub(crate) struct ServiceSpec {
    id: &'static str,
    routes: Vec<(PrimitiveId, Box<dyn Route>)>,
    register: Register,
}

impl ServiceSpec {
    pub(crate) fn new(
        id: &'static str,
        register: impl FnOnce(&mut RegistrationScope<'_, '_>) -> Result<(), BusError> + 'static,
    ) -> Self {
        Self {
            id,
            routes: Vec::new(),
            register: Box::new(register),
        }
    }

    /// Adds the route of an `Execution::Unary` primitive.
    pub(crate) fn query<P: Primitive + 'static>(mut self) -> Self {
        let route = Box::new(QueryRoute::<P>::new());
        self.routes.push((P::descriptor().id.clone(), route));
        self
    }

    /// Adds the route of an `Execution::Job` primitive.
    #[cfg_attr(not(test), expect(dead_code, reason = "called by index jobs, SV-15"))]
    pub(crate) fn job<P: Primitive + 'static>(mut self) -> Self {
        let route = Box::new(JobRoute::<P>::new());
        self.routes.push((P::descriptor().id.clone(), route));
        self
    }
}

/// Registers handlers and records which protocol primitives they serve.
///
/// Handlers return an [`ErrorReport`]. The bus accepts single errors only, so the report is
/// wrapped here and nowhere else.
pub(crate) struct RegistrationScope<'a, 'bus> {
    registrar: &'a mut Registrar<'bus>,
    primitives: &'a mut Handlers,
}

impl RegistrationScope<'_, '_> {
    /// Handles a query primitive.
    pub(crate) fn query<P: Primitive + 'static>(
        &mut self,
        handler: impl Fn(ProtocolQuery<P>) -> Result<QueryOutput<P::Reply>, ErrorReport> + 'static,
    ) -> Result<(), BusError> {
        let id = &P::descriptor().id;
        self.registrar.register_query(
            QueryId::new(id.as_ref())?,
            move |query: ProtocolQuery<P>| handler(query).map_err(wrap),
        )?;
        self.record(id, Execution::Unary);
        Ok(())
    }

    /// Handles a job primitive. The handler queues the work and returns at once.
    #[cfg_attr(not(test), expect(dead_code, reason = "called by index jobs, SV-15"))]
    pub(crate) fn job<P: Primitive + 'static>(
        &mut self,
        mut handler: impl FnMut(ProtocolJob<P>) -> Result<P::Reply, ErrorReport> + 'static,
    ) -> Result<(), BusError> {
        let id = &P::descriptor().id;
        self.registrar
            .register_command(CommandId::new(id.as_ref())?, move |job: ProtocolJob<P>| {
                handler(job).map_err(wrap)
            })?;
        self.record(id, Execution::Job);
        Ok(())
    }

    fn record(&mut self, id: &PrimitiveId, execution: Execution) {
        self.primitives
            .entry(id.clone())
            .or_default()
            .push(execution);
    }

    /// Handles a command that only the server itself issues.
    pub(crate) fn command<T: CommandBody>(
        &mut self,
        mut handler: impl FnMut(T) -> Result<(), ErrorReport> + 'static,
    ) -> Result<(), BusError> {
        self.registrar
            .register_command(CommandId::new(T::NAME)?, move |command: Internal<T>| {
                handler(command.body).map_err(wrap)
            })
    }

    /// Subscribes to an event of any service.
    #[cfg_attr(not(test), expect(dead_code, reason = "called by the pipeline, SV-05"))]
    pub(crate) fn event<E: BusEvent + 'static>(
        &mut self,
        topic: &str,
        handler: impl Fn(&E) + 'static,
    ) -> Result<(), BusError> {
        self.registrar
            .register_event(EventTopic::new(topic)?, handler)
    }

    /// Returns a handle that publishes events after the current command succeeded.
    #[cfg_attr(not(test), expect(dead_code, reason = "called by the pipeline, SV-05"))]
    pub(crate) fn publisher(&self) -> EventPublisher {
        self.registrar.publisher()
    }
}

fn wrap(report: ErrorReport) -> BusError {
    BusError::handler(ReportError(report))
}

/// Adapts a [`ServiceSpec`] to the registration trait of core, which runs once.
struct Registering<'a> {
    id: ServiceId,
    register: Cell<Option<Register>>,
    primitives: RefCell<&'a mut Handlers>,
}

impl Service for Registering<'_> {
    fn id(&self) -> ServiceId {
        self.id.clone()
    }

    fn register(&self, mut registrar: Registrar<'_>) -> Result<Registration, BusError> {
        let register = self.register.take().ok_or(BusError::InvalidRegistration)?;
        register(&mut RegistrationScope {
            registrar: &mut registrar,
            primitives: *self.primitives.borrow_mut(),
        })?;
        Ok(registrar.finish())
    }
}

/// Registers the services in order and checks that catalog, routes and handlers agree.
pub(crate) fn register_services(
    bus: &mut Bus,
    services: Vec<ServiceSpec>,
    catalog: &PrimitiveRegistry,
) -> Result<RouteTable, ErrorReport> {
    let mut routes = RouteTable::new();
    let mut handled = Handlers::new();
    let mut problems = Vec::new();
    for service in services {
        bus.register_service(&Registering {
            id: ServiceId::new(service.id).map_err(ErrorReport::new)?,
            register: Cell::new(Some(service.register)),
            primitives: RefCell::new(&mut handled),
        })?;
        for (id, route) in service.routes {
            if routes.contains_key(&id) {
                problems.push(format!("{id} has two routes"));
            }
            routes.insert(id, route);
        }
    }
    // Every handler is known now.
    bus.close();

    let declared = service_primitives(catalog);
    let all: BTreeSet<_> = declared
        .keys()
        .chain(routes.keys())
        .chain(handled.keys())
        .collect();
    for id in all {
        let missing: Vec<_> = [
            (declared.contains_key(id), "descriptor"),
            (routes.contains_key(id), "route"),
            (handled.contains_key(id), "handler"),
        ]
        .into_iter()
        .filter_map(|(is_present, part)| (!is_present).then_some(part))
        .collect();
        if !missing.is_empty() {
            problems.push(format!("{id} has no {}", missing.join(" and no ")));
        }
        if let (Some(execution), Some(route)) = (declared.get(id), routes.get(id))
            && route.is_read_only() != (*execution == Execution::Unary)
        {
            problems.push(format!("{id} has a route of another kind"));
        }
        let handlers = handled.get(id).map(Vec::as_slice).unwrap_or_default();
        if handlers.len() > 1 {
            problems.push(format!("{id} has two handlers"));
        }
        if let (Some(execution), [handler]) = (declared.get(id), handlers)
            && handler != execution
        {
            problems.push(format!("{id} has a handler of another kind"));
        }
    }
    if problems.is_empty() {
        Ok(routes)
    } else {
        Err(internal(format!(
            "the primitive catalog is inconsistent: {}",
            problems.join(", ")
        )))
    }
}

/// Primitives that need a service. The transport answers the others itself.
pub(crate) fn service_primitives(catalog: &PrimitiveRegistry) -> BTreeMap<PrimitiveId, Execution> {
    catalog
        .descriptors()
        .filter(|descriptor| !is_control(&descriptor.id))
        .map(|descriptor| (descriptor.id.clone(), descriptor.execution))
        .collect()
}

fn is_control(id: &PrimitiveId) -> bool {
    runtime::descriptors()
        .iter()
        .any(|descriptor| descriptor.id == *id)
}

/// Registers every control primitive and the service primitives of `mode`.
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
