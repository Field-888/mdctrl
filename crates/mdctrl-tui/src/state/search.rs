//! Search session state and result lists.

use mdctrl_protocol::domain::search::{SearchFindReply, SearchQueryReply};
use mdctrl_protocol::{DocumentPath, ErrorInfo, IndexVersion, PageInfo, SourceSpan};

use crate::input::SearchKind;

/// Number of results requested per page.
pub(crate) const SEARCH_PAGE_SIZE: u32 = 50;

/// Display data of one full-text snippet.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct SearchSnippetView {
    /// Raw snippet text from the server.
    pub text: String,
    /// Source range of the snippet.
    pub source_span: SourceSpan,
    /// Highlight ranges inside the snippet.
    pub highlights: Vec<SourceSpan>,
}

/// One displayed search or find hit.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct SearchHitRow {
    /// Document path.
    pub path: DocumentPath,
    /// Optional document title.
    pub title: Option<String>,
    /// Full-text snippet; absent for file name lookup.
    pub snippet: Option<SearchSnippetView>,
}

impl SearchHitRow {
    /// Source range used when opening a full-text hit.
    pub(crate) fn jump_span(&self) -> Option<SourceSpan> {
        self.snippet
            .as_ref()
            .and_then(|snippet| snippet.highlights.first().copied())
    }
}

/// Active search or file name lookup session.
#[derive(Clone, Debug)]
pub(crate) struct SearchSession {
    /// Query kind.
    pub kind: SearchKind,
    /// Offset of the page currently displayed or requested.
    pub offset: u32,
    /// Current page rows in server order.
    pub hits: Vec<SearchHitRow>,
    /// Page information of the current response.
    pub page: Option<PageInfo>,
    /// Selected result index.
    pub selected: usize,
    /// Whether a request is in flight.
    pub loading: bool,
    /// Last search error.
    pub error: Option<ErrorInfo>,
    /// Index version of the current response.
    pub index_version: Option<IndexVersion>,
    /// Whether the result is known to lag behind the index.
    pub stale: bool,
    /// Whether a retry should be attempted when the index becomes available.
    pub retry_on_index: bool,
    /// Page size used for the next query request.
    pub page_limit: u32,
}

impl SearchSession {
    /// Creates an empty session for `kind`.
    pub(crate) fn new(kind: SearchKind) -> Self {
        Self {
            kind,
            offset: 0,
            hits: Vec::new(),
            page: None,
            selected: 0,
            loading: false,
            error: None,
            index_version: None,
            stale: false,
            retry_on_index: false,
            page_limit: SEARCH_PAGE_SIZE,
        }
    }

    /// Halves the page size after a result limit error, returning whether it changed.
    pub(crate) fn reduce_page_limit(&mut self) -> bool {
        if self.page_limit <= 1 {
            return false;
        }
        self.page_limit = (self.page_limit / 2).max(1);
        true
    }

    /// Marks the start of a page request.
    pub(crate) fn begin_request(&mut self, offset: u32) {
        self.offset = offset;
        self.loading = true;
        self.error = None;
    }

    /// Clears results and errors for an empty query.
    pub(crate) fn clear_results(&mut self) {
        self.offset = 0;
        self.hits.clear();
        self.page = None;
        self.selected = 0;
        self.loading = false;
        self.error = None;
        self.index_version = None;
        self.retry_on_index = false;
    }

    /// Applies a full-text response.
    pub(crate) fn apply_query(&mut self, reply: SearchQueryReply, offset: u32) {
        self.offset = offset;
        self.hits = reply
            .hits
            .into_iter()
            .map(|hit| SearchHitRow {
                path: hit.path,
                title: hit.title,
                snippet: Some(SearchSnippetView {
                    text: hit.snippet.text,
                    source_span: hit.snippet.source_span,
                    highlights: hit.snippet.highlights,
                }),
            })
            .collect();
        self.page = Some(reply.page);
        self.index_version = Some(reply.index_version);
        self.selected = 0;
        self.loading = false;
        self.error = None;
        self.stale = false;
        self.retry_on_index = false;
    }

    /// Applies a file name lookup response.
    pub(crate) fn apply_find(&mut self, reply: SearchFindReply, offset: u32) {
        self.offset = offset;
        self.hits = reply
            .hits
            .into_iter()
            .map(|hit| SearchHitRow {
                path: hit.path,
                title: hit.title,
                snippet: None,
            })
            .collect();
        self.page = Some(reply.page);
        self.index_version = Some(reply.index_version);
        self.selected = 0;
        self.loading = false;
        self.error = None;
        self.stale = false;
        self.retry_on_index = false;
    }

    /// Records a failed request while keeping or clearing old rows as appropriate.
    pub(crate) fn fail(&mut self, error: ErrorInfo) {
        let code = error.code.as_ref();
        let unavailable = code == "index.unavailable";
        let busy = code == "index.busy";
        let transient = matches!(code, "runtime.timeout" | "runtime.overloaded");
        let limit = code == "protocol.limit_exceeded";
        self.loading = false;
        if (transient || limit) && !self.hits.is_empty() {
            self.error = Some(error);
            return;
        }
        if busy && !self.hits.is_empty() {
            self.error = Some(error);
            self.retry_on_index = true;
            return;
        }
        if unavailable || busy {
            self.offset = 0;
            self.hits.clear();
            self.page = None;
            self.index_version = None;
            self.selected = 0;
            self.retry_on_index = true;
        } else {
            self.offset = 0;
            self.hits.clear();
            self.page = None;
            self.index_version = None;
            self.selected = 0;
            self.retry_on_index = false;
        }
        self.error = Some(error);
    }

