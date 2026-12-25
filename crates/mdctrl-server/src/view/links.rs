//! Links in the visible lines.

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use mdctrl_core::{DocumentLink, DocumentState, ErrorReport, LinkKind};
use mdctrl_protocol::domain::common::LinkKind as WireLinkKind;
use mdctrl_protocol::domain::view::ViewLink;
use mdctrl_protocol::{AnchorId, DocumentFingerprint, DocumentPath};
use mdctrl_render::{DocModel, LinkId, RenderView};

use crate::dispatch::{QueryContext, describe_for_log};
use crate::index::IndexHandle;
use crate::logging::Log;
use crate::model::{ModelCache, model_key};
use crate::util::Positions;
use crate::workspace::{
    LinkSource, Resources, TargetEvidence, TargetPath, WorkspaceHandle, WorkspaceSnapshot,
    classify_link, materialize_link, resolve_target, shown_target,
};

/// What the links of a view are compared with.
pub(crate) struct LinkContext {
    pub snapshot: WorkspaceSnapshot,
    pub workspace: Arc<WorkspaceHandle>,
    /// Knows the anchors of documents whose models are not loaded. A server can be without one.
    pub index: Option<IndexHandle>,
}

/// Knowledge about link targets for one view. Looks up everything at most once.
struct Evidence<'a> {
    source: &'a DocumentPath,
    model: &'a DocModel,
    links: &'a LinkContext,
    models: &'a ModelCache,
    /// Documents that the scan has not met yet.
    unmet: BTreeSet<DocumentPath>,
    resources: Resources,
    /// Answers of the index.
    anchors: RefCell<BTreeMap<(DocumentPath, AnchorId), Option<bool>>>,
    context: &'a QueryContext,
}

impl Evidence<'_> {
    /// Asks the index, unless that would mean to wait. It may have an older content.
    fn ask_index(
        &self,
        path: &DocumentPath,
        fingerprint: &DocumentFingerprint,
        anchor: &AnchorId,
    ) -> Option<bool> {
        let index = self.links.index.as_ref()?;
        let ask = || {
            let found = index.try_read(self.context, |snapshot| {
                snapshot.has_anchor(path, fingerprint, anchor)
            });
            // The view does without an index that cannot be read.
            found?.ok()?
        };
        let mut anchors = self.anchors.borrow_mut();
        let key = (path.clone(), anchor.clone());
        *anchors.entry(key).or_insert_with(ask)
    }
}

impl TargetEvidence for Evidence<'_> {
    fn has_document(&self, path: &DocumentPath) -> bool {
        self.links.snapshot.get(path).is_some() || self.unmet.contains(path)
    }

    fn has_resource(&self, path: &DocumentPath) -> bool {
        self.resources.has(path)
    }

    fn has_anchor(&self, path: &DocumentPath, anchor: &AnchorId) -> Option<bool> {
        let contains = |model: &DocModel| model.outline.iter().any(|node| node.anchor == *anchor);
        if path == self.source {
            return Some(contains(self.model));
        }
        let published = self.links.snapshot.get(path)?;
        if published.document.state() != DocumentState::Present {
            return None;
        }
        let version = published.document.version()?;
        match self.models.get(&model_key(&version.fingerprint)) {
            Some(model) => Some(contains(&model)),
            None => self.ask_index(path, &version.fingerprint, anchor),
        }
    }
}

/// Resolves the links of the visible lines. A link that cannot be read because of a defect is
/// left out, and its text stays.
pub(super) fn visible(
    view: &RenderView,
    model: &DocModel,
    links: &LinkContext,
    models: &ModelCache,
    log: &Log,
    context: &QueryContext,
) -> Result<BTreeMap<LinkId, ViewLink>, ErrorReport> {
    let spans = view.lines.iter().flat_map(|line| &line.spans);
    let ids: BTreeSet<_> = spans.filter_map(|span| span.link).collect();
    let mut sources = Vec::with_capacity(ids.len());
    let mut positions = Positions::new(&model.source_map);
    for id in ids {
        match read_link(model, &mut positions, id) {
            Ok(source) => sources.push((id, source)),
            Err(cause) => log.error(&format!("link {} of a view is left out: {cause}", id.0)),
        }
    }
    let evidence = Evidence {
        source: &view.document,
        model,
        links,
        models,
        unmet: find_unmet(&view.document, &sources, links),
        resources: Resources::new(Arc::clone(&links.workspace)),
        anchors: RefCell::default(),
        context,
    };
    let mut found = BTreeMap::new();
    for (id, source) in sources {
        // Looking for a file can take long.
        context.check()?;
        let link = classify_link(&view.document, &source, &evidence);
        found.insert(id, project(link));
    }
    Ok(found)
}

fn read_link(
    model: &DocModel,
    positions: &mut Positions<'_>,
    id: LinkId,
) -> Result<LinkSource, String> {
    let index = usize::try_from(id.0).ok();
    let link = index.and_then(|index| model.links.get(index));
    let link = link.ok_or("it does not exist")?;
    materialize_link(positions, link).map_err(|report| describe_for_log(&report))
}

/// Looks for the targets that are not in the list while the scan is running. All of them share one
/// walk, because a table of contents can have hundreds in the same directories.
fn find_unmet(
    source: &DocumentPath,
    sources: &[(LinkId, LinkSource)],
    links: &LinkContext,
) -> BTreeSet<DocumentPath> {
    // Only a complete scan proves that a document does not exist.
    if links.snapshot.is_complete() {
        return BTreeSet::new();
    }
    let targets = sources.iter().filter_map(|(_, link)| {
        let TargetPath::Workspace(path) = resolve_target(source, link) else {
            return None;
        };
        links.snapshot.get(&path).is_none().then_some(path)
    });
    links.workspace.existing_documents(&targets.collect())
}

fn project(link: DocumentLink) -> ViewLink {
    ViewLink {
        target: shown_target(link.target, link.kind == LinkKind::External),
        kind: match link.kind {
            LinkKind::Document => WireLinkKind::Document,
            LinkKind::Resource => WireLinkKind::Resource,
            LinkKind::External => WireLinkKind::External,
            LinkKind::Unresolved => WireLinkKind::Unresolved,
        },
        anchor: link.anchor,
        resolved_path: link.resolved_path,
    }
}
