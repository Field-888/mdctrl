//! Full-text search: expression, ranking and pages.

use mdctrl_core::ErrorReport;
use mdctrl_core::workspace::Tokenizer;
use mdctrl_protocol::domain::search::{
    SearchHit, SearchQueryReply, SearchQueryRequest, SearchSnippet,
};
use mdctrl_protocol::{DocumentPath, PageInfo, PageRequest, SourcePosition, SourceSpan};
use rusqlite::{Connection, OptionalExtension, Row, named_params, params};

use super::IndexSnapshot;
use super::gate::failed;
use super::schema::{meta, read_meta, tokenizer_name};
use super::snippet::{HIT_END, HIT_START, Marked, build_snippet, first_line};
use super::text::{FieldText, SEPARATOR, TextSegment};
use crate::dispatch::{QueryContext, internal};

/// Ranks the matching documents. Column weights are in the order of the table.
const SELECT: &str = "
SELECT d.doc_id, d.path, d.title,
       -bm25(fts, :path, :title, :title, :body, :body) AS score
FROM fts JOIN documents AS d ON d.doc_id = fts.rowid
WHERE fts MATCH :match AND substr(d.path, 1, length(:prefix)) = :prefix
ORDER BY score DESC, d.path ASC
LIMIT :limit OFFSET :offset";

/// Marks the hits of some documents. The unary plus makes this one pass over the matches. Looking
/// up one document after the other would expand a prefix again for each of them.
const MARK: &str = "
SELECT rowid, highlight(fts, 3, :start, :end), highlight(fts, 2, :start, :end),
       highlight(fts, 1, :start, :end), highlight(fts, 4, :start, :end)
FROM fts
WHERE fts MATCH :match AND +rowid IN (SELECT value FROM json_each(:documents))";

/// Fields in the order of preference, which is also the order of the columns in [`MARK`].
const FIELDS: [&str; 4] = ["body", "headings", "title", "meta"];

/// Expression for `MATCH`. Finds the words of a query as plain text.
#[derive(Debug, Eq, PartialEq)]
pub(super) struct MatchExpression(String);

#[cfg(test)]
impl MatchExpression {
    pub(super) fn as_str(&self) -> &str {
        &self.0
    }
}

/// `None` when the query has no text that can be found.
pub(super) fn build_match(query: &str, tokenizer: Tokenizer) -> Option<MatchExpression> {
    // The separator is not part of any text, so nobody can look for it.
    let is_gap = |found: char| found.is_whitespace() || found.is_control() || found == SEPARATOR;
    let mut expression = String::new();
    for word in query.split(is_gap).filter(|word| !word.is_empty()) {
        if tokenizer == Tokenizer::Trigram && word.chars().count() < 3 {
            return None;
        }
        if !expression.is_empty() {
            expression.push_str(" AND ");
        }
        // Nothing but a quote has a meaning inside of quotes.
        expression.push('"');
        expression.push_str(&word.replace('"', "\"\""));
        expression.push('"');
        if word.ends_with(|last: char| last.is_ascii_alphanumeric()) {
            expression.push('*');
        }
    }
    (!expression.is_empty()).then_some(MatchExpression(expression))
}

/// Document on the requested page.
pub(super) struct Ranked {
    id: i64,
    path: DocumentPath,
    title: Option<String>,
    score: f64,
}

/// Answers a request whose limits have been checked.
pub(super) fn search(
    snapshot: &IndexSnapshot<'_>,
    request: &SearchQueryRequest,
    context: &QueryContext,
) -> Result<SearchQueryReply, ErrorReport> {
    let tokenizer = read_meta(&snapshot.transaction, meta::TOKENIZER).map_err(failed)?;
    let is_trigram = tokenizer.as_deref() == Some(tokenizer_name(Tokenizer::Trigram));
    let tokenizer = if is_trigram {
        Tokenizer::Trigram
    } else {
        Tokenizer::Simple
    };
    let (mut hits, mut truncated) = (Vec::new(), false);
    if let Some(expression) = build_match(&request.query, tokenizer) {
        let prefix = request.path.as_deref().unwrap_or_default();
        let ranked;
        (ranked, truncated) = rank(snapshot, &expression, prefix, request.page)?;
        hits = describe(&snapshot.transaction, &expression, ranked, context)?;
    }
    Ok(SearchQueryReply {
        hits,
        page: PageInfo {
            truncated,
            total: None,
        },
        index_version: snapshot.version,
    })
}

/// Documents of one page, best first, and whether more follow.
pub(super) fn rank(
    snapshot: &IndexSnapshot<'_>,
    expression: &MatchExpression,
    prefix: &str,
    page: PageRequest,
) -> Result<(Vec<Ranked>, bool), ErrorReport> {
    let connection = &snapshot.transaction;
    let mut statement = connection.prepare_cached(SELECT).map_err(failed)?;
    let mut rows = statement
        .query(named_params! {
            ":path": snapshot.weights.path,
            ":title": snapshot.weights.title,
            ":body": snapshot.weights.body,
            ":match": expression.0,
            ":prefix": prefix,
            ":limit": i64::from(page.limit) + 1,
            ":offset": page.offset,
        })
        .map_err(failed)?;
    let mut found = Vec::new();
    while let Some(row) = rows.next().map_err(failed)? {
        if found.len() as u64 == u64::from(page.limit) {
            return Ok((found, true));
        }
        found.push(ranked(row).map_err(failed)?);
    }
    Ok((found, false))
}

