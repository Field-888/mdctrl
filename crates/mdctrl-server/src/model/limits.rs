//! Limits and options for parsing untrusted documents.
//!
//! Render has further limits of its own: nesting above 64 levels, lines above 64 KiB and front
//! matter above 64 KiB lead to diagnostics.

use mdctrl_protocol::DocumentFingerprint;
use mdctrl_render::{
    DocModelKey, ExtensionSet, PARSER_VERSION, ParseLimits, ParseOptions, ParseOptionsVersion,
};

/// Largest document that is read.
pub(crate) const MAX_DOCUMENT_BYTES: u64 = 8 * 1024 * 1024;
const MAX_NODES: usize = 1_000_000;
const MAX_DEPTH: usize = 128;

/// Has to grow with every change of [`parse_options`], because it is a part of the cache keys.
const OPTIONS_VERSION: ParseOptionsVersion = ParseOptionsVersion(1);

pub(super) fn parse_options() -> ParseOptions {
    ParseOptions {
        extensions: ExtensionSet::default(),
        limits: ParseLimits {
            max_source_bytes: usize::try_from(MAX_DOCUMENT_BYTES).unwrap_or(usize::MAX),
            max_nodes: MAX_NODES,
            max_depth: MAX_DEPTH,
        },
    }
}

/// Identifies the current parser and options, which decide what is known about a content.
pub(crate) fn rules_version() -> String {
    format!("{}-{}", PARSER_VERSION.0, OPTIONS_VERSION.0)
}

/// Key of the model that the current parser and options create for a content.
pub(crate) fn model_key(fingerprint: &DocumentFingerprint) -> DocModelKey {
    DocModelKey {
        fingerprint: fingerprint.clone(),
        parser_version: PARSER_VERSION,
        parse_options_version: OPTIONS_VERSION,
    }
}
