//! Projection of core documents to the protocol.

use mdctrl_core as core;
use mdctrl_protocol::domain::document as wire;

/// Unknown sizes and times are left out, never replaced by zero.
pub(super) fn summary(document: &core::Document) -> wire::DocumentSummary {
    let summary = document.summary();
    let builtin = summary.tags.builtin.map(|tag| tag.as_str().to_owned());
    wire::DocumentSummary {
        path: summary.path,
        title: summary.title,
        state: match summary.state {
            core::DocumentState::Present => wire::DocumentState::Present,
            core::DocumentState::Unreadable => wire::DocumentState::Unreadable,
            core::DocumentState::Unknown => wire::DocumentState::Unknown,
            core::DocumentState::Deleted => wire::DocumentState::Deleted,
        },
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
