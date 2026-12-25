//! Search service.

use mdctrl_core::ErrorReport;
use mdctrl_protocol::LimitKind;
use mdctrl_protocol::domain::search::{SearchQueryPrimitive, SearchQueryRequest};

use super::{IndexHandle, query};
use crate::assembly::{ServiceContext, ServiceSpec};
use crate::dispatch::{Answer, QueryOutput, ServerError};
use crate::document::check_prefix;

/// Characters of the longest query.
const MAX_QUERY: usize = 256;

/// Describes the service.
pub(crate) fn search_service(
    context: &ServiceContext,
    index: IndexHandle,
    max_results: u32,
) -> ServiceSpec {
    let config = context.config.clone();
    ServiceSpec::new("search", move |scope| {
        scope.query::<SearchQueryPrimitive>(move |query| {
            let request = query.payload;
            check(&request, max_results)?;
            let warnings = config.active().pinyin_warning().into_iter().collect();
            let index = index.clone();
            Ok(QueryOutput::Run(Box::new(move |context| {
                let value = index.read(context, |snapshot| {
                    query::search(snapshot, &request, context)
                })?;
                Ok(Answer { value, warnings })
            })))
        })
    })
    .query::<SearchQueryPrimitive>()
}

fn check(request: &SearchQueryRequest, max_results: u32) -> Result<(), ErrorReport> {
    let is_long = request.query.chars().nth(MAX_QUERY).is_some();
    let exceeded = if is_long {
        Some(LimitKind::QueryChars)
    } else {
        (request.page.limit > max_results).then_some(LimitKind::ResultCount)
    };
    if let Some(kind) = exceeded {
        return Err(ErrorReport::new(ServerError::LimitExceeded { kind }));
    }
    check_prefix(request.path.as_deref().unwrap_or_default())
}
