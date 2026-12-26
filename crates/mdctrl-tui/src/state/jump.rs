//! Verification of best-effort jumps into the current document view.

use mdctrl_protocol::DocumentPath;
use mdctrl_protocol::domain::search::SearchSnippet;
use mdctrl_protocol::domain::view::{Span, View};
use mdctrl_protocol::{DocumentVersion, SourcePosition, SourceSpan};

/// Result of checking a best-effort jump against the visible view.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum JumpVerdict {
    /// Every target interval was verified in the same document version.
    Match,
    /// A visible piece differs from the recorded target.
    Mismatch,
    /// The visible view is not enough to verify every target interval.
    Unknown,
}

/// What changed during one jump-verification step.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct JumpObservation {
    /// Overall verdict after observing the view and metadata.
    pub verdict: JumpVerdict,
    /// Whether the verdict changed since the previous observation.
    pub verdict_changed: bool,
    /// Whether the match should be presented as a metadata hit instead of body text.
    pub metadata_hit: bool,
    /// Whether the metadata-hit state changed during this step.
    pub metadata_changed: bool,
}

/// Metadata information relevant to a search snippet jump.
#[derive(Clone, Debug, Default)]
pub(crate) struct MetadataJumpInfo {
    /// Path of the metadata response.
    pub path: Option<DocumentPath>,
    /// Version reported with the metadata response.
    pub version: Option<DocumentVersion>,
    /// Whether non-empty front matter is available.
    pub frontmatter_present: bool,
    /// Whether the metadata request failed or is still unavailable.
    pub unavailable: bool,
}

/// Best-effort jump target that is verified when a View arrives.
#[derive(Clone, Debug)]
pub(crate) enum JumpCheck {
    /// A full-text search hit.
    Snippet(SnippetJump),
    /// A backlink pointing to the document that was open before the jump.
    LinkTo(LinkJump),
}

/// Verification state of one search hit.
#[derive(Clone, Debug)]
pub(crate) struct SnippetJump {
    /// Original server snippet used as comparison basis.
    pub snippet: SearchSnippet,
    /// Version of the currently verified view, if any.
    pub version: Option<DocumentVersion>,
    /// Merged source intervals verified in `version`.
    pub verified: Vec<SourceSpan>,
    /// Whether a mismatch was observed in any visible span.
    pub mismatch: bool,
    /// Whether the jump was started from request line zero.
    pub started_at_zero: bool,
    /// Whether the current verdict is a metadata hit.
    pub metadata_hit: bool,
    /// Last reported non-metadata verdict.
    last_verdict: Option<JumpVerdict>,
}

/// Verification state of one backlink jump.
#[derive(Clone, Debug)]
pub(crate) struct LinkJump {
    /// Document the backlink must resolve to.
    pub target: DocumentPath,
    /// Source interval of the link in the opened document.
    pub span: SourceSpan,
    /// Last reported verdict.
    verdict: JumpVerdict,
    last_reported: Option<JumpVerdict>,
}

impl JumpCheck {
    /// Creates a snippet check, or `None` when there is no non-empty highlight.
    pub(crate) fn snippet(snippet: SearchSnippet, started_at_zero: bool) -> Option<Self> {
        if !snippet
            .highlights
            .iter()
            .any(|span| span.start() < span.end())
        {
            return None;
        }
        Some(Self::Snippet(SnippetJump {
            snippet,
            version: None,
            verified: Vec::new(),
            mismatch: false,
            started_at_zero,
            metadata_hit: false,
            last_verdict: None,
        }))
    }

    /// Creates a backlink check for `target` at `span`.
    pub(crate) fn link_to(target: DocumentPath, span: SourceSpan) -> Self {
        Self::LinkTo(LinkJump {
            target,
            span,
            verdict: JumpVerdict::Unknown,
            last_reported: None,
        })
    }

    /// Verifies the jump against `view` and optional metadata.
    pub(crate) fn observe(&mut self, view: &View, metadata: &MetadataJumpInfo) -> JumpObservation {
        match self {
            Self::Snippet(jump) => jump.observe(view, metadata),
            Self::LinkTo(jump) => jump.observe(view),
        }
    }

