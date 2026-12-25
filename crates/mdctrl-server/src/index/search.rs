//! Search service.

use std::sync::Arc;

use mdctrl_core::ErrorReport;
use mdctrl_protocol::LimitKind;
use mdctrl_protocol::domain::search::{SearchFindPrimitive, SearchQueryPrimitive};

use super::{IndexHandle, find, query};
use crate::assembly::{ServiceContext, ServiceSpec};
use crate::dispatch::{Answer, QueryOutput, ServerError};
use crate::document::{check_page, check_prefix};
use crate::logging::Log;

/// Characters of the longest query or pattern.
const MAX_QUERY: usize = 256;

/// Describes the service.
pub(crate) fn search_service(
    context: &ServiceContext,
    index: IndexHandle,
    max_results: u32,
) -> ServiceSpec {
    let config = context.config.clone();
    let log = context.host.log.clone();
    ServiceSpec::new("search", move |scope| {
        let (texts, settings) = (index.clone(), config.clone());
        let (query_log, find_log) = (log.clone(), log);
        scope.query::<SearchQueryPrimitive>(move |query| {
            let request = query.payload;
            check(&request.query, request.path.as_deref())?;
            check_page(request.page, max_results)?;
            let warnings = settings.active().pinyin_warning().into_iter().collect();
            let (index, log) = (texts.clone(), query_log.clone());
            Ok(QueryOutput::Run(Box::new(move |context| {
                let value = index.read(context, |snapshot| {
                    query::search(snapshot, &request, context)
                })?;
                note(&log, &request.query, value.page.total);
                Ok(Answer { value, warnings })
            })))
        })?;
        scope.query::<SearchFindPrimitive>(move |query| {
            let request = query.payload;
            check(&request.pattern, request.path.as_deref())?;
            check_page(request.page, max_results)?;
            let warnings = config.active().pinyin_warning().into_iter().collect();
            let (index, log) = (index.clone(), find_log.clone());
            Ok(QueryOutput::Run(Box::new(move |context| {
                // The table never changes, so the database is not kept from others meanwhile.
                let paths = index.read(context, |snapshot| Ok(Arc::clone(&snapshot.paths)))?;
                let value = find::find(&paths, &request, context)?;
                note(&log, &request.pattern, value.page.total);
                Ok(Answer { value, warnings })
            })))
        })
    })
    .query::<SearchQueryPrimitive>()
    .query::<SearchFindPrimitive>()
}

/// What somebody searches for is not stored anywhere, only how much it is.
fn note(log: &Log, text: &str, total: Option<u64>) {
    let (characters, total) = (text.chars().count(), total.unwrap_or_default());
    log.debug(&format!("{total} hits for {characters} characters"));
}

fn check(text: &str, prefix: Option<&str>) -> Result<(), ErrorReport> {
    if text.chars().nth(MAX_QUERY).is_some() {
        return Err(ErrorReport::new(ServerError::LimitExceeded {
            kind: LimitKind::QueryChars,
        }));
    }
    check_prefix(prefix.unwrap_or_default())
}
