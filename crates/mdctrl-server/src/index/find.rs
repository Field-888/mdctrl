//! Search for documents by parts of their paths.

use mdctrl_core::ErrorReport;
use mdctrl_protocol::PageInfo;
use mdctrl_protocol::domain::search::{FindHit, SearchFindReply, SearchFindRequest};
use nucleo_matcher::pattern::{Atom, AtomKind, CaseMatching, Normalization};
use nucleo_matcher::{Config, Matcher, Utf32Str};

use super::{PathEntry, PathTable};
use crate::dispatch::QueryContext;

/// Added when the name of the file contains the whole pattern.
const NAME_BONUS: u32 = 64;
/// Paths between two looks at the deadline.
const STEPS: usize = 1024;

/// Answers a request whose limits have been checked. Best matches first, equal ones by path.
pub(super) fn find(
    table: &PathTable,
    request: &SearchFindRequest,
    context: &QueryContext,
) -> Result<SearchFindReply, ErrorReport> {
    let prefix = request.path.as_deref().unwrap_or_default();
    let mut found = Vec::new();
    if let Some(mut pattern) = Pattern::new(&request.pattern) {
        for entries in with_prefix(&table.entries, prefix).chunks(STEPS) {
            context.check()?;
            let scored = entries
                .iter()
                .filter_map(|entry| Some((pattern.score(entry)?, entry)));
            found.extend(scored);
        }
    }
    // The entries are sorted by path, and a stable sort keeps that among equal scores.
    found.sort_by_key(|(score, _)| std::cmp::Reverse(*score));
    let to_index = |number: u32| usize::try_from(number).unwrap_or(usize::MAX);
    let first = to_index(request.page.offset).min(found.len());
    let end = first
        .saturating_add(to_index(request.page.limit))
        .min(found.len());
    let hits = found[first..end].iter().map(|(score, entry)| FindHit {
        path: entry.path.clone(),
        title: entry.title.clone(),
        score: Some(f64::from(*score)),
    });
    Ok(SearchFindReply {
        hits: hits.collect(),
        page: PageInfo {
            truncated: end < found.len(),
            total: u64::try_from(found.len()).ok(),
        },
        index_version: table.version,
    })
}

/// Entries whose paths start with these bytes. They are next to each other.
fn with_prefix<'a>(entries: &'a [PathEntry], prefix: &str) -> &'a [PathEntry] {
    let start = entries.partition_point(|entry| entry.path.as_str() < prefix);
    let matching = &entries[start..];
    let count = matching.partition_point(|entry| entry.path.as_str().starts_with(prefix));
    &matching[..count]
}

/// Words that have to occur in a path, each with its characters in order but not always together.
struct Pattern {
    words: Vec<Atom>,
    matcher: Matcher,
    /// Memory for the characters of a path.
    buffer: Vec<char>,
}

impl Pattern {
    /// `None` when there is nothing to look for.
    ///
    /// The parser of the library is not used, because it gives a meaning to some characters.
    fn new(pattern: &str) -> Option<Self> {
        let words = pattern.split_whitespace().map(|word| {
            let (case, form) = (CaseMatching::Ignore, Normalization::Never);
            Atom::new(word, case, form, AtomKind::Fuzzy, false)
        });
        let words: Vec<_> = words.collect();
        (!words.is_empty()).then(|| Self {
            words,
            matcher: Matcher::new(Config::DEFAULT.match_paths()),
            buffer: Vec::new(),
        })
    }

    fn score(&mut self, entry: &PathEntry) -> Option<u32> {
        // The name is a part of the path, so it does not match either.
        let path = self.score_text(entry.path.as_str())?;
        let name = self.score_text(entry.path.file_name());
        Some(name.map_or(path, |name| name + NAME_BONUS))
    }

    fn score_text(&mut self, text: &str) -> Option<u32> {
        let text = Utf32Str::new(text, &mut self.buffer);
        let scores = self.words.iter();
        scores
            .map(|word| word.score(text, &mut self.matcher).map(u32::from))
            .sum()
    }
}