    /// Source intervals to highlight, if the jump is verified for body text.
    pub(crate) fn highlight_spans(&self) -> Vec<SourceSpan> {
        match self {
            Self::Snippet(jump) => {
                if jump.metadata_hit || jump.verdict() != JumpVerdict::Match {
                    Vec::new()
                } else {
                    jump.snippet.highlights.clone()
                }
            }
            Self::LinkTo(jump) => {
                if jump.verdict == JumpVerdict::Match {
                    vec![jump.span]
                } else {
                    Vec::new()
                }
            }
        }
    }
}

impl SnippetJump {
    /// Verifies visible spans and updates the accumulated coverage.
    pub(crate) fn observe(&mut self, view: &View, metadata: &MetadataJumpInfo) -> JumpObservation {
        if self
            .version
            .as_ref()
            .is_some_and(|version| version != &view.version)
        {
            self.verified.clear();
            self.mismatch = false;
        }
        self.version = Some(view.version.clone());

        let media_fallback: Vec<SourceSpan> = view
            .diagnostics
            .iter()
            .filter(|diagnostic| {
                matches!(
                    diagnostic.code.as_ref(),
                    "layout.media_fallback" | "layout.media_unsupported"
                )
            })
            .filter_map(|diagnostic| diagnostic.source_span)
            .collect();
        for line in &view.lines {
            for span in &line.spans {
                if span.source_span.is_some_and(|source| {
                    media_fallback
                        .iter()
                        .any(|range| intersects(source, *range))
                }) {
                    continue;
                }
                self.observe_span(span);
            }
        }
        self.verified = merge_ranges(std::mem::take(&mut self.verified));

        let metadata_hit = self.metadata_hit_for(view, metadata);
        let metadata_changed = metadata_hit != self.metadata_hit;
        self.metadata_hit = metadata_hit;

        let verdict = self.verdict();
        let previous = self.last_verdict;
        if !metadata_hit {
            self.last_verdict = Some(verdict);
        }
        JumpObservation {
            verdict,
            verdict_changed: !metadata_hit && previous != Some(verdict),
            metadata_hit,
            metadata_changed,
        }
    }

    fn observe_span(&mut self, span: &Span) {
        let Some(source) = span.source_span else {
            return;
        };
        if !self
            .snippet
            .highlights
            .iter()
            .any(|highlight| intersects(source, *highlight))
        {
            return;
        }
        if is_literal_span(span, source) {
            self.observe_literal(span, source);
        } else {
            self.observe_unit(span, source);
        }
    }

    fn observe_literal(&mut self, span: &Span, source: SourceSpan) {
        let span_chars: Vec<char> = span.text.chars().collect();
        for highlight in &self.snippet.highlights {
            let Some(target) = intersection(source, *highlight) else {
                continue;
            };
            let Some(original) = snippet_slice(&self.snippet, target) else {
                continue;
            };
            let offset = target
                .start()
                .column()
                .saturating_sub(source.start().column()) as usize;
            let len = target
                .end()
                .column()
                .saturating_sub(target.start().column()) as usize;
            let Some(actual) = span_chars.get(offset..offset.saturating_add(len)) else {
                continue;
            };
            let actual: String = actual.iter().collect();
            if normalize_text(&original) == normalize_text(&actual) {
                self.verified.push(target);
            } else {
                self.mismatch = true;
            }
        }
    }

    fn observe_unit(&mut self, span: &Span, source: SourceSpan) {
        for highlight in &self.snippet.highlights {
            let Some(target) = intersection(source, *highlight) else {
                continue;
            };
            let Some(original) = snippet_slice(&self.snippet, source) else {
                continue;
            };
            match unit_matches(&original, &span.text) {
                Some(true) => self.verified.push(target),
                Some(false) => self.mismatch = true,
                None => {}
            }
        }
    }

