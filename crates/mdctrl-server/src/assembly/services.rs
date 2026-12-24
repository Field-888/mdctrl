//! Services of the product and the primitives they answer.

use mdctrl_core::ErrorReport;

use super::catalog::ServiceSpec;
use super::options::StartupMode;
use super::start::{LIMITS, ServiceContext};
use crate::{document, workspace};

/// Service primitives with a complete implementation. The server starts only when this covers the
/// whole catalog of the requested mode.
///
/// `document.list` works, but it is missing here until SV-05 supplies titles and tags.
pub(super) const IMPLEMENTED: &[&str] = &["workspace.status"];

/// Builds the services in registration order.
pub(super) fn build_services(context: ServiceContext) -> Result<Vec<ServiceSpec>, ErrorReport> {
    let state = workspace::start(&context)?;
    let mut services = vec![workspace::service(&context, &state)];
    if context.mode == StartupMode::Full {
        services.push(document::service(&state, LIMITS.max_results));
    }
    Ok(services)
}