fn ranked(row: &Row<'_>) -> rusqlite::Result<Ranked> {
    let path: String = row.get(1)?;
    // Extreme weights lead to numbers that cannot be sent.
    let score: Option<f64> = row.get(3)?;
    Ok(Ranked {
        id: row.get(0)?,
        path: DocumentPath::new(path).map_err(|error| {
            rusqlite::Error::FromSqlConversionFailure(1, rusqlite::types::Type::Text, error.into())
        })?,
        title: row.get(2)?,
        score: score.filter(|score| score.is_finite()).unwrap_or_default(),
    })
}

/// Adds the snippets.
pub(super) fn describe(
    connection: &Connection,
    expression: &MatchExpression,
    ranked: Vec<Ranked>,
    context: &QueryContext,
) -> Result<Vec<SearchHit>, ErrorReport> {
    let mut snippets: Vec<Option<SearchSnippet>> = ranked.iter().map(|_| None).collect();
    let ids: Vec<_> = ranked.iter().map(|document| document.id).collect();
    if !ids.is_empty() {
        let mut statement = connection.prepare_cached(MARK).map_err(failed)?;
        let mut rows = statement
            .query(named_params! {
                ":match": expression.0,
                ":start": HIT_START.to_string(),
                ":end": HIT_END.to_string(),
                // A list of numbers looks the same in JSON.
                ":documents": format!("{ids:?}"),
            })
            .map_err(failed)?;
        while let Some(row) = rows.next().map_err(failed)? {
            context.check()?;
            let id: i64 = row.get(0).map_err(failed)?;
            if let Some(index) = ids.iter().position(|known| *known == id) {
                snippets[index] = Some(snippet(connection, id, row)?);
            }
        }
    }
    let hits = ranked.into_iter().zip(snippets);
    let hits = hits.map(|(document, snippet)| {
        Ok(SearchHit {
            path: document.path,
            title: document.title,
            score: document.score,
            snippet: snippet.ok_or_else(|| internal("a search lost one of its documents"))?,
        })
    });
    hits.collect()
}

/// Cuts the snippet of the first field with a hit. `row` comes from [`MARK`].
fn snippet(connection: &Connection, id: i64, row: &Row<'_>) -> Result<SearchSnippet, ErrorReport> {
    let mut statement = connection
        .prepare_cached("SELECT source FROM documents WHERE doc_id = ?1")
        .map_err(failed)?;
    let source: Option<String> = statement
        .query_row([id], |row| row.get(0))
        .map_err(failed)?;
    // Without a content only the path can be found.
    let source = source.unwrap_or_default();
    let misplaced = || internal("the index has positions outside of a document");
    for (column, name) in (1..).zip(FIELDS) {
        let marked = row.get_ref(column).map_err(failed)?;
        let marked = marked
            .as_str()
            .map_err(|_| internal("the index has a text that cannot be read"))?;
        let Some(Marked { text, hits }) = Marked::parse(marked) else {
            continue;
        };
        let segments = segments(connection, id, name).map_err(failed)?;
        let field = FieldText { text, segments };
        return build_snippet(&source, &field, &hits, name == "meta").ok_or_else(misplaced);
    }
    let start = first_text(connection, id).map_err(failed)?;
    first_line(&source, start).ok_or_else(misplaced)
}

fn segments(connection: &Connection, id: i64, field: &str) -> rusqlite::Result<Vec<TextSegment>> {
    let mut statement = connection.prepare_cached(
        "SELECT text_start, text_end, src_start_line, src_start_col, src_end_line, src_end_col,
           linear
         FROM text_segments WHERE doc_id = ?1 AND field = ?2 ORDER BY seq",
    )?;
    let segments = statement.query_map(params![id, field], |row| {
        Ok(TextSegment {
            text: row.get(0)?..row.get(1)?,
            source: SourceSpan::new(position(row, 2)?, position(row, 4)?)
                .map_err(|error| invalid(4, error))?,
            is_linear: row.get(6)?,
        })
    })?;
    segments.collect()
}

/// Start of the first text that is shown when the document is opened.
fn first_text(connection: &Connection, id: i64) -> rusqlite::Result<Option<SourcePosition>> {
    let mut statement = connection.prepare_cached(
        "SELECT src_start_line, src_start_col FROM text_segments
         WHERE doc_id = ?1 AND field IN ('headings', 'body') ORDER BY 1, 2 LIMIT 1",
    )?;
    statement.query_row([id], |row| position(row, 0)).optional()
}

fn position(row: &Row<'_>, column: usize) -> rusqlite::Result<SourcePosition> {
    let position = SourcePosition::new(row.get(column)?, row.get(column + 1)?);
    position.map_err(|error| invalid(column, error))
}

fn invalid(column: usize, error: mdctrl_protocol::ValidationError) -> rusqlite::Error {
    let kind = rusqlite::types::Type::Integer;
    rusqlite::Error::FromSqlConversionFailure(column, kind, error.into())
}
