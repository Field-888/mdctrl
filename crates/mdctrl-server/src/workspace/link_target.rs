//! Resolution of link targets, shared by views and the index.
//!
//! Both use the same rules, so a link has the same kind while reading and in the link lists.

use mdctrl_core::{DocumentLink, ErrorReport, LinkResolution, ResolvedTarget};
use mdctrl_protocol::{AnchorId, DocumentPath, SourceSpan};
use mdctrl_render::source::text::link_target_text;
use mdctrl_render::{ByteSpan, DocLink, LinkSyntax, SourceError, SourceMap};

use super::root::is_internal_name;
use crate::dispatch::internal;
use crate::util::Positions;

/// Schemes that lead out of the workspace. All others are refused.
const EXTERNAL_SCHEMES: [&str; 3] = ["http", "https", "mailto"];

/// Longest target in a reply, in bytes. An image can be a part of its target, and then the whole
/// reply would be too large to be sent.
const MAX_TARGET: usize = 1024;
/// Same for addresses, which clients show completely. Web servers do not accept longer ones.
const MAX_ADDRESS: usize = 8 * 1024;

/// Where a link leads as far as its text tells.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) enum TargetPath {
    External,
    SameDocument,
    /// Lexically valid. It is not known whether something exists there.
    Workspace(DocumentPath),
    /// Never leads to a document or another file.
    Rejected(ResolvedTarget),
}

/// A link whose texts no longer depend on the document model.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct LinkSource {
    /// Text of the target without escapes and entities, including the fragment.
    pub raw_target: String,
    /// Text after `#`, before percent decoding. Never empty.
    pub anchor: Option<String>,
    pub syntax: LinkSyntax,
    pub source_span: SourceSpan,
}

/// What is known about the targets of links.
pub(crate) trait TargetEvidence {
    /// Returns whether a document exists.
    fn has_document(&self, path: &DocumentPath) -> bool;
    /// Returns whether a file exists that is not a document. Directories do not count.
    fn has_resource(&self, path: &DocumentPath) -> bool;
    /// Returns whether a document has an anchor, or `None` when its anchors are not known.
    fn has_anchor(&self, path: &DocumentPath, anchor: &AnchorId) -> Option<bool>;
}

/// Takes the texts of a link out of its model. `positions` must belong to the same model.
///
/// Fails only when the model is defective.
pub(crate) fn materialize_link(
    positions: &mut Positions<'_>,
    link: &DocLink,
) -> Result<LinkSource, ErrorReport> {
    let source_map = positions.source();
    let text = |span| match link.syntax {
        LinkSyntax::Autolink => address_text(source_map, span),
        _ => link_target_text(source_map, span).map(|found| found.text),
    };
    let anchor = link.anchor.map(text).transpose().map_err(internal)?;
    let start = positions.position(link.source_span.start());
    let end = positions.position(link.source_span.end());
    Ok(LinkSource {
        raw_target: text(link.target).map_err(internal)?,
        anchor: anchor.filter(|anchor| !anchor.is_empty()),
        syntax: link.syntax,
        source_span: SourceSpan::new(start.map_err(internal)?, end.map_err(internal)?)
            .map_err(internal)?,
    })
}

/// Decodes the entities of an address. A backslash is an ordinary character there.
fn address_text(source_map: &SourceMap, span: ByteSpan) -> Result<String, SourceError> {
    let raw = source_map.slice(span)?;
    let mut text = String::with_capacity(raw.len());
    let mut start = span.start();
    // No entity contains a backslash, so the parts can be decoded one by one.
    for (index, part) in raw.split('\\').enumerate() {
        if index > 0 {
            text.push('\\');
            start += 1;
        }
        let size = part.len();
        let size = u32::try_from(size).map_err(|_| SourceError::TooLarge { size })?;
        let part = ByteSpan::new(start, start + size)?;
        text.push_str(&link_target_text(source_map, part)?.text);
        start += size;
    }
    Ok(text)
}

/// Resolves the text of a target relative to the document that contains the link.
pub(crate) fn resolve_target(source: &DocumentPath, link: &LinkSource) -> TargetPath {
    let target = link.raw_target.as_str();
    // Separated before decoding, so `%23` belongs to the name of a file.
    let path = target.split_once('#').map_or(target, |(path, _)| path);
    if path.is_empty() {
        return TargetPath::SameDocument;
    }
    // Asked first, because `www.example.org:8080` looks like an address with a scheme.
    let is_web_name = path
        .get(..4)
        .is_some_and(|start| start.eq_ignore_ascii_case("www."));
    if link.syntax == LinkSyntax::Autolink && is_web_name {
        return TargetPath::External;
    }
    match scheme(path) {
        Some(scheme) => {
            let mut known = EXTERNAL_SCHEMES.iter();
            return if known.any(|known| scheme.eq_ignore_ascii_case(known)) {
                TargetPath::External
            } else {
                TargetPath::Rejected(ResolvedTarget::Invalid)
            };
        }
        // A mail address such as `me@example.org` has none.
        None if link.syntax == LinkSyntax::Autolink || path.starts_with("//") => {
            return TargetPath::External;
        }
        None => {}
    }
    let Some(path) = percent_decode(path) else {
        return TargetPath::Rejected(ResolvedTarget::Invalid);
    };
    // Everything below sees the decoded text, so an encoded `..` or `/` has its usual meaning.
    if path.starts_with('/') || path.contains(['\\', '\0']) || has_drive(&path) {
        return TargetPath::Rejected(ResolvedTarget::Invalid);
    }
    let mut segments: Vec<_> = source.segments().collect();
    segments.pop();
    for segment in path.split('/') {
        match segment {
            "" | "." => {}
            ".." => {
                if segments.pop().is_none() {
                    return TargetPath::Rejected(ResolvedTarget::OutsideWorkspace);
                }
            }
            name => segments.push(name),
        }
    }
    if segments.iter().any(|name| is_internal_name(name.as_ref())) {
        return TargetPath::Rejected(ResolvedTarget::Internal);
    }
    if matches!(path.rsplit('/').next(), Some("" | "." | "..")) {
        return TargetPath::Rejected(ResolvedTarget::Directory);
    }
    DocumentPath::new(segments.join("/")).map_or(
        TargetPath::Rejected(ResolvedTarget::Invalid),
        TargetPath::Workspace,
    )
}

