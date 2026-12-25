//! Search service.

use std::sync::Arc;

use mdctrl_core::ErrorReport;
use mdctrl_protocol::LimitKind;
use mdctrl_protocol::domain::search::{SearchFindPrimitive, SearchQueryPrimitive};

use super::{IndexHandle, find, query};
use crate::assembly::{ServiceContext, ServiceSpec};
use crate::dispatch::{Answer, QueryOutput, ServerError};
use crate::document::{check_page, check_prefix};

/// Characters of the longest query or pattern.
const MAX_QUERY: usize = 256;

/// Describes the service.
pub(crate) fn search_service(
    context: &ServiceContext,
    index: IndexHandle,
    max_results: u32,
) -> ServiceSpec {
    let config = context.config.clone();
    ServiceSpec::new("search", move |scope| {
        let (texts, settings) = (index.clone(), config.clone());
        scope.query::<SearchQueryPrimitive>(move |query| {
            let request = query.payload;
            check(&request.query, request.path.as_deref())?;
            check_page(request.page, max_results)?;
            let warnings = settings.active().pinyin_warning().into_iter().collect();
            let index = texts.clone();
            Ok(QueryOutput::Run(Box::new(move |context| {
                let value = index.read(context, |snapshot| {
                    query::search(snapshot, &request, context)
                })?;
                Ok(Answer { value, warnings })
            })))
        })?;
        scope.query::<SearchFindPrimitive>(move |query| {
            let request = query.payload;
            check(&request.pattern, request.path.as_deref())?;
            check_page(request.page, max_results)?;
            let warnings = config.active().pinyin_warning().into_iter().collect();
            let index = index.clone();
            Ok(QueryOutput::Run(Box::new(move |context| {
                // The table never changes, so the database is not kept from others meanwhile.
                let paths = index.read(context, |snapshot| Ok(Arc::clone(&snapshot.paths)))?;
                let value = find::find(&paths, &request, context)?;
                Ok(Answer { value, warnings })
            })))
        })
    })
    .query::<SearchQueryPrimitive>()
    .query::<SearchFindPrimitive>()
}

fn check(text: &str, prefix: Option<&str>) -> Result<(), ErrorReport> {
    if text.chars().nth(MAX_QUERY).is_some() {
        return Err(ErrorReport::new(ServerError::LimitExceeded {
            kind: LimitKind::QueryChars,
        }));
    }
    check_prefix(prefix.unwrap_or_default())
}
