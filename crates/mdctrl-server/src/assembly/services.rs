//! Services of the product and the primitives they answer.

use mdctrl_core::ErrorReport;

use super::catalog::ServiceSpec;
use super::options::StartupMode;
use super::start::{LIMITS, ServiceContext};
use crate::{document, history, index, workspace};

/// Builds the services in registration order.
pub(super) fn build_services(mut context: ServiceContext) -> Result<Vec<ServiceSpec>, ErrorReport> {
    let state = workspace::start(&mut context)?;
    let index = index::start(&mut context, &state)?;
    let mut services = vec![workspace::service(&context, &state)];
    if context.mode == StartupMode::Full {
        services.push(document::service(
            &context,
            &state,
            &LIMITS,
            index.handle.clone(),
        ));
        services.push(history::service(&context, &state));
        if let Some(handle) = index.handle.clone() {
            services.push(index::search_service(&context, handle, LIMITS.max_results));
        }
    }
    services.push(index::service(index));
    Ok(services)
}