    fn metadata_hit_for(&self, view: &View, metadata: &MetadataJumpInfo) -> bool {
        if !self.started_at_zero
            || metadata.unavailable
            || !metadata.frontmatter_present
            || metadata.path.as_ref() != Some(&view.document)
            || metadata.version.as_ref() != Some(&view.version)
        {
            return false;
        }
        let first_source = view
            .lines
            .iter()
            .flat_map(|line| line.spans.iter())
            .find_map(|span| span.source_span)
            .map(SourceSpan::start);
        match first_source {
            Some(first) => self
                .snippet
                .highlights
                .iter()
                .all(|highlight| highlight.end() <= first),
            None => view.total_lines == 0,
        }
    }

    /// Current verdict of this snippet check.
    pub(crate) fn verdict(&self) -> JumpVerdict {
        if self.mismatch {
            return JumpVerdict::Mismatch;
        }
        let mut covered = false;
        for highlight in &self.snippet.highlights {
            if highlight.start() >= highlight.end() {
                continue;
            }
            covered = true;
            if !covered_by(&self.verified, *highlight, &self.snippet) {
                return JumpVerdict::Unknown;
            }
        }
        if covered {
            JumpVerdict::Match
        } else {
            JumpVerdict::Unknown
        }
    }
}

impl LinkJump {
    fn observe(&mut self, view: &View) -> JumpObservation {
        let mut saw = false;
        let mut mismatch = false;
        for span in view.lines.iter().flat_map(|line| line.spans.iter()) {
            let Some(source) = span.source_span else {
                continue;
            };
            if !intersects(source, self.span) {
                continue;
            }
            if span.link.is_none() && span.text.chars().all(char::is_whitespace) {
                continue;
            }
            saw = true;
            let ok = span
                .link
                .as_ref()
                .and_then(|link| link.resolved_path.as_ref())
                .is_some_and(|path| path == &self.target);
            if !ok {
                mismatch = true;
            }
        }
        self.verdict = if mismatch {
            JumpVerdict::Mismatch
        } else if saw {
            JumpVerdict::Match
        } else {
            JumpVerdict::Unknown
        };
        let changed = self.last_reported != Some(self.verdict);
        self.last_reported = Some(self.verdict);
        JumpObservation {
            verdict: self.verdict,
            verdict_changed: changed,
            metadata_hit: false,
            metadata_changed: false,
        }
    }
}

fn intersects(left: SourceSpan, right: SourceSpan) -> bool {
    left.start() < right.end() && right.start() < left.end()
}

fn intersection(left: SourceSpan, right: SourceSpan) -> Option<SourceSpan> {
    let start = left.start().max(right.start());
    let end = left.end().min(right.end());
    if start < end {
        SourceSpan::new(start, end).ok()
    } else {
        None
    }
}

fn is_literal_span(span: &Span, source: SourceSpan) -> bool {
    if source.start().line() != source.end().line() {
        return false;
    }
    let columns = source
        .end()
        .column()
        .saturating_sub(source.start().column());
    let scalars = u32::try_from(span.text.chars().count()).unwrap_or(u32::MAX);
    columns == scalars
}

/// Extracts the source slice for `range` from a snippet, or `None` when it is
/// outside the snippet or does not align to a scalar boundary.
fn snippet_slice(snippet: &SearchSnippet, range: SourceSpan) -> Option<String> {
    let outer = snippet.source_span;
    if range.start() < outer.start() || range.end() > outer.end() {
        return None;
    }
    let mut line = outer.start().line();
    let mut column = outer.start().column();
    let mut output = String::new();
    let mut started = range.start() == outer.start();
    for character in snippet.text.chars() {
        let position = SourcePosition::new(line, column).ok()?;
        if position == range.start() {
            started = true;
        }
        if position == range.end() {
            return started.then_some(output);
        }
        if started {
            output.push(character);
        }
        if character == '\n' {
            line = line.saturating_add(1);
            column = 1;
        } else {
            column = column.saturating_add(1);
        }
    }
    let end = SourcePosition::new(line, column).ok()?;
    (started && end == range.end()).then_some(output)
}

fn normalize_text(text: &str) -> String {
    text.chars().map(normalize_char).collect()
}

