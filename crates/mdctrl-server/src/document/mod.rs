//! Published document list, metadata and outline.
//!
//! SV-06 adds views and SV-13 links.

mod list;
mod project;
mod service;

#[cfg(test)]
pub(crate) use list::check_prefix;
pub(crate) use service::service;
