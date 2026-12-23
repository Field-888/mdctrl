//! Full-text search and path lookup.

use serde::{Deserialize, Serialize};

use crate::base::{
    Access, DocumentPath, Execution, IndexVersion, PageInfo, PageRequest, SourceSpan,
};
use crate::error::{LimitKind, Validate, ValidationError, always_valid};
use crate::ids::{ErrorCode, PayloadType, PrimitiveId};
use crate::registry::{DescriptorSpec, primitives};
use crate::value::check_float;

/// Request of `search.query`.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct SearchQueryRequest {
    /// Query text.
    pub query: String,
    /// Byte prefix of the paths to search. Checked with
    /// [`validate_path_prefix`](crate::validate::validate_path_prefix), not by [`Validate`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    /// Requested page.
    pub page: PageRequest,
}

/// Reply of `search.query`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SearchQueryReply {
    /// Hits, best first.
    pub hits: Vec<SearchHit>,
    /// Page position.
    pub page: PageInfo,
    /// Index that answered the query.
    pub index_version: IndexVersion,
}

/// Full-text hit.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SearchHit {
    /// Document path.
    pub path: DocumentPath,
    /// Title.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    /// Ranking score.
    pub score: f64,
    /// Matching source text.
    pub snippet: SearchSnippet,
}

/// Source text around a hit.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct SearchSnippet {
    /// Exact source text of `source_span`, with CRLF normalized to LF.
    pub text: String,
    /// Source range of the text.
    pub source_span: SourceSpan,
    /// Matching ranges inside `source_span`. Empty when only the path matched.
    pub highlights: Vec<SourceSpan>,
}

/// Request of `search.find`.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct SearchFindRequest {
    /// Fuzzy pattern for paths and titles.
    pub pattern: String,
    /// Byte prefix of the paths to search. Checked with
    /// [`validate_path_prefix`](crate::validate::validate_path_prefix), not by [`Validate`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    /// Requested page.
    pub page: PageRequest,
}

/// Reply of `search.find`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SearchFindReply {
    /// Hits, best first.
    pub hits: Vec<FindHit>,
    /// Page position.
    pub page: PageInfo,
    /// Index that answered the query.
    pub index_version: IndexVersion,
}

/// Path or title hit.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct FindHit {
    /// Document path.
    pub path: DocumentPath,
    /// Title.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    /// Ranking score.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub score: Option<f64>,
}

always_valid!(SearchQueryRequest, SearchSnippet, SearchFindRequest);

impl Validate for SearchHit {
    fn validate(&self) -> Result<(), ValidationError> {
        check_float(self.score)
    }
}

impl Validate for FindHit {
    fn validate(&self) -> Result<(), ValidationError> {
        self.score.map_or(Ok(()), check_float)
    }
}

crate::error::validate_fields!(SearchQueryReply { hits });
crate::error::validate_fields!(SearchFindReply { hits });

/// Error codes of the search domain.
pub mod errors {
    pub use super::super::index::errors::UNAVAILABLE as INDEX_UNAVAILABLE;
    pub use super::super::workspace::errors::{PATH_REJECTED, PERMISSION_DENIED};
    pub use crate::base::error::{INTERNAL, LIMIT_EXCEEDED};
}

const SEARCH_ERRORS: &[ErrorCode] = &[
    errors::INDEX_UNAVAILABLE,
    errors::PATH_REJECTED,
    errors::PERMISSION_DENIED,
    errors::LIMIT_EXCEEDED,
    errors::INTERNAL,
];

const SEARCH_LIMITS: &[LimitKind] = &[
    LimitKind::PathBytes,
    LimitKind::QueryChars,
    LimitKind::ResultCount,
];

primitives! {
    /// Searches document text.
    SearchQueryPrimitive(SearchQueryRequest => SearchQueryReply) = DescriptorSpec {
        id: PrimitiveId::from_static("search.query"),
        access: Some(Access::Read),
        execution: Execution::Unary,
        input: Some(PayloadType::from_static("SearchQueryRequest")),
        output: Some(PayloadType::from_static("SearchQueryReply")),
        errors: SEARCH_ERRORS,
        events: &[],
        limits: SEARCH_LIMITS,
    };
    /// Finds documents by path or title.
    SearchFindPrimitive(SearchFindRequest => SearchFindReply) = DescriptorSpec {
        id: PrimitiveId::from_static("search.find"),
        access: Some(Access::Read),
        execution: Execution::Unary,
        input: Some(PayloadType::from_static("SearchFindRequest")),
        output: Some(PayloadType::from_static("SearchFindReply")),
        errors: SEARCH_ERRORS,
        events: &[],
        limits: SEARCH_LIMITS,
    };
}
