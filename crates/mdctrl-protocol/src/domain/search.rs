//! Full-text search and path lookup.

use serde::{Deserialize, Serialize, Serializer};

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

fn serialize_score<S: Serializer>(value: &f64, serializer: S) -> Result<S::Ok, S::Error> {
    if !value.is_finite() {
        return Err(serde::ser::Error::custom("score must be finite"));
    }
    serializer.serialize_f64(*value)
}

fn serialize_optional_score<S: Serializer>(
    value: &Option<f64>,
    serializer: S,
) -> Result<S::Ok, S::Error> {
    match value {
        Some(score) => serialize_score(score, serializer),
        None => serializer.serialize_none(),
    }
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
    #[serde(serialize_with = "serialize_score")]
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
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        serialize_with = "serialize_optional_score"
    )]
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::base::{PrimitiveKind, SourcePosition};
    use crate::error::Validate;
    use crate::ids::ErrorCode;

    fn span(line: u32, start: u32, end: u32) -> SourceSpan {
        SourceSpan::new(
            SourcePosition::new(line, start).unwrap(),
            SourcePosition::new(line, end).unwrap(),
        )
        .unwrap()
    }

    fn multiline_span(
        start_line: u32,
        start_column: u32,
        end_line: u32,
        end_column: u32,
    ) -> SourceSpan {
        SourceSpan::new(
            SourcePosition::new(start_line, start_column).unwrap(),
            SourcePosition::new(end_line, end_column).unwrap(),
        )
        .unwrap()
    }

    fn highlight_slice(snippet: &SearchSnippet, highlight: SourceSpan) -> String {
        let offset = |target: SourcePosition| {
            let mut line = snippet.source_span.start().line();
            let mut column = snippet.source_span.start().column();
            for (offset, character) in snippet.text.char_indices() {
                if line == target.line() && column == target.column() {
                    return offset;
                }
                if character == '\n' {
                    line += 1;
                    column = 1;
                } else {
                    column += 1;
                }
            }
            snippet.text.len()
        };
        let start = offset(highlight.start());
        let end = offset(highlight.end());
        assert!(start <= end);
        snippet.text[start..end].to_owned()
    }

    #[test]
    fn search_requests_keep_optional_path_prefixes_unvalidated() {
        let page = PageRequest {
            offset: 0,
            limit: 10,
        };
        let query = SearchQueryRequest {
            query: "检索".to_owned(),
            path: Some("../docs/".to_owned()),
            page,
        };
        assert!(query.validate().is_ok());
        let encoded = serde_json::to_string(&query).unwrap();
        assert!(encoded.contains(r#""path":"../docs/""#));
        assert_eq!(
            serde_json::from_str::<SearchQueryRequest>(&encoded).unwrap(),
            query
        );
        let no_path = SearchQueryRequest {
            path: None,
            ..query
        };
        assert!(!serde_json::to_string(&no_path).unwrap().contains("path"));

        let find = SearchFindRequest {
            pattern: "readme".to_owned(),
            path: Some("./".to_owned()),
            page,
        };
        assert!(find.validate().is_ok());
        let encoded = serde_json::to_string(&find).unwrap();
        assert_eq!(
            serde_json::from_str::<SearchFindRequest>(&encoded).unwrap(),
            find
        );

        let partial: SearchQueryRequest = serde_json::from_str(
            r#"{"query":"x","page":{"offset":0,"limit":1},"future_field":true}"#,
        )
        .unwrap();
        assert_eq!(partial.query, "x");
        assert!(partial.path.is_none());
    }

    #[test]
    fn search_snippet_preserves_exact_source_slice_for_k01() {
        let snippet = SearchSnippet {
            text: "owner: 张三".to_owned(),
            source_span: span(3, 1, 10),
            highlights: vec![span(3, 8, 10)],
        };
        assert_eq!(snippet.text, "owner: 张三");
        assert_eq!(snippet.source_span.start().line(), 3);
        assert_eq!(snippet.source_span.end().column(), 10);
        let encoded = serde_json::to_string(&snippet).unwrap();
        assert_eq!(
            serde_json::from_str::<SearchSnippet>(&encoded).unwrap(),
            snippet
        );
        assert!(encoded.contains(r#""text":"owner: 张三""#));
        assert!(encoded.contains(
            r#""highlights":[{"start":{"line":3,"column":8},"end":{"line":3,"column":10}}]"#
        ));

        let corpus = [
            (
                SearchSnippet {
                    text: r"a&amp;\*b".to_owned(),
                    source_span: span(1, 1, 10),
                    highlights: vec![span(1, 2, 7), span(1, 7, 9)],
                },
                vec![r"&amp;", r"\*"],
            ),
            (
                SearchSnippet {
                    text: "第一行\n第二行".to_owned(),
                    source_span: multiline_span(1, 1, 2, 4),
                    highlights: vec![span(2, 1, 4)],
                },
                vec!["第二行"],
            ),
            (
                SearchSnippet {
                    text: "e\u{301}👨‍👩‍👧‍👦".to_owned(),
                    source_span: span(1, 1, 10),
                    highlights: vec![span(1, 1, 3), span(1, 3, 10)],
                },
                vec!["e\u{301}", "👨‍👩‍👧‍👦"],
            ),
            (
                SearchSnippet {
                    text: "abc".to_owned(),
                    source_span: span(1, 1, 4),
                    highlights: Vec::new(),
                },
                Vec::new(),
            ),
        ];
        for (snippet, expected) in corpus {
            let encoded = serde_json::to_string(&snippet).unwrap();
            assert_eq!(
                serde_json::from_str::<SearchSnippet>(&encoded).unwrap(),
                snippet
            );
            let slices: Vec<String> = snippet
                .highlights
                .iter()
                .map(|highlight| highlight_slice(&snippet, *highlight))
                .collect();
            assert_eq!(slices, expected);
            assert!(
                snippet
                    .highlights
                    .iter()
                    .all(|highlight| highlight.start() >= snippet.source_span.start()
                        && highlight.end() <= snippet.source_span.end())
            );
        }
    }

    #[test]
    fn search_hit_scores_must_be_finite() {
        let path = DocumentPath::new("docs/a.md").unwrap();
        let snippet = SearchSnippet {
            text: "x".to_owned(),
            source_span: span(1, 1, 2),
            highlights: Vec::new(),
        };
        let hit = SearchHit {
            path: path.clone(),
            title: None,
            score: f64::NAN,
            snippet: snippet.clone(),
        };
        assert!(hit.validate().is_err());
        assert!(crate::codec::encode_json(&hit).is_err());
        let reply = SearchQueryReply {
            hits: vec![hit],
            page: PageInfo {
                truncated: false,
                total: None,
            },
            index_version: IndexVersion(1),
        };
        assert!(reply.validate().is_err());

        let find_hit = FindHit {
            path: path.clone(),
            title: None,
            score: Some(f64::INFINITY),
        };
        assert!(find_hit.validate().is_err());
        assert!(crate::codec::encode_value(&find_hit).is_err());
        let find_reply = SearchFindReply {
            hits: vec![find_hit],
            page: PageInfo {
                truncated: false,
                total: None,
            },
            index_version: IndexVersion(1),
        };
        assert!(find_reply.validate().is_err());
        let valid_find = FindHit {
            path: path.clone(),
            title: Some("标题".to_owned()),
            score: None,
        };
        assert!(valid_find.validate().is_ok());

        let good_hit = SearchHit {
            path,
            title: None,
            score: 1.5,
            snippet,
        };
        assert!(good_hit.validate().is_ok());
        let good_reply = SearchQueryReply {
            hits: vec![good_hit],
            page: PageInfo {
                truncated: false,
                total: Some(1),
            },
            index_version: IndexVersion(2),
        };
        assert!(good_reply.validate().is_ok());
    }

    #[test]
    fn search_warning_and_descriptors_follow_contract() {
        assert_eq!(
            ErrorCode::new(crate::domain::index::warnings::PINYIN_UNSUPPORTED.as_ref()).unwrap(),
            crate::domain::index::warnings::PINYIN_UNSUPPORTED
        );
        let descriptors = descriptors();
        assert_eq!(descriptors.len(), 2);
        for descriptor in descriptors {
            assert_eq!(descriptor.kind, PrimitiveKind::Service);
            assert_eq!(descriptor.access, Some(Access::Read));
            assert_eq!(descriptor.execution, Execution::Unary);
            assert!(descriptor.validate().is_ok());
            assert!(descriptor.input.is_some());
            assert!(descriptor.output.is_some());
            assert!(descriptor.errors.contains(&errors::INDEX_UNAVAILABLE));
            assert!(descriptor.errors.contains(&errors::PATH_REJECTED));
            assert!(descriptor.errors.contains(&errors::PERMISSION_DENIED));
            assert!(descriptor.errors.contains(&errors::LIMIT_EXCEEDED));
            assert!(descriptor.errors.contains(&errors::INTERNAL));
            assert_eq!(
                descriptor.limits,
                [
                    LimitKind::PathBytes,
                    LimitKind::QueryChars,
                    LimitKind::ResultCount
                ]
            );
        }
        let find = descriptors
            .iter()
            .find(|descriptor| descriptor.id.as_ref() == "search.find")
            .unwrap();
        assert_eq!(find.input.as_ref().unwrap().as_ref(), "SearchFindRequest");
        assert_eq!(find.output.as_ref().unwrap().as_ref(), "SearchFindReply");
    }
}
