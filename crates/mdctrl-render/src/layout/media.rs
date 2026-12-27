//! Media sizes supplied by the server.

use std::collections::BTreeMap;

use crate::doc_model::{MediaId, MediaKind};

/// Size in pixels.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct PixelSize {
    /// Width.
    pub width: u32,
    /// Height.
    pub height: u32,
}

/// Size of a terminal cell.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct CellMetrics {
    /// Width in pixels.
    pub width_px: u32,
    /// Height in pixels.
    pub height_px: u32,
}

/// Text shown instead of a resource.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum MediaFallback {
    /// Plain text.
    Text(String),
    /// Media source code.
    Source(String),
}

/// What is known about one media node.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct MediaMetric {
    /// Media kind.
    pub kind: MediaKind,
    /// Natural size.
    pub intrinsic: Option<PixelSize>,
    /// Whether the terminal can show the resource.
    pub displayable: bool,
    /// Text to show instead. Absent means the default text of the kind.
    pub fallback: Option<MediaFallback>,
}

/// Input of the layout stage for media.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct MediaMetrics {
    /// Cell size of the terminal.
    pub cell: Option<CellMetrics>,
    /// Metrics per media node.
    pub entries: BTreeMap<MediaId, MediaMetric>,
}
