//! Kernel types for mdctrl: workspaces, documents, history, and commands.
//!
//! Everything here is synchronous and in memory. The server reads files, generates identifiers and
//! timestamps, and passes them in.

#![forbid(unsafe_code)]

pub mod bus;
pub mod document;
pub mod error;
pub mod history;
pub mod workspace;

pub use bus::{
    Bus, BusCommand, BusDiagnostic, BusError, BusEvent, BusQuery, CommandHandler, CommandId,
    EventHandler, EventPublisher, EventTopic, QueryHandler, QueryId, Registrar, Registration,
    Service, ServiceId,
};
pub use document::{
    BuiltinTag, Document, DocumentError, DocumentLifecycle, DocumentLifecycleState, DocumentLink,
    DocumentMetadata, DocumentObservation, DocumentState, DocumentSummary, LinkKind,
    LinkResolution, ObservationSource, ResolvedTarget, TagClassification, TagSet,
};
pub use error::{CoreError, ErrorReport, ErrorSource};
pub use history::{
    History, HistoryChange, HistoryError, HistoryHead, HistoryIdSource, HistoryNode,
    HistoryNodeKind, HistoryNodeRole, HistoryNodeStatus, HistoryTree, ObservationContext,
    ObservationOutcome, SeriesPolicy,
};
pub use workspace::{
    ConfigAssembly, ConfigLayer, ConfigLayerKind, ConfigOverrides, ConfigWarning,
    ConfigWarningKind, EffectiveConfig, LockHolder, LockMode, RootMarkers, Workspace,
    WorkspaceError, WorkspaceRoot, WorkspaceState, assemble_config, validate_document_path,
};