    /// Moves the result selection.
    pub(crate) fn move_selection(&mut self, delta: i32) {
        if self.hits.is_empty() {
            self.selected = 0;
            return;
        }
        let max = self.hits.len().saturating_sub(1) as i64;
        self.selected = (self.selected as i64 + i64::from(delta)).clamp(0, max) as usize;
    }

    /// Returns the selected hit.
    pub(crate) fn selected_hit(&self) -> Option<&SearchHitRow> {
        self.hits.get(self.selected)
    }

    /// Offset for the next page, if one exists.
    pub(crate) fn next_offset(&self) -> Option<u32> {
        self.page.as_ref().filter(|page| page.truncated)?;
        if self.hits.is_empty() {
            return None;
        }
        Some(
            self.offset
                .saturating_add(u32::try_from(self.hits.len()).unwrap_or(u32::MAX)),
        )
    }

    /// Offset for the previous page, if one exists.
    pub(crate) fn previous_offset(&self) -> Option<u32> {
        (self.offset > 0).then(|| self.offset.saturating_sub(self.page_limit))
    }

    /// Marks the result as stale after an index change.
    pub(crate) fn mark_stale(&mut self) {
        if self.index_version.is_some() {
            self.stale = true;
        }
    }

    /// Discards results after a new index version is published.
    pub(crate) fn invalidate_after_index_update(&mut self) {
        self.offset = 0;
        self.hits.clear();
        self.page = None;
        self.selected = 0;
        self.loading = false;
        self.error = None;
        self.index_version = None;
        self.stale = false;
        self.retry_on_index = false;
    }
}

#[cfg(test)]
mod tests {
    use mdctrl_protocol::domain::search::{FindHit, SearchHit, SearchSnippet};
    use mdctrl_protocol::{ErrorCode, PageInfo, SourcePosition, SourceSpan};

    use super::*;

    fn span(line: u32) -> SourceSpan {
        SourceSpan::new(
            SourcePosition::new(line, 1).unwrap(),
            SourcePosition::new(line, 4).unwrap(),
        )
        .unwrap()
    }

    fn error(code: &str) -> ErrorInfo {
        ErrorInfo {
            code: ErrorCode::new(code).unwrap(),
            message: "failed".to_owned(),
            retryable: false,
            details: None,
            hint: None,
        }
    }

    #[test]
    fn query_and_find_responses_fill_rows_and_page_state() {
        let mut session = SearchSession::new(SearchKind::FullText);
        session.apply_query(
            SearchQueryReply {
                hits: vec![SearchHit {
                    path: "docs/a.md".parse().unwrap(),
                    title: Some("A".to_owned()),
                    score: 1.0,
                    snippet: SearchSnippet {
                        text: "snippet".to_owned(),
                        source_span: span(3),
                        highlights: vec![span(3)],
                    },
                }],
                page: PageInfo {
                    truncated: true,
                    total: None,
                },
                index_version: IndexVersion(4),
            },
            0,
        );
        assert_eq!(session.hits.len(), 1);
        assert_eq!(session.index_version, Some(IndexVersion(4)));
        assert_eq!(session.selected_hit().unwrap().jump_span(), Some(span(3)));
        assert_eq!(session.next_offset(), Some(1));
        assert_eq!(session.previous_offset(), None);
        assert!(session.page.as_ref().unwrap().truncated);

        let mut session = SearchSession::new(SearchKind::FileName);
        session.apply_find(
            SearchFindReply {
                hits: vec![FindHit {
                    path: "docs/b.md".parse().unwrap(),
                    title: None,
                    score: None,
                }],
                page: PageInfo {
                    truncated: false,
                    total: Some(1),
                },
                index_version: IndexVersion(2),
            },
            50,
        );
        assert_eq!(session.hits.len(), 1);
        assert_eq!(session.previous_offset(), Some(0));
        assert_eq!(session.next_offset(), None);
    }

    #[test]
    fn errors_preserve_or_clear_results_according_to_the_failure() {
        let mut session = SearchSession::new(SearchKind::FullText);
        session.apply_query(
            SearchQueryReply {
                hits: vec![],
                page: PageInfo {
                    truncated: false,
                    total: None,
                },
                index_version: IndexVersion(1),
            },
            0,
        );
        session.page = Some(PageInfo {
            truncated: true,
            total: None,
        });
        session.fail(error("runtime.timeout"));
        assert!(!session.retry_on_index);
        assert_eq!(
            session.error.as_ref().unwrap().code.as_ref(),
            "runtime.timeout"
        );

        let mut session = SearchSession::new(SearchKind::FullText);
        session.fail(error("index.unavailable"));
        assert!(session.retry_on_index);
        assert!(session.hits.is_empty());

        let mut session = SearchSession::new(SearchKind::FullText);
        session.fail(error("index.busy"));
        assert!(session.retry_on_index);
    }

    #[test]
    fn selection_clamps_and_stale_requires_a_result_version() {
        let mut session = SearchSession::new(SearchKind::FullText);
        session.move_selection(3);
        assert_eq!(session.selected, 0);
        session.mark_stale();
        assert!(!session.stale);
        session.apply_query(
            SearchQueryReply {
                hits: vec![],
                page: PageInfo {
                    truncated: false,
                    total: Some(0),
                },
                index_version: IndexVersion(3),
            },
            0,
        );
        session.mark_stale();
        assert!(session.stale);
        session.invalidate_after_index_update();
        assert!(session.hits.is_empty());
        assert!(session.index_version.is_none());
        assert!(!session.stale);
    }
}
