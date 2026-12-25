//! `document.list`: pages of the published listing.

use mdctrl_core::{ErrorReport, WorkspaceError, validate_document_path};
use mdctrl_protocol::domain::document::{DocumentListReply, DocumentListRequest};
use mdctrl_protocol::validate::validate_path_prefix;
use mdctrl_protocol::{LimitKind, PageInfo, PageRequest};

use super::project;
use crate::dispatch::ServerError;
use crate::workspace::Listing;

/// Cuts one page out of a listing.
pub(super) fn page(
    listing: &Listing,
    request: &DocumentListRequest,
    max_results: u32,
) -> Result<DocumentListReply, ErrorReport> {
    let prefix = request.prefix.as_deref().unwrap_or_default();
    check_prefix(prefix)?;
    check_page(request.page, max_results)?;
    // Paths are sorted by bytes, so those with a common prefix are next to each other.
    let documents = &listing.documents;
    let start = documents.partition_point(|found| found.document.path().as_str() < prefix);
    let matching = documents[start..]
        .partition_point(|found| found.document.path().as_str().starts_with(prefix));
    let matching = &documents[start..start + matching];

    let to_index = |number: u64| usize::try_from(number).unwrap_or(usize::MAX);
    let first = to_index(request.page.offset.into()).min(matching.len());
    let count = to_index(request.page.limit.into()).min(matching.len() - first);
    let end = first + count;
    Ok(DocumentListReply {
        documents: matching[first..end]
            .iter()
            .map(|found| project::summary(&found.document))
            .collect(),
        page: PageInfo {
            truncated: end < matching.len(),
            total: u64::try_from(matching.len()).ok(),
        },
        scan_complete: listing.summary.complete,
        scan_updated_at: listing.summary.updated_at.clone(),
    })
}

/// Refuses pages with more results than clients were told.
pub(crate) fn check_page(page: PageRequest, max_results: u32) -> Result<(), ErrorReport> {
    if page.limit > max_results {
        return Err(ErrorReport::new(ServerError::LimitExceeded {
            kind: LimitKind::ResultCount,
        }));
    }
    Ok(())
}

/// Reports an invalid prefix like an invalid path.
pub(crate) fn check_prefix(prefix: &str) -> Result<(), ErrorReport> {
    if validate_path_prefix(prefix).is_ok() {
        return Ok(());
    }
    // Both rules agree. The path check adds the input only when it is safe to publish.
    validate_document_path(prefix.strip_suffix('/').unwrap_or(prefix))?;
    Err(ErrorReport::new(WorkspaceError::PathRejected {
        path: None,
        reason: "the prefix is not valid".to_owned(),
    }))
}
