//! Theme selection. Clients task 5 adds the style tokens and color reduction.

/// Whether the interface uses colors.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum ColorChoice {
    /// Follow the terminal and `NO_COLOR`.
    #[default]
    Auto,
    /// Always use colors.
    Always,
    /// Never use colors.
    Never,
}

/// Built-in theme. Without a choice the terminal background decides.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum ThemeName {
    /// For light backgrounds.
    Light,
    /// For dark backgrounds.
    Dark,
}
