//! Markdown parsing.

mod ast;
mod options;

use std::sync::Arc;

use crate::error::Severity;
use crate::source::{ByteSpan, SourceError, SourceMap};

pub use ast::{
    Ast, AstNode, AstNodeId, CalloutAttributes, CodeAttributes, FrontmatterAttributes,
    FrontmatterFormat, LinkAttributes, LinkTarget, ListAttributes, MathAttributes, NodeAttributes,
    NodeKind, ReferenceAttributes, TableAlignment, TableAttributes,
};
pub use options::{ExtensionSet, ParseLimits, ParseOptions};

/// Result of parsing.
#[derive(Clone, Debug, PartialEq)]
pub struct ParseOutput {
    /// Indexed source.
    pub source_map: Arc<SourceMap>,
    /// Syntax tree.
    pub ast: Ast,
    /// Recoverable problems.
    pub diagnostics: Vec<ParseDiagnostic>,
}

/// Recoverable problem found while parsing.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ParseDiagnostic {
    /// Stable code.
    pub code: String,
    /// Severity.
    pub severity: Severity,
    /// English message.
    pub message: String,
    /// Source range.
    pub span: Option<ByteSpan>,
}

/// Failure that prevents parsing.
#[derive(Clone, Debug, Eq, PartialEq, thiserror::Error)]
pub enum ParseError {
    /// The source exceeds the size limit.
    #[error("source has {size} bytes, more than the limit of {limit}")]
    InputTooLarge {
        /// Source size.
        size: usize,
        /// Configured limit.
        limit: usize,
    },
    /// The tree exceeds the node limit.
    #[error("syntax tree has more than {limit} nodes")]
    NodeLimitExceeded {
        /// Configured limit.
        limit: usize,
        /// Where the limit was reached.
        span: Option<ByteSpan>,
    },
    /// The tree exceeds the depth limit.
    #[error("syntax tree is nested deeper than {limit} levels")]
    DepthLimitExceeded {
        /// Configured limit.
        limit: usize,
        /// Where the limit was reached.
        span: Option<ByteSpan>,
    },
    /// The parser failed.
    #[error("parser failure: {message}")]
    ParserFailure {
        /// English message.
        message: String,
        /// Source range.
        span: Option<ByteSpan>,
    },
    /// The source cannot be indexed.
    #[error(transparent)]
    Source(#[from] SourceError),
}

/// Parses Markdown.
///
/// The size limit is checked first. The same source and options always give the same result.
pub fn parse(source: Arc<str>, options: &ParseOptions) -> Result<ParseOutput, ParseError> {
    let limit = options.limits.max_source_bytes;
    if source.len() > limit {
        return Err(ParseError::InputTooLarge {
            size: source.len(),
            limit,
        });
    }
    SourceMap::new(source)?;
    // Placeholder (FD-08): the comrak adapter is not connected.
    Err(ParseError::ParserFailure {
        message: "markdown parsing is not implemented".to_owned(),
        span: None,
    })
}
