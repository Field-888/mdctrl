//! Requests of the index for the model of one content.

use std::sync::Arc;

use mdctrl_protocol::{DocumentFingerprint, DocumentPath};
use mdctrl_render::DocModel;

use crate::dispatch::CommandBody;

/// Answer to a [`ModelRequest`].
#[derive(Clone, Debug)]
pub(crate) enum ModelAnswer {
    Ready(Arc<DocModel>),
    /// The content cannot be parsed.
    Failed,
    /// The document has another content by now, or it is not known whether it still has this one.
    Superseded,
}

/// Asks for the model of a published document. Always answered, at the latest when it is dropped.
pub(crate) struct ModelRequest {
    pub path: DocumentPath,
    pub fingerprint: DocumentFingerprint,
    reply: Option<Box<dyn FnOnce(ModelAnswer) + Send>>,
}

impl CommandBody for ModelRequest {
    const NAME: &'static str = "workspace.request_model";
}

impl ModelRequest {
    /// `reply` must not block.
    pub(crate) fn new(
        path: DocumentPath,
        fingerprint: DocumentFingerprint,
        reply: impl FnOnce(ModelAnswer) + Send + 'static,
    ) -> Self {
        Self {
            path,
            fingerprint,
            reply: Some(Box::new(reply)),
        }
    }

    pub(crate) fn answer(mut self, answer: ModelAnswer) {
        if let Some(reply) = self.reply.take() {
            reply(answer);
        }
    }
}

impl Drop for ModelRequest {
    fn drop(&mut self) {
        if let Some(reply) = self.reply.take() {
            reply(ModelAnswer::Superseded);
        }
    }
}
