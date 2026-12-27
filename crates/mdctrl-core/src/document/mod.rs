//! Documents, observations, tags and links.

mod error;
mod link;
mod metadata;
mod model;
mod observation;

pub use error::DocumentError;
pub use link::{DocumentLink, LinkKind, LinkResolution, ResolvedTarget};
pub use metadata::{
    BuiltinTag, DocumentLifecycle, DocumentLifecycleState, DocumentMetadata, TagClassification,
    TagSet,
};
pub use model::{Document, DocumentState, DocumentSummary};
pub use observation::{DocumentObservation, ObservationSource};
