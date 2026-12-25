//! Shared document models and layouts, debouncing and parsing.
//!
//! [`PathSlot`] and [`PathDebouncer`](debounce::PathDebouncer) are state machines without clock and
//! input or output. The pipeline in `assembly` connects them with reading and history.

mod cache;
#[cfg_attr(not(test), expect(dead_code, reason = "fed by the watcher, SV-14"))]
mod debounce;
mod limits;
mod pool;
mod request;
mod slot;

pub(crate) use cache::ModelCache;
pub(crate) use limits::{MAX_DOCUMENT_BYTES, model_key, rules_version};
#[cfg(test)]
pub(crate) use pool::ParsedDocument;
pub(crate) use pool::{Parse, ParseDone, ParseFailure, ParseJob, ParsePool, parse_document};
pub(crate) use request::{ModelAnswer, ModelRequest};
pub(crate) use slot::{Candidate, Change, Committing, Gap, Observed, PathSlot, Seen, Step};
