//! Links in the visible lines.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::sync::Arc;

use mdctrl_core::{DocumentState, ErrorReport, LinkKind};
use mdctrl_protocol::domain::common::LinkKind as WireLinkKind;
use mdctrl_protocol::domain::view::ViewLink;
use mdctrl_protocol::{AnchorId, DocumentPath};
use mdctrl_render::{DocModel, LinkId, RenderView};

use crate::dispatch::{QueryContext, describe_for_log};
use crate::logging::Log;
use crate::model::{ModelCache, model_key};
use crate::workspace::{
    TargetEvidence, WorkspaceHandle, WorkspaceSnapshot, classify_link, materialize_link,
};

/// What the links of a view are compared with.
///
/// There is no index yet. SV-13 adds its anchors for documents whose models are not loaded.
pub(crate) struct LinkContext {
    pub snapshot: WorkspaceSnapshot,
    pub workspace: Arc<WorkspaceHandle>,
}

/// Knowledge about link targets for one view. Looks up every file at most once.
pub(super) struct Evidence<'a> {
    source: &'a DocumentPath,
    model: &'a DocModel,
    context: &'a LinkContext,
    models: &'a ModelCache,
    documents: RefCell<BTreeMap<DocumentPath, bool>>,
    files: RefCell<BTreeMap<DocumentPath, bool>>,
}

impl<'a> Evidence<'a> {
    pub(super) fn new(
        source: &'a DocumentPath,
        model: &'a DocModel,
        context: &'a LinkContext,
        models: &'a ModelCache,
    ) -> Self {
        Self {
            source,
            model,
            context,
            models,
            documents: RefCell::default(),
            files: RefCell::default(),
        }
    }
}

impl TargetEvidence for Evidence<'_> {
    fn has_document(&self, path: &DocumentPath) -> bool {
        let LinkContext {
            snapshot,
            workspace,
        } = self.context;
        // Only a complete scan proves that a document does not exist.
        snapshot.get(path).is_some()
            || (!snapshot.is_complete
                && once(&self.documents, path, || workspace.has_document(path)))
    }

    /// A Markdown file that is not in the list cannot be opened, so it does not count either.
    fn has_resource(&self, path: &DocumentPath) -> bool {
        !is_markdown(path) && once(&self.files, path, || self.context.workspace.has_file(path))
    }

    fn has_anchor(&self, path: &DocumentPath, anchor: &AnchorId) -> Option<bool> {
        let contains = |model: &DocModel| model.outline.iter().any(|node| node.anchor == *anchor);
        if path == self.source {
            return Some(contains(self.model));
        }
        let published = self.context.snapshot.get(path)?;
        if published.document.state() != DocumentState::Present {
            return None;
        }
        let version = published.document.version()?;
        let model = self.models.get(&model_key(&version.fingerprint))?;
        Some(contains(&model))
    }
}

fn once(
    known: &RefCell<BTreeMap<DocumentPath, bool>>,
    path: &DocumentPath,
    look: impl FnOnce() -> bool,
) -> bool {
    let mut known = known.borrow_mut();
    *known.entry(path.clone()).or_insert_with(look)
}

pub(super) fn is_markdown(path: &DocumentPath) -> bool {
    let extension = path.file_name().rsplit_once('.');
    extension.is_some_and(|(_, extension)| {
        ["md", "markdown"]
            .iter()
            .any(|known| extension.eq_ignore_ascii_case(known))
    })
}

/// Resolves the links of the visible lines. A link that cannot be resolved because of a defect is
/// left out, and its text stays.
pub(super) fn visible(
    view: &RenderView,
    evidence: &Evidence<'_>,
    log: &Log,
    context: &QueryContext,
) -> Result<BTreeMap<LinkId, ViewLink>, ErrorReport> {
    let mut found = BTreeMap::new();
    let spans = view.lines.iter().flat_map(|line| &line.spans);
    for id in spans.filter_map(|span| span.link) {
        if found.contains_key(&id) {
            continue;
        }
        // Looking for a file can take long.
        context.check()?;
        let link = resolve(id, evidence);
        if let Err(cause) = &link {
            log.error(&format!("link {} of a view is left out: {cause}", id.0));
        }
        found.insert(id, link.ok());
    }
    let resolved = found.into_iter();
    Ok(resolved
        .filter_map(|(id, link)| Some((id, link?)))
        .collect())
}

fn resolve(id: LinkId, evidence: &Evidence<'_>) -> Result<ViewLink, String> {
    let link = usize::try_from(id.0)
        .ok()
        .and_then(|index| evidence.model.links.get(index))
        .ok_or("it does not exist")?;
    let source = materialize_link(&evidence.model.source_map, link)
        .map_err(|report| describe_for_log(&report))?;
    let link = classify_link(evidence.source, &source, evidence);
    Ok(ViewLink {
        target: link.target,
        kind: match link.kind {
            LinkKind::Document => WireLinkKind::Document,
            LinkKind::Resource => WireLinkKind::Resource,
            LinkKind::External => WireLinkKind::External,
            LinkKind::Unresolved => WireLinkKind::Unresolved,
        },
        anchor: link.anchor,
        resolved_path: link.resolved_path,
    })
}
