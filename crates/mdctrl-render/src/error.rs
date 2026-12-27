//! Errors and severities shared by all stages.

use crate::doc_model::DocModelError;
use crate::layout::LayoutError;
use crate::parse::ParseError;
use crate::view::ViewError;

/// Failure of any pipeline stage.
#[derive(Clone, Debug, Eq, PartialEq, thiserror::Error)]
pub enum RenderError {
    /// Parsing failed.
    #[error(transparent)]
    Parse(#[from] ParseError),
    /// Building the document model failed.
    #[error(transparent)]
    DocModel(#[from] DocModelError),
    /// Layout failed.
    #[error(transparent)]
    Layout(#[from] LayoutError),
    /// Projecting the viewport failed.
    #[error(transparent)]
    View(#[from] ViewError),
}

/// Severity of a diagnostic.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Severity {
    /// Needs correction.
    Error,
    /// Likely a problem.
    Warning,
    /// Informational.
    Info,
}
