//! Parser options.

/// Syntax extensions. All are enabled by default.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ExtensionSet {
    /// YAML and TOML front matter.
    pub frontmatter: bool,
    /// Tables.
    pub tables: bool,
    /// Task lists.
    pub tasklist: bool,
    /// Strikethrough.
    pub strikethrough: bool,
    /// Bare URLs.
    pub autolink: bool,
    /// Footnotes.
    pub footnotes: bool,
    /// Callouts.
    pub callouts: bool,
    /// Formulas.
    pub math: bool,
    /// Mermaid code blocks.
    pub mermaid: bool,
    /// Wiki links.
    pub wikilinks: bool,
    /// Images.
    pub images: bool,
}

impl Default for ExtensionSet {
    fn default() -> Self {
        Self {
            frontmatter: true,
            tables: true,
            tasklist: true,
            strikethrough: true,
            autolink: true,
            footnotes: true,
            callouts: true,
            math: true,
            mermaid: true,
            wikilinks: true,
            images: true,
        }
    }
}

/// Resource limits for untrusted input.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ParseLimits {
    /// Largest source.
    pub max_source_bytes: usize,
    /// Most syntax nodes.
    pub max_nodes: usize,
    /// Deepest nesting.
    pub max_depth: usize,
}

impl Default for ParseLimits {
    fn default() -> Self {
        Self {
            max_source_bytes: 8 * 1024 * 1024,
            max_nodes: 1_000_000,
            max_depth: 128,
        }
    }
}

/// Parser options.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct ParseOptions {
    /// Enabled extensions.
    pub extensions: ExtensionSet,
    /// Resource limits.
    pub limits: ParseLimits,
}
