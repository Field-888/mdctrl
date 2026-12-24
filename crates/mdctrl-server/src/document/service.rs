//! Document service.
//!
//! The list and the metadata show what is published. The outline waits until the last content that
//! was read is published, so its positions fit the view that a client requests next.

use std::rc::Rc;
use std::sync::Arc;

use mdctrl_core::{DocumentError, DocumentState, ErrorReport, WorkspaceError};
use mdctrl_protocol::DocumentPath;
use mdctrl_protocol::EventScope;
use mdctrl_protocol::domain::document::{
    DocumentListPrimitive, DocumentMetadata, DocumentMetadataPrimitive, DocumentOutline,
    DocumentOutlinePrimitive, topics,
};
use mdctrl_render::DocModel;

use super::{list, project};
use crate::assembly::{DocumentChanged, ServiceLinks, ServiceSpec};
use crate::dispatch::{Found, PathReady, QueryOutput, QueryTask, internal};
use crate::model::ParseFailure;
use crate::workspace::{Demand, PublishedDocument, SharedState};

/// Describes the document service.
pub(crate) fn service(state: &SharedState, links: &ServiceLinks, max_results: u32) -> ServiceSpec {
    let (state, links) = (Rc::clone(state), links.clone());
    ServiceSpec::new("document", move |scope| {
        let shared = Rc::clone(&state);
        scope.query::<DocumentListPrimitive>(move |query| {
            let listing = shared.borrow().listing()?;
            let reply = list::page(&listing, &query.payload, max_results)?;
            Ok(QueryOutput::Ready(reply.into()))
        })?;
        let follow_ups = links.follow_ups.clone();
        // A query changes no state, so a command loads the document.
        let demand = move |path: &DocumentPath| {
            let path = path.clone();
            follow_ups.push_for(path.clone(), Demand { path });
        };
        let load = demand.clone();
        scope.query::<DocumentMetadataPrimitive>(move |query| {
            let path = query.payload.path;
            if let Some(published) = state.borrow().document(&path)
                && published.document.state() != DocumentState::Deleted
            {
                let metadata = project::metadata(&published.document);
                return Ok(QueryOutput::Ready(metadata.into()));
            }
            // The scan may not have met the document yet, or the document is back.
            load(&path);
            Ok(QueryOutput::WaitForPath {
                path,
                need_model: false,
                resume: Box::new(resume_metadata),
            })
        })?;
        scope.query::<DocumentOutlinePrimitive>(move |query| {
            let path = query.payload.path;
            demand(&path);
            Ok(QueryOutput::WaitForPath {
                path,
                need_model: true,
                resume: Box::new(resume_outline),
            })
        })?;
        scope.event(topics::CHANGED.as_ref(), move |event: &DocumentChanged| {
            let path = event.published.document.path().clone();
            let payload = project::changed(event);
            let scope = EventScope::Document(path);
            links.events.publish(topics::CHANGED, scope, &payload);
        })
    })
    .query::<DocumentListPrimitive>()
    .query::<DocumentMetadataPrimitive>()
    .query::<DocumentOutlinePrimitive>()
}

fn resume_metadata(ready: PathReady) -> Result<QueryTask<DocumentMetadata>, ErrorReport> {
    let (published, _) = existing(ready)?;
    Ok(Box::new(move |_| {
        Ok(project::metadata(&published.document).into())
    }))
}

fn resume_outline(ready: PathReady) -> Result<QueryTask<DocumentOutline>, ErrorReport> {
    let (published, model) = existing(ready)?;
    let model = readable(&published, model)?;
    let version = published.document.version().cloned();
    let version = version.ok_or_else(|| internal("a readable document has no version"))?;
    Ok(Box::new(move |_| {
        Ok(project::outline(version, &model)?.into())
    }))
}

type Loaded = (Arc<PublishedDocument>, Option<Arc<DocModel>>);

/// Returns the document, unless there is none.
fn existing(ready: PathReady) -> Result<Loaded, ErrorReport> {
    let path = ready.path;
    match ready.found {
        Found::Document { document, model }
            if document.document.state() != DocumentState::Deleted =>
        {
            Ok((document, model))
        }
        Found::Document { .. } | Found::Missing => {
            Err(ErrorReport::new(DocumentError::NotFound { path }))
        }
        Found::Unknown => Err(ErrorReport::new(DocumentError::StateUnknown { path })),
        Found::Rejected => Err(ErrorReport::new(WorkspaceError::PathRejected {
            path: Some(path.to_string()),
            reason: "the path does not lead to a document of the workspace".to_owned(),
        })),
    }
}

/// Returns the model of a stable document, or the reason why there is none.
fn readable(
    published: &PublishedDocument,
    model: Option<Arc<DocModel>>,
) -> Result<Arc<DocModel>, ErrorReport> {
    let path = published.document.path().clone();
    let unreadable = |reason: &str| {
        ErrorReport::new(DocumentError::Unreadable {
            path: path.clone(),
            reason: reason.to_owned(),
        })
    };
    match (published.document.state(), published.parse) {
        (DocumentState::Present, Ok(())) => {
            model.ok_or_else(|| internal("the model of a stable document is missing"))
        }
        (DocumentState::Present, Err(ParseFailure::Limit)) => Err(unreadable("parse_limit")),
        (DocumentState::Present, Err(ParseFailure::Internal)) => {
            Err(internal("the document could not be parsed"))
        }
        (DocumentState::Unreadable, _) => {
            let reason = published.unreadable.map(|reason| reason.as_str());
            Err(unreadable(reason.unwrap_or("read_failed")))
        }
        (DocumentState::Unknown, _) => Err(ErrorReport::new(DocumentError::StateUnknown { path })),
        (DocumentState::Deleted, _) => Err(ErrorReport::new(DocumentError::NotFound { path })),
    }
}
