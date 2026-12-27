//! Theme tokens, semantic colors, and terminal color reduction.
//!
//! The semantic token names come from the protocol's view style tokens. The
//! interface owns the concrete palette; the server never sends colors.

use mdctrl_protocol::domain::view::tokens;
use mdctrl_protocol::ids::StyleToken;
use mdctrl_protocol::runtime::{ColorDepth, ThemeMode};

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

impl ThemeName {
    /// Picks a theme from the terminal background when the user did not choose one.
    pub fn resolve(choice: Option<Self>, background: ThemeMode) -> Self {
        match choice {
            Some(name) => name,
            None => match background {
                ThemeMode::Light => Self::Light,
                ThemeMode::Dark | ThemeMode::Unknown => Self::Dark,
            },
        }
    }
}

impl From<ThemeName> for ThemeMode {
    fn from(value: ThemeName) -> Self {
        match value {
            ThemeName::Light => Self::Light,
            ThemeName::Dark => Self::Dark,
        }
    }
}

/// A color in the interface's reduced color space.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum ThemeColor {
    /// Terminal default.
    Default,
    /// A 256-color palette index. Values below 16 are the ANSI base colors.
    Indexed(u8),
    /// 24-bit RGB.
    Rgb(u8, u8, u8),
}

/// Text modifiers. Modifiers survive color reduction.
#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq)]
pub struct Modifiers {
    /// Bold text.
    pub bold: bool,
    /// Dim or faint text.
    pub dim: bool,
    /// Italic text.
    pub italic: bool,
    /// Underlined text.
    pub underline: bool,
    /// Struck-through text.
    pub strikethrough: bool,
    /// Foreground and background are swapped.
    pub reverse: bool,
}

impl Modifiers {
    /// Empty modifiers.
    pub const NONE: Self = Self {
        bold: false,
        dim: false,
        italic: false,
        underline: false,
        strikethrough: false,
        reverse: false,
    };

    /// Merges another modifier set into this one.
    pub fn merge(&mut self, other: Self) {
        self.bold |= other.bold;
        self.dim |= other.dim;
        self.italic |= other.italic;
        self.underline |= other.underline;
        self.strikethrough |= other.strikethrough;
        self.reverse |= other.reverse;
    }
}

/// Style of one cell.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct CellStyle {
    /// Foreground color.
    pub fg: Option<ThemeColor>,
    /// Background color.
    pub bg: Option<ThemeColor>,
    /// Modifiers.
    pub modifiers: Modifiers,
}

impl CellStyle {
    /// Builds a style with colors and no modifiers.
    pub const fn colors(fg: Option<ThemeColor>, bg: Option<ThemeColor>) -> Self {
        Self {
            fg,
            bg,
            modifiers: Modifiers::NONE,
        }
    }

    /// Builds a style with modifiers and no explicit colors.
    pub const fn modifiers(modifiers: Modifiers) -> Self {
        Self {
            fg: None,
            bg: None,
            modifiers,
        }
    }

    /// Adds modifiers to the style.
    pub fn with_modifiers(mut self, modifiers: Modifiers) -> Self {
        self.modifiers.merge(modifiers);
        self
    }
}

/// Result of looking up a semantic style token.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ResolvedStyle {
    /// Style to use.
    pub style: CellStyle,
    /// Whether the token was unknown and fell back to `text`.
    pub unknown: bool,
}

/// Complete palette for one background mode.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Theme {
    name: ThemeName,
}

impl Theme {
    /// Builds one of the built-in themes.
    pub const fn new(name: ThemeName) -> Self {
        Self { name }
    }

    /// Name of the theme.
    pub const fn name(self) -> ThemeName {
        self.name
    }

    /// Resolves a semantic style token, falling back to `text` for unknown tokens.
    pub fn resolve_token(self, token: &StyleToken) -> ResolvedStyle {
        let text = self.body();
        let style = match token.as_ref() {
            "text" => text,
            "muted" => self.muted(),
            "accent" => self.accent(),
            "link" => self.link(),
            "code" => self.code(),
            "heading1" => self.heading(1),
            "heading2" => self.heading(2),
            "heading3" | "heading4" | "heading5" | "heading6" => self.heading(3),
            "quote" => self.quote(),
            "table_header" => self.table_header(),
            "marker" => self.marker(),
            "success" => self.success(),
            "warning" => self.warning(),
            "danger" => self.danger(),
            "diagnostic_error" => self.danger(),
            "diagnostic_warning" => self.warning(),
            "diagnostic_info" => self.muted(),
            _ => {
                return ResolvedStyle {
                    style: text,
                    unknown: true,
                };
            }
        };
        ResolvedStyle {
            style,
            unknown: false,
        }
    }

