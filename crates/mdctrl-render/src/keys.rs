//! Cache keys. The server owns the caches.

use mdctrl_protocol::DocumentFingerprint;

/// Version of the parser and its adapter.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub struct ParserVersion(pub &'static str);

/// Current parser version. Changes whenever the same source could produce another AST.
pub const PARSER_VERSION: ParserVersion = ParserVersion("0");

/// Hash of the parse options, computed by the server.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub struct ParseOptionsVersion(pub u64);

/// Key of a document model. Independent of path and revision.
#[derive(Clone, Debug, Eq, PartialEq, Hash)]
pub struct DocModelKey {
    /// Content identity.
    pub fingerprint: DocumentFingerprint,
    /// Parser version.
    pub parser_version: ParserVersion,
    /// Parse options.
    pub parse_options_version: ParseOptionsVersion,
}

/// Key of a layout.
#[derive(Clone, Debug, Eq, PartialEq, Hash)]
pub struct DocLayoutKey {
    /// Document model.
    pub doc_model_key: DocModelKey,
    /// Width in terminal cells.
    pub width: u32,
}
