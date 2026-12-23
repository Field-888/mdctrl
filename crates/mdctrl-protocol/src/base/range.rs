//! Source positions, viewports and pages.

use serde::{Deserialize, Serialize};

use crate::error::{ValidationError, always_valid};

/// One-based source position. Columns count Unicode scalar values.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Hash, Serialize, Deserialize)]
#[serde(try_from = "PositionWire")]
pub struct SourcePosition {
    line: u32,
    column: u32,
}

#[derive(Deserialize)]
struct PositionWire {
    line: u32,
    column: u32,
}

impl SourcePosition {
    /// Builds a position, rejecting zero lines and columns.
    pub fn new(line: u32, column: u32) -> Result<Self, ValidationError> {
        if line == 0 || column == 0 {
            return Err(ValidationError::invalid(
                "source line and column start at 1",
            ));
        }
        Ok(Self { line, column })
    }

    /// One-based line.
    pub fn line(self) -> u32 {
        self.line
    }

    /// One-based column in Unicode scalar values.
    pub fn column(self) -> u32 {
        self.column
    }
}

impl TryFrom<PositionWire> for SourcePosition {
    type Error = ValidationError;

    fn try_from(wire: PositionWire) -> Result<Self, Self::Error> {
        Self::new(wire.line, wire.column)
    }
}

/// Half-open source range.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash, Serialize, Deserialize)]
#[serde(try_from = "SpanWire")]
pub struct SourceSpan {
    start: SourcePosition,
    end: SourcePosition,
}

#[derive(Deserialize)]
struct SpanWire {
    start: SourcePosition,
    end: SourcePosition,
}

impl SourceSpan {
    /// Builds a range, rejecting an end before the start.
    pub fn new(start: SourcePosition, end: SourcePosition) -> Result<Self, ValidationError> {
        if start > end {
            return Err(ValidationError::invalid(
                "source span must not end before it starts",
            ));
        }
        Ok(Self { start, end })
    }

    /// First position inside the range.
    pub fn start(self) -> SourcePosition {
        self.start
    }

    /// First position after the range.
    pub fn end(self) -> SourcePosition {
        self.end
    }
}

impl TryFrom<SpanWire> for SourceSpan {
    type Error = ValidationError;

    fn try_from(wire: SpanWire) -> Result<Self, Self::Error> {
        Self::new(wire.start, wire.end)
    }
}

/// Visible part of a document layout.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash, Serialize, Deserialize)]
pub struct Viewport {
    /// Zero-based first layout line.
    pub start_line: u32,
    /// Number of lines.
    pub height: u32,
    /// Width in terminal cells.
    pub width: u32,
}

/// Requested page of a result list.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash, Serialize, Deserialize)]
pub struct PageRequest {
    /// Zero-based index of the first result.
    pub offset: u32,
    /// Largest number of results to return.
    pub limit: u32,
}

/// Position of a returned page within the full result.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash, Serialize, Deserialize)]
pub struct PageInfo {
    /// Whether results follow this page.
    pub truncated: bool,
    /// Total number of results, when known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub total: Option<u64>,
}

/// Why part of the workspace is not covered.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CoverageReason {
    /// Access was denied.
    PermissionDenied,
    /// Reading failed.
    ReadFailed,
    /// An ignore rule could not be evaluated.
    RuleUnavailable,
    /// History has not caught up.
    HistoryLagged,
    /// The index is not available.
    IndexUnavailable,
}

always_valid!(SourcePosition, SourceSpan, Viewport, PageRequest, PageInfo);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn positions_and_spans_reject_invalid_coordinates() {
        assert!(SourcePosition::new(0, 1).is_err());
        assert!(SourcePosition::new(1, 0).is_err());
        let first = SourcePosition::new(1, 9).unwrap();
        let second = SourcePosition::new(2, 1).unwrap();
        assert!(SourceSpan::new(first, second).is_ok());
        assert!(SourceSpan::new(second, first).is_err());
        let wire = r#"{"start":{"line":2,"column":1},"end":{"line":1,"column":1}}"#;
        assert!(serde_json::from_str::<SourceSpan>(wire).is_err());
        assert!(serde_json::from_str::<SourcePosition>(r#"{"line":0,"column":1}"#).is_err());
    }
}
