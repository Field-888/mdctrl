//! Source text, byte ranges and position conversion.

mod map;
mod span;
pub mod text;

pub use map::SourceMap;
pub use span::{ByteSpan, SourceError};
pub use text::{MaterializedText, TextSourceMap};