    /// Resolves a token and applies the inline modifiers carried by a View span.
    pub fn resolve_span(
        self,
        token: &StyleToken,
        emphasis: Option<bool>,
        strong: Option<bool>,
        strikethrough: Option<bool>,
        code: Option<bool>,
    ) -> ResolvedStyle {
        let resolved = self.resolve_token(token);
        let mut style = resolved.style;
        if emphasis == Some(true) {
            style.modifiers.italic = true;
        }
        if strong == Some(true) {
            style.modifiers.bold = true;
        }
        if strikethrough == Some(true) {
            style.modifiers.strikethrough = true;
        }
        if code == Some(true) && token.as_ref() != tokens::CODE.as_ref() {
            let code_style = self.code();
            style.fg = code_style.fg;
            style.bg = code_style.bg;
        }
        ResolvedStyle {
            style,
            unknown: resolved.unknown,
        }
    }

    /// Reduces a color for a terminal color depth and color choice.
    pub fn reduce_color(
        self,
        color: ThemeColor,
        depth: ColorDepth,
        choice: ColorChoice,
        no_color: bool,
    ) -> Option<ThemeColor> {
        if matches!(choice, ColorChoice::Never)
            || (matches!(choice, ColorChoice::Auto) && no_color)
            || matches!(depth, ColorDepth::Mono)
        {
            return None;
        }
        match color {
            ThemeColor::Default => Some(ThemeColor::Default),
            ThemeColor::Indexed(index) => match depth {
                ColorDepth::TrueColor => {
                    let (r, g, b) = xterm_rgb(index);
                    Some(ThemeColor::Rgb(r, g, b))
                }
                ColorDepth::Ansi256 => Some(ThemeColor::Indexed(index)),
                ColorDepth::Ansi16 => {
                    Some(ThemeColor::Indexed(nearest_ansi16_rgb(xterm_rgb(index))))
                }
                ColorDepth::Mono => None,
            },
            ThemeColor::Rgb(r, g, b) => match depth {
                ColorDepth::TrueColor => Some(ThemeColor::Rgb(r, g, b)),
                ColorDepth::Ansi256 => Some(ThemeColor::Indexed(rgb_to_xterm(r, g, b))),
                ColorDepth::Ansi16 => Some(ThemeColor::Indexed(nearest_ansi16_rgb((r, g, b)))),
                ColorDepth::Mono => None,
            },
        }
    }

    /// Applies color reduction to a resolved style while preserving modifiers.
    pub fn reduce_style(
        self,
        style: CellStyle,
        depth: ColorDepth,
        choice: ColorChoice,
        no_color: bool,
    ) -> CellStyle {
        CellStyle {
            fg: style
                .fg
                .and_then(|color| self.reduce_color(color, depth, choice, no_color)),
            bg: style
                .bg
                .and_then(|color| self.reduce_color(color, depth, choice, no_color)),
            modifiers: style.modifiers,
        }
    }

    /// Body text style.
    fn body(self) -> CellStyle {
        match self.name {
            ThemeName::Dark => CellStyle::colors(Some(ThemeColor::Rgb(0xdc, 0xdc, 0xdc)), None),
            ThemeName::Light => CellStyle::colors(Some(ThemeColor::Rgb(0x22, 0x22, 0x22)), None),
        }
    }

    fn muted(self) -> CellStyle {
        match self.name {
            ThemeName::Dark => CellStyle::colors(Some(ThemeColor::Rgb(0x8a, 0x8a, 0x8a)), None),
            ThemeName::Light => CellStyle::colors(Some(ThemeColor::Rgb(0x66, 0x66, 0x66)), None),
        }
    }

    fn accent(self) -> CellStyle {
        match self.name {
            ThemeName::Dark => CellStyle::colors(Some(ThemeColor::Rgb(0x7a, 0xa2, 0xf7)), None),
            ThemeName::Light => CellStyle::colors(Some(ThemeColor::Rgb(0x1f, 0x4f, 0x9a)), None),
        }
    }

