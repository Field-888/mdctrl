//! Projection of documents to the protocol.

use mdctrl_core::{self as core, ErrorReport};
use mdctrl_protocol::domain::document as wire;
use mdctrl_protocol::{BlockId, DocumentVersion, SourceSpan};
use mdctrl_render::DocModel;

use crate::assembly::DocumentChanged;
use crate::dispatch::internal;

/// Unknown sizes and times are left out, never replaced by zero.
pub(super) fn summary(document: &core::Document) -> wire::DocumentSummary {
    let summary = document.summary();
    let builtin = summary.tags.builtin.map(|tag| tag.as_str().to_owned());
    wire::DocumentSummary {
        path: summary.path,
        title: summary.title,
        state: state(summary.state),
        version: summary.version,
        size: summary.size,
        modified_at: summary.modified_at,
        lifecycle: wire::DocumentLifecycle {
            state: match summary.lifecycle.state {
                core::DocumentLifecycleState::Draft => wire::DocumentLifecycleState::Draft,
                core::DocumentLifecycleState::Review => wire::DocumentLifecycleState::Review,
                core::DocumentLifecycleState::Confirmed => wire::DocumentLifecycleState::Confirmed,
                core::DocumentLifecycleState::Archived => wire::DocumentLifecycleState::Archived,
                core::DocumentLifecycleState::Unknown => wire::DocumentLifecycleState::Unknown,
            },
            reviewed_at: summary.lifecycle.reviewed_at,
            owner: summary.lifecycle.owner,
        },
        tags: builtin.into_iter().chain(summary.tags.custom).collect(),
    }
}

fn state(state: core::DocumentState) -> wire::DocumentState {
    match state {
        core::DocumentState::Present => wire::DocumentState::Present,
        core::DocumentState::Unreadable => wire::DocumentState::Unreadable,
        core::DocumentState::Unknown => wire::DocumentState::Unknown,
        core::DocumentState::Deleted => wire::DocumentState::Deleted,
    }
}

pub(super) fn metadata(document: &core::Document) -> wire::DocumentMetadata {
    wire::DocumentMetadata {
        summary: summary(document),
        frontmatter: document.metadata().frontmatter.clone(),
    }
}

/// Projects the headings of a model. `version` must be the one that the model belongs to.
pub(super) fn outline(
    version: DocumentVersion,
    model: &DocModel,
) -> Result<wire::DocumentOutline, ErrorReport> {
    let node = |node: &mdctrl_render::OutlineNode| {
        let position = |offset| model.source_map.position(offset).map_err(internal);
        let start = position(node.span.start())?;
        let end = position(node.span.end())?;
        Ok(wire::OutlineNode {
            level: node.level,
            title: node.title.clone(),
            anchor: node.anchor.clone(),
            block_id: Some(BlockId::new(format!("b{}", node.block_id.0)).map_err(internal)?),
            source_span: SourceSpan::new(start, end).map_err(internal)?,
        })
    };
    let nodes = model.outline.iter().map(node);
    Ok(wire::DocumentOutline {
        version,
        nodes: nodes.collect::<Result<_, ErrorReport>>()?,
    })
}

pub(super) fn changed(event: &DocumentChanged) -> wire::DocumentChangedEvent {
    let published = &event.published;
    let document = &published.document;
    wire::DocumentChangedEvent {
        path: document.path().clone(),
        version: document.version().cloned(),
        state: state(document.state()),
        reason: event.reason,
        history_state: published.history,
        changed_at: published.observed_at.clone(),
    }
}
