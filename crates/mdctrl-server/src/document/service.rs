//! Document service.
//!
//! The list and the metadata show what is published. The outline and the view wait until the last
//! content that was read is published, so the positions of one fit the other.

use std::rc::Rc;
use std::sync::Arc;

use mdctrl_core::{DocumentError, DocumentState, ErrorReport, WorkspaceError};
use mdctrl_protocol::domain::document::{
    DocumentListPrimitive, DocumentMetadata, DocumentMetadataPrimitive, DocumentOutline,
    DocumentOutlinePrimitive, DocumentViewPrimitive, DocumentViewRequest, topics,
};
use mdctrl_protocol::domain::view::View;
use mdctrl_protocol::runtime::RuntimeLimits;
use mdctrl_protocol::{DocumentPath, DocumentVersion, EventScope};
use mdctrl_render::DocModel;

use super::{list, project};
use crate::assembly::{DocumentChanged, ServiceContext, ServiceSpec};
use crate::dispatch::{
    Found, PathReady, QueryOutput, QueryTask, WorkerInbox, WorkerMessage, internal,
};
use crate::history::ObserveView;
use crate::model::ParseFailure;
use crate::view::{LinkContext, Locate, ViewAssembler, ViewInputs, check_viewport};
use crate::workspace::{Demand, PublishedDocument, SharedState};

/// Describes the document service.
pub(crate) fn service(
    context: &ServiceContext,
    state: &SharedState,
    limits: &RuntimeLimits,
) -> ServiceSpec {
    let (state, links) = (Rc::clone(state), context.links.clone());
    let RuntimeLimits {
        max_results,
        max_view_lines,
        ..
    } = *limits;
    let models = Arc::clone(state.borrow().models());
    let views = ViewAssembler::new(models, context.host.log.clone());
    let inbox = context.inbox.clone();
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
        let shared = Rc::clone(&state);
        scope.query::<DocumentMetadataPrimitive>(move |query| {
            let path = query.payload.path;
            if let Some(published) = shared.borrow().document(&path)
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
        let load = demand.clone();
        scope.query::<DocumentOutlinePrimitive>(move |query| {
            let path = query.payload.path;
            load(&path);
            Ok(QueryOutput::WaitForPath {
                path,
                need_model: true,
                resume: Box::new(resume_outline),
            })
        })?;
        scope.query::<DocumentViewPrimitive>(move |query| {
            let request = query.payload;
            check_viewport(request.viewport, max_view_lines)?;
            let path = request.path.clone();
            demand(&path);
            let (state, views, inbox) = (Rc::clone(&state), views.clone(), inbox.clone());
            Ok(QueryOutput::WaitForPath {
                path,
                need_model: true,
                resume: Box::new(move |ready| resume_view(ready, request, &state, views, inbox)),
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
    .query::<DocumentViewPrimitive>()
}

fn resume_metadata(ready: PathReady) -> Result<QueryTask<DocumentMetadata>, ErrorReport> {
    let (published, _) = existing(ready)?;
    Ok(Box::new(move |_| {
        Ok(project::metadata(&published.document).into())
    }))
}

fn resume_outline(ready: PathReady) -> Result<QueryTask<DocumentOutline>, ErrorReport> {
    let (published, model) = existing(ready)?;
    let (version, model) = readable(&published, model)?;
    Ok(Box::new(move |_| {
        Ok(project::outline(version, &model)?.into())
    }))
}

/// Collects what the view needs on the dispatcher thread. A query thread makes the view.
fn resume_view(
    ready: PathReady,
    request: DocumentViewRequest,
    state: &SharedState,
    views: ViewAssembler,
    inbox: WorkerInbox,
) -> Result<QueryTask<View>, ErrorReport> {
    let (document, model) = existing(ready)?;
    if let Some(expected) = request.version {
        check_version(&document, expected)?;
    }
    let (version, model) = readable(&document, model)?;
    let position = request.source_position.map(Locate::Position);
    let state = state.borrow();
    let inputs = ViewInputs {
        document,
        version,
        model,
        viewport: request.viewport,
        locate: position.or(request.source_span.map(Locate::Span)),
        links: LinkContext {
            snapshot: state.snapshot(),
            workspace: Arc::clone(state.workspace()),
        },
    };
    Ok(Box::new(move |context| {
        let path = inputs.document.document.path().clone();
        let view = views.assemble(inputs, context)?;
        let at = context.clock.now();
        inbox.send(WorkerMessage::Command(Box::new(ObserveView { path, at })));
        Ok(view.into())
    }))
}

/// Compares the contents only. A content that returned has a new revision and is still the same.
fn check_version(
    published: &PublishedDocument,
    expected: DocumentVersion,
) -> Result<(), ErrorReport> {
    // The state explains more than the version of the last readable content.
    if published.document.state() != DocumentState::Present
        || published.has_content(&expected.fingerprint)
    {
        return Ok(());
    }
    Err(ErrorReport::new(DocumentError::VersionMismatch {
        expected,
        current: published.document.version().cloned(),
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

/// Returns the version of a stable document and its model, or the reason why there is none.
fn readable(
    published: &PublishedDocument,
    model: Option<Arc<DocModel>>,
) -> Result<(DocumentVersion, Arc<DocModel>), ErrorReport> {
    let path = published.document.path().clone();
    let unreadable = |reason: &str| {
        ErrorReport::new(DocumentError::Unreadable {
            path: path.clone(),
            reason: reason.to_owned(),
        })
    };
    match (published.document.state(), published.parse) {
        (DocumentState::Present, Ok(())) => {
            let version = published.document.version().cloned();
            version
                .zip(model)
                .ok_or_else(|| internal("a stable document has no version or no model"))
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
