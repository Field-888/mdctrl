//! Diagnostics about the whole document that render does not know.

use mdctrl_core::{BuiltinTag, ErrorReport, TagSet};
use mdctrl_protocol::domain::common::Severity;
use mdctrl_protocol::domain::view::ViewDiagnostic;
use mdctrl_protocol::{ErrorCode, SourceSpan, Value};
use mdctrl_render::DocModel;

use crate::dispatch::internal;

const TAG_CONFLICT: &str = "document.tag_conflict";

/// Reports built-in tags that have no effect, because a document can have only one.
pub(super) fn tag_conflict(model: &DocModel) -> Result<Option<ViewDiagnostic>, ErrorReport> {
    let metadata = &model.metadata;
    let raw = match metadata.frontmatter.get("tags") {
        Some(Value::String(tag)) => vec![tag.clone()],
        Some(Value::Array(items)) => {
            let tags = items.iter().map(|item| match item {
                Value::String(tag) => Some(tag.clone()),
                _ => None,
            });
            // Render ignores a list with anything else in it, and reports that itself.
            tags.collect::<Option<_>>().unwrap_or_default()
        }
        _ => Vec::new(),
    };
    let found = TagSet::classify(&raw);
    let (Some(used), false) = (found.tags.builtin, found.ignored_builtin.is_empty()) else {
        return Ok(None);
    };
    let ignored = found.ignored_builtin.into_iter().map(BuiltinTag::as_str);
    let ignored: Vec<_> = ignored.collect();
    let source_span = metadata.frontmatter_span.and_then(|span| {
        let start = model.source_map.position(span.start()).ok()?;
        let end = model.source_map.position(span.end()).ok()?;
        SourceSpan::new(start, end).ok()
    });
    Ok(Some(ViewDiagnostic {
        severity: Severity::Warning,
        code: ErrorCode::new(TAG_CONFLICT).map_err(internal)?,
        message: format!(
            "a document can have one built-in tag: `{}` is used, `{}` is ignored",
            used.as_str(),
            ignored.join("`, `")
        ),
        source_span,
        related: Vec::new(),
    }))
}
