//! Published document list, metadata and outline.
//!
//! `document.list` is available. The other queries need parsed documents (SV-05).

mod list;
mod project;

#[cfg(test)]
pub(crate) use list::check_prefix;
pub(crate) use list::service;