/// Decides about the kind of a link. An anchor that nothing is known about counts as existing.
pub(crate) fn classify_link(
    source: &DocumentPath,
    link: &LinkSource,
    evidence: &dyn TargetEvidence,
) -> DocumentLink {
    resolve_link(source, link, evidence).link
}

/// A link with what is known about its target, also when it is broken.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct ResolvedLink {
    pub link: DocumentLink,
    /// Decoded anchor, when the target is a document.
    pub anchor: Option<AnchorId>,
    /// Whether the document has the anchor. `None` without an anchor, and when it is not known.
    pub anchor_exists: Option<bool>,
}

/// Same as [`classify_link`], with the facts behind the decision.
pub(crate) fn resolve_link(
    source: &DocumentPath,
    link: &LinkSource,
    evidence: &dyn TargetEvidence,
) -> ResolvedLink {
    let (mut target, resolved_path) = match resolve_target(source, link) {
        TargetPath::External => (ResolvedTarget::External, None),
        TargetPath::Rejected(target) => (target, None),
        TargetPath::SameDocument => (ResolvedTarget::Document, Some(source.clone())),
        TargetPath::Workspace(path) => {
            let target = if evidence.has_document(&path) {
                ResolvedTarget::Document
            } else if evidence.has_resource(&path) {
                ResolvedTarget::Resource
            } else {
                ResolvedTarget::Missing
            };
            (target, Some(path))
        }
    };
    let mut anchor = None;
    let mut anchor_exists = None;
    if let (ResolvedTarget::Document, Some(path), Some(text)) =
        (target, &resolved_path, &link.anchor)
    {
        // No heading has an anchor that is not valid text.
        match percent_decode(text).map(AnchorId::new) {
            Some(Ok(decoded)) => {
                anchor_exists = evidence.has_anchor(path, &decoded);
                anchor = Some(decoded);
            }
            _ => {
                anchor_exists = Some(false);
                target = ResolvedTarget::Missing;
            }
        }
    }
    let resolution = LinkResolution {
        target,
        resolved_path,
        anchor_exists: anchor_exists.unwrap_or(true),
    };
    let link = DocumentLink::classify(
        link.raw_target.clone(),
        anchor.clone(),
        link.source_span,
        resolution,
    );
    ResolvedLink {
        link,
        anchor,
        anchor_exists,
    }
}

/// Target of a link as clients get it. A very long one is cut and ends with `…`.
pub(crate) fn shown_target(mut target: String, is_external: bool) -> String {
    let limit = if is_external { MAX_ADDRESS } else { MAX_TARGET };
    if target.len() > limit {
        target.truncate(target.floor_char_boundary(limit));
        target.push('…');
    }
    target
}

fn scheme(target: &str) -> Option<&str> {
    let (scheme, _) = target.split_once(':')?;
    let is_scheme = scheme.starts_with(|first: char| first.is_ascii_alphabetic())
        && scheme
            .chars()
            .all(|found| found.is_ascii_alphanumeric() || matches!(found, '+' | '-' | '.'));
    is_scheme.then_some(scheme)
}

fn has_drive(path: &str) -> bool {
    matches!(path.as_bytes(), [letter, b':', ..] if letter.is_ascii_alphabetic())
}

/// Decodes a text once. A `%` without two hexadecimal digits stands for itself.
///
/// `None` when the result is not UTF-8.
fn percent_decode(text: &str) -> Option<String> {
    let digit = |byte: u8| {
        let digit = char::from(byte).to_digit(16);
        digit.and_then(|digit| u8::try_from(digit).ok())
    };
    let mut bytes = Vec::with_capacity(text.len());
    let mut rest = text.as_bytes();
    while let [first, tail @ ..] = rest {
        let encoded = match (first, tail) {
            (b'%', [high, low, ..]) => digit(*high).zip(digit(*low)),
            _ => None,
        };
        if let Some((high, low)) = encoded {
            bytes.push(high << 4 | low);
            rest = &tail[2..];
        } else {
            bytes.push(*first);
            rest = tail;
        }
    }
    String::from_utf8(bytes).ok()
}

#[cfg(test)]
#[path = "link_target_tests.rs"]
mod tests;