fn normalize_char(character: char) -> char {
    match character {
        '\t' => ' ',
        '\n' | '\u{2028}' | '\u{2029}' => ' ',
        '\r' => '\u{FFFD}',
        '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}' => '\u{FFFD}',
        other if other.is_control() => '\u{FFFD}',
        other => other,
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Pattern {
    Char(char),
    Spaces,
}

fn unit_matches(original: &str, actual: &str) -> Option<bool> {
    let pattern = decode_unit(original)?;
    let actual: Vec<char> = actual.chars().collect();
    let mut index = 0usize;
    for item in pattern {
        match item {
            Pattern::Char(expected) => {
                if actual.get(index) != Some(&expected) {
                    return Some(false);
                }
                index += 1;
            }
            Pattern::Spaces => {
                let start = index;
                while actual.get(index) == Some(&' ') {
                    index += 1;
                }
                if index == start {
                    return Some(false);
                }
            }
        }
    }
    Some(index == actual.len())
}

fn decode_unit(original: &str) -> Option<Vec<Pattern>> {
    let mut chars = original.chars().peekable();
    let mut output = Vec::new();
    while let Some(character) = chars.next() {
        match character {
            '\t' => output.push(Pattern::Spaces),
            '\r' => {
                if chars.peek() == Some(&'\n') {
                    chars.next();
                }
                output.push(Pattern::Char(' '));
            }
            '\n' => output.push(Pattern::Char(' ')),
            '\\' => {
                if let Some(next) = chars.peek().copied()
                    && next.is_ascii_punctuation()
                {
                    chars.next();
                    output.push(Pattern::Char(normalize_char(next)));
                } else {
                    output.push(Pattern::Char('\\'));
                }
            }
            '&' => {
                let mut probe = chars.clone();
                let mut name = String::new();
                let mut closed = false;
                while let Some(next) = probe.peek().copied() {
                    if next == ';' {
                        probe.next();
                        closed = true;
                        break;
                    }
                    if next.is_ascii_alphanumeric() || next == '#' {
                        name.push(next);
                        probe.next();
                    } else {
                        break;
                    }
                }
                if closed && !name.is_empty() {
                    chars = probe;
                    let decoded = decode_entity_name(&name)?;
                    output.push(Pattern::Char(normalize_char(decoded)));
                } else {
                    output.push(Pattern::Char('&'));
                }
            }
            other => output.push(Pattern::Char(normalize_char(other))),
        }
    }
    Some(output)
}

fn decode_entity_name(name: &str) -> Option<char> {
    if let Some(number) = name.strip_prefix('#') {
        let (digits, radix, limit) = match number.strip_prefix(['x', 'X']) {
            Some(digits) => (digits, 16, 6),
            None => (number, 10, 7),
        };
        if digits.is_empty() || digits.len() > limit {
            return None;
        }
        if radix == 16 {
            if !digits.bytes().all(|byte| byte.is_ascii_hexdigit()) {
                return None;
            }
        } else if !digits.bytes().all(|byte| byte.is_ascii_digit()) {
            return None;
        }
        let codepoint = u32::from_str_radix(digits, radix).ok()?;
        if codepoint == 0 || codepoint > 0x10_FFFF || (0xD800..=0xDFFF).contains(&codepoint) {
            return Some(char::REPLACEMENT_CHARACTER);
        }
        return Some(char::from_u32(codepoint).unwrap_or(char::REPLACEMENT_CHARACTER));
    }
    match name {
        "amp" => Some('&'),
        "lt" => Some('<'),
        "gt" => Some('>'),
        "quot" => Some('"'),
        "apos" => Some('\''),
        "nbsp" => Some('\u{a0}'),
        _ => None,
    }
}

fn merge_ranges(mut ranges: Vec<SourceSpan>) -> Vec<SourceSpan> {
    ranges.retain(|range| range.start() < range.end());
    ranges.sort_by(|left, right| {
        left.start()
            .cmp(&right.start())
            .then_with(|| left.end().cmp(&right.end()))
    });
    let mut merged: Vec<SourceSpan> = Vec::new();
    for range in ranges {
        if let Some(last) = merged.last_mut()
            && range.start() <= last.end()
        {
            let end = last.end().max(range.end());
            if let Ok(combined) = SourceSpan::new(last.start(), end) {
                *last = combined;
            }
            continue;
        }
        merged.push(range);
    }
    merged
}

fn covered_by(verified: &[SourceSpan], target: SourceSpan, snippet: &SearchSnippet) -> bool {
    let mut cursor = target.start();
    let mut covered = false;
    for range in verified {
        let start = range.start().max(target.start());
        let end = range.end().min(target.end());
        if start >= end {
            continue;
        }
        if start > cursor {
            if !covered {
                return false;
            }
            let Ok(gap) = SourceSpan::new(cursor, start) else {
                return false;
            };
            let Some(original) = snippet_slice(snippet, gap) else {
                return false;
            };
            if !original.chars().all(char::is_whitespace) {
                return false;
            }
        }
        if end > cursor {
            cursor = end;
        }
        covered = true;
        if cursor >= target.end() {
            return true;
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;
    use mdctrl_protocol::domain::common::{LinkKind, Severity};
    use mdctrl_protocol::domain::view::{LineKind, ViewDiagnostic, ViewLine, ViewLink, tokens};
    use mdctrl_protocol::{BlockId, DocumentFingerprint, DocumentRevision, ErrorCode};

    fn pos(line: u32, column: u32) -> SourcePosition {
        SourcePosition::new(line, column).unwrap()
    }

    fn span(line: u32, start: u32, end: u32) -> SourceSpan {
        SourceSpan::new(pos(line, start), pos(line, end)).unwrap()
    }

    fn version(revision: u64) -> DocumentVersion {
        DocumentVersion {
            fingerprint: DocumentFingerprint::new("fp").unwrap(),
            revision: DocumentRevision(revision),
        }
    }

    fn snippet(text: &str, source: SourceSpan, highlights: Vec<SourceSpan>) -> SearchSnippet {
        SearchSnippet {
            text: text.to_owned(),
            source_span: source,
            highlights,
        }
    }

    fn view(path: &str, revision: u64, lines: Vec<ViewLine>) -> View {
        View {
            document: path.parse().unwrap(),
            version: version(revision),
            viewport: mdctrl_protocol::Viewport {
                start_line: 0,
                height: 10,
                width: 80,
            },
            total_lines: lines.len() as u32,
            lines,
            media: Vec::new(),
            diagnostics: Vec::new(),
        }
    }

    fn view_line(spans: Vec<Span>, source: Option<SourceSpan>) -> ViewLine {
        ViewLine {
            block_id: BlockId::new("b1").unwrap(),
            kind: LineKind::Text,
            display_width: spans.iter().map(|span| span.display_width).sum(),
            source_span: source,
            media_id: None,
            spans,
        }
    }

    fn text_span(text: &str, source: Option<SourceSpan>) -> Span {
        Span {
            text: text.to_owned(),
            style_token: tokens::TEXT.clone(),
            emphasis: None,
            strong: None,
            strikethrough: None,
            code: None,
            display_width: text.chars().count() as u32,
            source_span: source,
            anchor: None,
            link: None,
        }
    }

    fn metadata_hit() -> MetadataJumpInfo {
        MetadataJumpInfo {
            path: Some("a.md".parse().unwrap()),
            version: Some(version(1)),
            frontmatter_present: true,
            unavailable: false,
        }
    }

    #[test]
    fn literal_spans_must_match_the_snippet_text() {
        let mut jump = JumpCheck::snippet(
            snippet("hello world", span(1, 1, 12), vec![span(1, 7, 12)]),
            true,
        )
        .unwrap();
        let view = view(
            "a.md",
            1,
            vec![view_line(
                vec![text_span("hello world", Some(span(1, 1, 12)))],
                Some(span(1, 1, 12)),
            )],
        );
        let observation = jump.observe(&view, &MetadataJumpInfo::default());
        assert_eq!(observation.verdict, JumpVerdict::Match);
        assert_eq!(jump.highlight_spans(), vec![span(1, 7, 12)]);
    }

    #[test]
    fn a_mismatched_span_wins_even_when_other_parts_match() {
        let mut jump = JumpCheck::snippet(
            snippet(
                "中文检索",
                span(2, 1, 5),
                vec![span(2, 1, 3), span(2, 3, 5)],
            ),
            true,
        )
        .unwrap();
        let view = view(
            "a.md",
            1,
            vec![view_line(
                vec![
                    text_span("中文", Some(span(2, 1, 3))),
                    text_span("检X", Some(span(2, 3, 5))),
                ],
                Some(span(2, 1, 5)),
            )],
        );
        let observation = jump.observe(&view, &MetadataJumpInfo::default());
        assert_eq!(observation.verdict, JumpVerdict::Mismatch);
        assert!(jump.highlight_spans().is_empty());
    }

    #[test]
    fn missing_second_range_or_prefix_only_is_unknown() {
        let mut jump = JumpCheck::snippet(
            snippet(
                "中文检索",
                span(2, 1, 5),
                vec![span(2, 1, 3), span(2, 3, 5)],
            ),
            true,
        )
        .unwrap();
        let view = view(
            "a.md",
            1,
            vec![view_line(
                vec![text_span("中文", Some(span(2, 1, 3)))],
                Some(span(2, 1, 3)),
            )],
        );
        let observation = jump.observe(&view, &MetadataJumpInfo::default());
        assert_eq!(observation.verdict, JumpVerdict::Unknown);
        assert!(jump.highlight_spans().is_empty());
    }

    #[test]
    fn entities_and_escapes_are_decoded_before_comparison() {
        let mut jump = JumpCheck::snippet(
            snippet("a &gt; b", span(1, 1, 8), vec![span(1, 3, 7)]),
            true,
        )
        .unwrap();
        let rendered = view(
            "a.md",
            1,
            vec![view_line(
                vec![
                    text_span("a ", Some(span(1, 1, 3))),
                    text_span(">", Some(span(1, 3, 7))),
                    text_span(" b", Some(span(1, 7, 9))),
                ],
                Some(span(1, 1, 9)),
            )],
        );
        let observation = jump.observe(&rendered, &MetadataJumpInfo::default());
        assert_eq!(observation.verdict, JumpVerdict::Match);

        let mut jump =
            JumpCheck::snippet(snippet(r"\*x", span(1, 1, 4), vec![span(1, 1, 4)]), true).unwrap();
        let view = view(
            "a.md",
            1,
            vec![view_line(
                vec![text_span("*x", Some(span(1, 1, 4)))],
                Some(span(1, 1, 4)),
            )],
        );
        assert_eq!(
            jump.observe(&view, &MetadataJumpInfo::default()).verdict,
            JumpVerdict::Match
        );
    }

    #[test]
    fn unknown_named_entities_are_unknown_not_mismatch() {
        let mut jump =
            JumpCheck::snippet(snippet("&copy;", span(1, 1, 7), vec![span(1, 1, 7)]), true)
                .unwrap();
        let view = view(
            "a.md",
            1,
            vec![view_line(
                vec![text_span("©", Some(span(1, 1, 7)))],
                Some(span(1, 1, 7)),
            )],
        );
        assert_eq!(
            jump.observe(&view, &MetadataJumpInfo::default()).verdict,
            JumpVerdict::Unknown
        );
    }

    #[test]
    fn a_changed_entity_with_equal_length_is_a_mismatch() {
        let mut jump = JumpCheck::snippet(
            snippet("a &gt; b", span(1, 1, 8), vec![span(1, 3, 7)]),
            true,
        )
        .unwrap();
        let view = view(
            "a.md",
            1,
            vec![view_line(
                vec![
                    text_span("a ", Some(span(1, 1, 3))),
                    text_span("<", Some(span(1, 3, 7))),
                ],
                Some(span(1, 1, 7)),
            )],
        );
        assert_eq!(
            jump.observe(&view, &MetadataJumpInfo::default()).verdict,
            JumpVerdict::Mismatch
        );
    }

    #[test]
    fn tabs_match_one_or_more_spaces() {
        let mut jump =
            JumpCheck::snippet(snippet("a\tb", span(1, 1, 4), vec![span(1, 1, 4)]), true).unwrap();
        let view = view(
            "a.md",
            1,
            vec![view_line(
                vec![text_span("a   b", Some(span(1, 1, 4)))],
                Some(span(1, 1, 4)),
            )],
        );
        assert_eq!(
            jump.observe(&view, &MetadataJumpInfo::default()).verdict,
            JumpVerdict::Match
        );
    }

    #[test]
    fn pagination_accumulates_verified_ranges_only_within_one_version() {
        let mut jump = JumpCheck::snippet(
            snippet(
                "中文检索",
                span(2, 1, 5),
                vec![span(2, 1, 3), span(2, 3, 5)],
            ),
            true,
        )
        .unwrap();
        let first_page = view(
            "a.md",
            1,
            vec![view_line(
                vec![text_span("中文", Some(span(2, 1, 3)))],
                Some(span(2, 1, 3)),
            )],
        );
        assert_eq!(
            jump.observe(&first_page, &MetadataJumpInfo::default())
                .verdict,
            JumpVerdict::Unknown
        );
        let second_page = view(
            "a.md",
            1,
            vec![view_line(
                vec![text_span("检索", Some(span(2, 3, 5)))],
                Some(span(2, 3, 5)),
            )],
        );
        assert_eq!(
            jump.observe(&second_page, &MetadataJumpInfo::default())
                .verdict,
            JumpVerdict::Match
        );

        let changed_version = view(
            "a.md",
            2,
            vec![view_line(
                vec![text_span("中文", Some(span(2, 1, 3)))],
                Some(span(2, 1, 3)),
            )],
        );
        assert_eq!(
            jump.observe(&changed_version, &MetadataJumpInfo::default())
                .verdict,
            JumpVerdict::Unknown
        );
    }

    #[test]
    fn highlights_before_the_first_source_span_become_a_metadata_hit() {
        let mut jump = JumpCheck::snippet(
            snippet("owner: team", span(1, 1, 12), vec![span(1, 1, 6)]),
            true,
        )
        .unwrap();
        let view = view("a.md", 1, Vec::new());
        let observation = jump.observe(&view, &metadata_hit());
        assert!(observation.metadata_hit);
        assert!(jump.highlight_spans().is_empty());

        let mut without_frontmatter = metadata_hit();
        without_frontmatter.frontmatter_present = false;
        let observation = jump.observe(&view, &without_frontmatter);
        assert!(!observation.metadata_hit);
        assert_eq!(observation.verdict, JumpVerdict::Unknown);
    }

    #[test]
    fn metadata_version_must_match_and_current_page_without_source_is_not_enough() {
        let body_view = view(
            "a.md",
            1,
            vec![view_line(vec![text_span("body", None)], None)],
        );
        let mut jump = JumpCheck::snippet(
            snippet("owner: team", span(1, 1, 12), vec![span(1, 1, 6)]),
            true,
        )
        .unwrap();
        let mut wrong_version = metadata_hit();
        wrong_version.version = Some(version(2));
        assert!(!jump.observe(&body_view, &wrong_version).metadata_hit);
        // The page has layout lines but no source coordinates; this is not a
        // confirmed empty document.
        assert!(!jump.observe(&body_view, &metadata_hit()).metadata_hit);

        let empty = view("a.md", 1, Vec::new());
        assert!(jump.observe(&empty, &metadata_hit()).metadata_hit);
    }

    #[test]
    fn a_backlink_matches_only_when_its_visible_spans_point_to_the_target() {
        let target: DocumentPath = "target.md".parse().unwrap();
        let mut jump = JumpCheck::link_to(target.clone(), span(3, 2, 6));
        let linked = |path: Option<&str>| {
            let mut span = text_span("link", Some(span(3, 2, 6)));
            span.link = Some(ViewLink {
                target: "target.md".to_owned(),
                kind: LinkKind::Document,
                anchor: None,
                resolved_path: path.map(|value| value.parse().unwrap()),
            });
            span
        };
        let matched = view(
            "source.md",
            1,
            vec![view_line(
                vec![linked(Some("target.md"))],
                Some(span(3, 2, 6)),
            )],
        );
        assert_eq!(
            jump.observe(&matched, &MetadataJumpInfo::default()).verdict,
            JumpVerdict::Match
        );
        assert_eq!(jump.highlight_spans(), vec![span(3, 2, 6)]);

        let wrong = view(
            "source.md",
            1,
            vec![view_line(
                vec![linked(Some("other.md"))],
                Some(span(3, 2, 6)),
            )],
        );
        assert_eq!(
            jump.observe(&wrong, &MetadataJumpInfo::default()).verdict,
            JumpVerdict::Mismatch
        );
        assert!(jump.highlight_spans().is_empty());

        let missing = view("source.md", 1, Vec::new());
        assert_eq!(
            jump.observe(&missing, &MetadataJumpInfo::default()).verdict,
            JumpVerdict::Unknown
        );
    }

    #[test]
    fn a_backlink_with_a_soft_break_does_not_mismatch() {
        let target: DocumentPath = "target.md".parse().unwrap();
        let link_source = SourceSpan::new(pos(1, 1), pos(2, 20)).unwrap();
        let mut jump = JumpCheck::link_to(target.clone(), link_source);
        let mut first = text_span("foo", Some(span(1, 2, 5)));
        first.link = Some(ViewLink {
            target: "target.md".to_owned(),
            kind: LinkKind::Document,
            anchor: None,
            resolved_path: Some(target.clone()),
        });
        let break_span = SourceSpan::new(pos(1, 5), pos(2, 1)).unwrap();
        let soft_break = text_span(" ", Some(break_span));
        let mut second = text_span("bar", Some(span(2, 1, 4)));
        second.link = Some(ViewLink {
            target: "target.md".to_owned(),
            kind: LinkKind::Document,
            anchor: None,
            resolved_path: Some(target),
        });
        let view = view(
            "source.md",
            1,
            vec![view_line(
                vec![first, soft_break, second],
                Some(link_source),
            )],
        );
        assert_eq!(
            jump.observe(&view, &MetadataJumpInfo::default()).verdict,
            JumpVerdict::Match
        );
        assert_eq!(jump.highlight_spans(), vec![link_source]);
    }

    #[test]
    fn hits_inside_media_fallback_are_unknown_not_mismatch() {
        let formula = span(1, 1, 6);
        let mut rendered = view(
            "a.md",
            1,
            vec![view_line(
                vec![text_span("a^2", Some(formula))],
                Some(formula),
            )],
        );
        rendered.diagnostics.push(ViewDiagnostic {
            severity: Severity::Warning,
            code: ErrorCode::new("layout.media_fallback").unwrap(),
            message: "media is shown as fallback text".to_owned(),
            source_span: Some(formula),
            related: Vec::new(),
        });
        let mut jump =
            JumpCheck::snippet(snippet("$a^2$", formula, vec![span(1, 2, 5)]), true).unwrap();
        let observation = jump.observe(&rendered, &MetadataJumpInfo::default());
        assert_eq!(observation.verdict, JumpVerdict::Unknown);
        assert!(jump.highlight_spans().is_empty());
    }

    #[test]
    fn a_wrapped_space_gap_is_still_a_match() {
        let mut jump = JumpCheck::snippet(
            snippet("alpha beta", span(1, 1, 11), vec![span(1, 1, 11)]),
            true,
        )
        .unwrap();
        let rendered = view(
            "a.md",
            1,
            vec![
                view_line(
                    vec![text_span("alpha", Some(span(1, 1, 6)))],
                    Some(span(1, 1, 6)),
                ),
                view_line(
                    vec![text_span("beta", Some(span(1, 7, 11)))],
                    Some(span(1, 7, 11)),
                ),
            ],
        );
        assert_eq!(
            jump.observe(&rendered, &MetadataJumpInfo::default())
                .verdict,
            JumpVerdict::Match
        );
        assert_eq!(jump.highlight_spans(), vec![span(1, 1, 11)]);
    }
}
