//! Services of the product and the primitives they answer.

use mdctrl_core::ErrorReport;

use super::catalog::ServiceSpec;
use super::start::ServiceContext;

/// Service primitives with a real implementation. The server starts only when this covers the
/// whole catalog of the requested mode.
pub(super) const IMPLEMENTED: &[&str] = &[];

/// Builds the services in registration order.
pub(super) fn build_services(context: ServiceContext) -> Result<Vec<ServiceSpec>, ErrorReport> {
    drop(context);
    Ok(Vec::new())
}
