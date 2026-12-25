//! Published document list, metadata, outline and views.
//!
//! SV-13 adds links.

mod list;
mod project;
mod service;

pub(crate) use list::{check_page, check_prefix};
pub(crate) use service::service;