    fn link(self) -> CellStyle {
        let mut style = self.accent();
        style.modifiers.underline = true;
        style
    }

    fn code(self) -> CellStyle {
        match self.name {
            ThemeName::Dark => CellStyle::colors(
                Some(ThemeColor::Rgb(0xf0, 0xc6, 0x74)),
                Some(ThemeColor::Rgb(0x2b, 0x2b, 0x2b)),
            ),
            ThemeName::Light => CellStyle::colors(
                Some(ThemeColor::Rgb(0x7a, 0x3e, 0x00)),
                Some(ThemeColor::Rgb(0xef, 0xef, 0xef)),
            ),
        }
    }

    fn heading(self, level: u8) -> CellStyle {
        let mut style = self.body();
        style.modifiers.bold = true;
        if level == 1 {
            style.fg = self.accent().fg;
            style.modifiers.underline = true;
        }
        style
    }

    fn quote(self) -> CellStyle {
        let mut style = self.muted();
        style.modifiers.italic = true;
        style
    }

    fn table_header(self) -> CellStyle {
        let mut style = self.body();
        style.modifiers.bold = true;
        style
    }

    fn marker(self) -> CellStyle {
        self.muted()
    }

    fn success(self) -> CellStyle {
        match self.name {
            ThemeName::Dark => CellStyle::colors(Some(ThemeColor::Rgb(0x7e, 0xc6, 0x99)), None),
            ThemeName::Light => CellStyle::colors(Some(ThemeColor::Rgb(0x1b, 0x7a, 0x3a)), None),
        }
    }

    fn warning(self) -> CellStyle {
        match self.name {
            ThemeName::Dark => CellStyle::colors(Some(ThemeColor::Rgb(0xe0, 0xaf, 0x68)), None),
            ThemeName::Light => CellStyle::colors(Some(ThemeColor::Rgb(0x9a, 0x5b, 0x00)), None),
        }
    }

    fn danger(self) -> CellStyle {
        match self.name {
            ThemeName::Dark => CellStyle::colors(Some(ThemeColor::Rgb(0xf4, 0x71, 0x71)), None),
            ThemeName::Light => CellStyle::colors(Some(ThemeColor::Rgb(0xb0, 0x1c, 0x1c)), None),
        }
    }
}

fn xterm_rgb(index: u8) -> (u8, u8, u8) {
    const ANSI16: [(u8, u8, u8); 16] = [
        (0, 0, 0),
        (128, 0, 0),
        (0, 128, 0),
        (128, 128, 0),
        (0, 0, 128),
        (128, 0, 128),
        (0, 128, 128),
        (192, 192, 192),
        (128, 128, 128),
        (255, 0, 0),
        (0, 255, 0),
        (255, 255, 0),
        (0, 0, 255),
        (255, 0, 255),
        (0, 255, 255),
        (255, 255, 255),
    ];
    if index < 16 {
        return ANSI16[usize::from(index)];
    }
    if index < 232 {
        let index = index - 16;
        let r = index / 36;
        let g = (index % 36) / 6;
        let b = index % 6;
        fn level(value: u8) -> u8 {
            if value == 0 { 0 } else { 55 + value * 40 }
        }
        return (level(r), level(g), level(b));
    }
    let gray = 8 + (index - 232) * 10;
    (gray, gray, gray)
}

fn rgb_to_xterm(r: u8, g: u8, b: u8) -> u8 {
    let to_cube = |value: u8| -> u8 {
        if value < 48 {
            0
        } else if value < 115 {
            1
        } else {
            ((u16::from(value) - 35) / 40).min(5) as u8
        }
    };
    let (cr, cg, cb) = (to_cube(r), to_cube(g), to_cube(b));
    let cube_index = 16 + cr * 36 + cg * 6 + cb;
    let cube_rgb = xterm_rgb(cube_index);
    let cube_distance = color_distance((r, g, b), cube_rgb);

    let average = (u16::from(r) + u16::from(g) + u16::from(b)) / 3;
    let gray_step = if average < 8 {
        0
    } else {
        ((average - 8) / 10).min(23) as u8
    };
    let gray_index = 232 + gray_step;
    let gray_rgb = xterm_rgb(gray_index);
    let gray_distance = color_distance((r, g, b), gray_rgb);

    if gray_distance < cube_distance {
        gray_index
    } else {
        cube_index
    }
}

