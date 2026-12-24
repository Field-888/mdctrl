//! Views: the visible part of a document with links, positions and diagnostics.
//!
//! Render does the layout and cuts out the lines. This module selects the part to show, resolves
//! the links in it and converts the result. It never changes texts or widths.

mod diagnostics;
mod links;
mod project;
mod viewport;

use std::sync::Arc;

use mdctrl_core::ErrorReport;
use mdctrl_protocol::domain::view::View;
use mdctrl_protocol::{DocumentVersion, Viewport};
use mdctrl_render::{DocLayoutKey, DocModel, ViewInput, render_view};

use crate::dispatch::{QueryContext, internal};
use crate::logging::Log;
use crate::model::{ModelCache, model_key};
use crate::workspace::PublishedDocument;

pub(crate) use links::LinkContext;
pub(crate) use project::block_id;
pub(crate) use viewport::{Locate, check_viewport};

/// Everything a view is made of. Nothing of it changes while the view is made.
pub(crate) struct ViewInputs {
    pub document: Arc<PublishedDocument>,
    /// Version of the document that `model` belongs to.
    pub version: DocumentVersion,
    pub model: Arc<DocModel>,
    /// Requested part, which passed [`check_viewport`].
    pub viewport: Viewport,
    pub locate: Option<Locate>,
    pub links: LinkContext,
}

/// Makes views on the query threads.
#[derive(Clone)]
pub(crate) struct ViewAssembler {
    models: Arc<ModelCache>,
    log: Log,
}

impl ViewAssembler {
    pub(crate) fn new(models: Arc<ModelCache>, log: Log) -> Self {
        Self { models, log }
    }

    pub(crate) fn assemble(
        &self,
        inputs: ViewInputs,
        context: &QueryContext,
    ) -> Result<View, ErrorReport> {
        let ViewInputs {
            document,
            version,
            model,
            mut viewport,
            locate,
            links,
        } = inputs;
        let path = document.document.path();
        let key = DocLayoutKey {
            doc_model_key: model_key(&version.fingerprint),
            width: viewport.width,
        };
        // The request may have waited in the queue of the query threads.
        context.check()?;
        let layout = self.models.layout(&key, &model)?;
        // The layout stays in the cache, so a request that comes too late is not in vain.
        context.check()?;
        viewport.start_line = viewport::start_line(&layout, &model.source_map, viewport, locate);
        let rendered = render_view(ViewInput {
            document: path.clone(),
            version,
            viewport,
            doc_model: &model,
            layout: &layout,
        })
        .map_err(internal)?;
        let evidence = links::Evidence::new(path, &model, &links, &self.models);
        let links = links::visible(&rendered, &evidence, &self.log, context)?;
        let shows_start =
            viewport.start_line == 0 && (viewport.height > 0 || layout.total_lines == 0);
        let conflict = shows_start.then(|| diagnostics::tag_conflict(&model));
        let mut view = project::view(rendered, &links)?;
        view.diagnostics.extend(conflict.transpose()?.flatten());
        Ok(view)
    }
}

#[cfg(test)]
mod tests;
