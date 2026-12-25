//! Links in the visible lines.

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use mdctrl_core::{DocumentLink, DocumentState, ErrorReport, LinkKind};
use mdctrl_protocol::domain::common::LinkKind as WireLinkKind;
use mdctrl_protocol::domain::view::ViewLink;
use mdctrl_protocol::{AnchorId, DocumentPath};
use mdctrl_render::{DocModel, LinkId, RenderView};

use crate::dispatch::{QueryContext, describe_for_log};
use crate::logging::Log;
use crate::model::{ModelCache, model_key};
use crate::workspace::{
    LinkSource, TargetEvidence, TargetPath, WorkspaceHandle, WorkspaceSnapshot, classify_link,
    materialize_link, resolve_target,
};

/// What the links of a view are compared with.
///
/// There is no index yet. SV-13 adds its anchors for documents whose models are not loaded.
pub(crate) struct LinkContext {
    pub snapshot: WorkspaceSnapshot,
    pub workspace: Arc<WorkspaceHandle>,
}

/// Knowledge about link targets for one view. Looks up every file at most once.
struct Evidence<'a> {
    source: &'a DocumentPath,
    model: &'a DocModel,
    context: &'a LinkContext,
    models: &'a ModelCache,
    /// Documents that the scan has not met yet.
    unmet: BTreeSet<DocumentPath>,
    files: RefCell<BTreeMap<DocumentPath, bool>>,
}

impl TargetEvidence for Evidence<'_> {
    fn has_document(&self, path: &DocumentPath) -> bool {
        self.context.snapshot.get(path).is_some() || self.unmet.contains(path)
    }

    /// A Markdown file that is not in the list cannot be opened, so it does not count either.
    fn has_resource(&self, path: &DocumentPath) -> bool {
        if is_markdown(path) {
            return false;
        }
        let mut files = self.files.borrow_mut();
        let look = || self.context.workspace.has_file(path);
        *files.entry(path.clone()).or_insert_with(look)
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

pub(super) fn is_markdown(path: &DocumentPath) -> bool {
    let extension = path.file_name().rsplit_once('.');
    extension.is_some_and(|(_, extension)| {
        ["md", "markdown"]
            .iter()
            .any(|known| extension.eq_ignore_ascii_case(known))
    })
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
    for id in ids {
        match read_link(model, id) {
            Ok(source) => sources.push((id, source)),
            Err(cause) => log.error(&format!("link {} of a view is left out: {cause}", id.0)),
        }
    }
    let evidence = Evidence {
        source: &view.document,
        model,
        context: links,
        models,
        unmet: find_unmet(&view.document, &sources, links),
        files: RefCell::default(),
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

fn read_link(model: &DocModel, id: LinkId) -> Result<LinkSource, String> {
    let index = usize::try_from(id.0).ok();
    let link = index.and_then(|index| model.links.get(index));
    let link = link.ok_or("it does not exist")?;
    materialize_link(&model.source_map, link).map_err(|report| describe_for_log(&report))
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
        target: link.target,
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