fn nearest_ansi16_rgb(rgb: (u8, u8, u8)) -> u8 {
    const ANSI16: [(u8, u8, u8); 16] = [
        (0, 0, 0),
        (128, 0, 0),
        (0, 128, 0),
        (128, 128, 0),
        (0, 0, 128),
        (128, 0, 128),
        (0, 128, 128),
        (192, 192, 192),
        (128, 128, 128),
        (255, 0, 0),
        (0, 255, 0),
        (255, 255, 0),
        (0, 0, 255),
        (255, 0, 255),
        (0, 255, 255),
        (255, 255, 255),
    ];
    let mut best = 0u8;
    let mut best_distance = u32::MAX;
    for (index, candidate) in ANSI16.iter().enumerate() {
        let distance = color_distance(rgb, *candidate);
        if distance < best_distance {
            best_distance = distance;
            best = index as u8;
        }
    }
    best
}

fn color_distance(a: (u8, u8, u8), b: (u8, u8, u8)) -> u32 {
    let dr = i32::from(a.0) - i32::from(b.0);
    let dg = i32::from(a.1) - i32::from(b.1);
    let db = i32::from(a.2) - i32::from(b.2);
    (dr * dr + dg * dg + db * db) as u32
}

/// Detects whether the `NO_COLOR` convention is active.
pub fn no_color_from_env() -> bool {
    std::env::var_os("NO_COLOR").is_some_and(|value| !value.is_empty())
}

/// Resolves the effective color choice.
pub fn colors_enabled(choice: ColorChoice) -> bool {
    match choice {
        ColorChoice::Always => true,
        ColorChoice::Never => false,
        ColorChoice::Auto => !no_color_from_env(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn token(value: &str) -> StyleToken {
        StyleToken::new(value).unwrap()
    }

    #[test]
    fn unknown_tokens_fall_back_to_text_and_report_the_fallback() {
        let theme = Theme::new(ThemeName::Dark);
        let known = theme.resolve_token(&tokens::TEXT);
        let unknown = theme.resolve_token(&token("future_style"));
        assert_eq!(unknown.style, known.style);
        assert!(unknown.unknown);
        assert!(!known.unknown);
    }

    #[test]
    fn span_modifiers_stack_on_top_of_tokens() {
        let theme = Theme::new(ThemeName::Dark);
        let resolved = theme.resolve_span(
            &tokens::TEXT,
            Some(true),
            Some(true),
            Some(true),
            Some(true),
        );
        assert!(resolved.style.modifiers.italic);
        assert!(resolved.style.modifiers.bold);
        assert!(resolved.style.modifiers.strikethrough);
        assert_eq!(
            resolved.style.bg,
            theme.resolve_token(&tokens::CODE).style.bg
        );
    }

    #[test]
    fn color_depth_reduces_colors_and_keeps_modifiers() {
        let theme = Theme::new(ThemeName::Dark);
        let style = CellStyle {
            fg: Some(ThemeColor::Rgb(0xdc, 0xdc, 0xdc)),
            bg: Some(ThemeColor::Rgb(0x20, 0x40, 0x60)),
            modifiers: Modifiers {
                bold: true,
                ..Modifiers::NONE
            },
        };
        let reduced = theme.reduce_style(style, ColorDepth::Ansi16, ColorChoice::Always, false);
        assert!(matches!(reduced.fg, Some(ThemeColor::Indexed(0..16))));
        assert!(reduced.modifiers.bold);
        let mono = theme.reduce_style(style, ColorDepth::TrueColor, ColorChoice::Never, false);
        assert_eq!(mono.fg, None);
        assert_eq!(mono.bg, None);
        assert!(mono.modifiers.bold);
        let no_color = theme.reduce_style(style, ColorDepth::TrueColor, ColorChoice::Auto, true);
        assert_eq!(no_color.fg, None);
        assert!(no_color.modifiers.bold);
    }

    #[test]
    fn xterm_cube_and_gray_conversion_is_stable() {
        assert_eq!(rgb_to_xterm(0, 0, 0), 16);
        assert_eq!(xterm_rgb(232), (8, 8, 8));
        assert_eq!(xterm_rgb(255), (238, 238, 238));
        assert!(matches!(rgb_to_xterm(0xdc, 0xdc, 0xdc), 232..=255));
    }
}
