//! The theme system, ported from pi's
//! `coding-agent/src/modes/interactive/theme/`
//! (`pi-tui-re/src_re/agent-components/theme.md`).
//!
//! **S5: the ~50-role vocabulary, behind the same accessors.** The theme
//! used to be three hard-coded palettes; it is now pi's `ThemeColor`/
//! `ThemeBg` token table ([`Role`], [`Palette`]), with the style functions
//! built from it. Call sites keep using `(theme.dim)(s)` /
//! `theme.markdown()`; only construction changed. A custom theme file
//! (TOML, pi's `theme-json.ts` shape) overlays individual roles; an invalid
//! file keeps the last-good palette and reports why.

pub mod accents;
// Gh #600: the 256-colour tier's lowering, at palette build. `pub(crate)` because
// the logo paints fixed brand hexes rather than roles and must lower too.
pub(crate) mod depth;
mod error;
// Gh #404 slice 1: the exported page's colour sheet (the `userMessageBg`
// luminance rule and the `[export]` theme section).
pub mod export;
mod highlight;
mod palette;
// Gh #574: resolving a `ui.theme` setting into a palette.
mod parse;
mod scheme;
pub mod thinking;
pub mod tokens;

pub use scheme::{detect_scheme, scheme_from_colorfgbg};
pub(crate) mod panels;

pub use error::ThemeError;
pub use export::{ExportOverrides, css_vars};
pub use highlight::{SyntaxStyles, highlight};
pub use palette::Palette;
// Gh #574: the setting-to-palette resolution, split at the ceiling.
pub use parse::{apply_file_at, is_pair, load, load_all, load_all_at, pair_sides, theme_file};

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Arc;

use lca_tui::widgets::markdown::MarkdownTheme;

/// A styled-text function: wrap text in SGR codes and reset.
pub type StyleFn = Arc<dyn Fn(&str) -> String + Send + Sync>;

macro_rules! roles {
    ($($variant:ident => $key:literal),* $(,)?) => {
        /// One theme role (pi's `ThemeColor`/`ThemeBg` vocabulary).
        #[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug, Hash)]
        pub enum Role {
            $(#[doc = $key] $variant),*
        }

        impl Role {
            /// Every role, in declaration order.
            pub const ALL: &'static [Role] = &[$(Role::$variant),*];

            /// The role's config-file key.
            pub fn key(self) -> &'static str {
                match self { $(Role::$variant => $key),* }
            }

            /// Parse a role from its config-file key.
            pub fn parse(key: &str) -> Option<Role> {
                match key { $($key => Some(Role::$variant),)* _ => None }
            }
        }
    };
}

impl Role {
    /// The thinking ramp's seven roles, from `off` to `max`.
    ///
    /// Declared in the enum's own order so `Palette::apply_thinking` can zip
    /// the ladder against it; written out rather than derived from a prefix
    /// because the ramp's order is a contract, and a prefix scan would silently
    /// reorder it if a role were ever renamed.
    pub const THINKING: &'static [Role] = &[
        Role::ThinkingOff,
        Role::ThinkingMinimal,
        Role::ThinkingLow,
        Role::ThinkingMedium,
        Role::ThinkingHigh,
        Role::ThinkingXhigh,
        Role::ThinkingMax,
    ];
}

roles! {
    Accent => "accent",
    Border => "border",
    BorderAccent => "borderAccent",
    BorderMuted => "borderMuted",
    Success => "success",
    Error => "error",
    Warning => "warning",
    Muted => "muted",
    Dim => "dim",
    Text => "text",
    ThinkingText => "thinkingText",
    ScrollbarTrack => "scrollbarTrack",
    ScrollbarThumb => "scrollbarThumb",
    SearchMatchText => "searchMatchText",
    UserMessageText => "userMessageText",
    CustomMessageText => "customMessageText",
    CustomMessageLabel => "customMessageLabel",
    ToolTitle => "toolTitle",
    ToolOutput => "toolOutput",
    MdHeading => "mdHeading",
    MdLink => "mdLink",
    MdLinkUrl => "mdLinkUrl",
    MdCode => "mdCode",
    MdCodeBlock => "mdCodeBlock",
    MdCodeBlockBorder => "mdCodeBlockBorder",
    MdQuote => "mdQuote",
    MdQuoteBorder => "mdQuoteBorder",
    MdHr => "mdHr",
    MdListBullet => "mdListBullet",
    ToolDiffAdded => "toolDiffAdded",
    ToolDiffRemoved => "toolDiffRemoved",
    ToolDiffContext => "toolDiffContext",
    SyntaxComment => "syntaxComment",
    SyntaxKeyword => "syntaxKeyword",
    SyntaxFunction => "syntaxFunction",
    SyntaxVariable => "syntaxVariable",
    SyntaxString => "syntaxString",
    SyntaxNumber => "syntaxNumber",
    SyntaxType => "syntaxType",
    SyntaxOperator => "syntaxOperator",
    SyntaxPunctuation => "syntaxPunctuation",
    ThinkingOff => "thinkingOff",
    ThinkingMinimal => "thinkingMinimal",
    ThinkingLow => "thinkingLow",
    ThinkingMedium => "thinkingMedium",
    ThinkingHigh => "thinkingHigh",
    ThinkingXhigh => "thinkingXhigh",
    ThinkingMax => "thinkingMax",
    BashMode => "bashMode",
    SelectedBg => "selectedBg",
    SearchMatchBg => "searchMatchBg",
    UserMessageBg => "userMessageBg",
    CustomMessageBg => "customMessageBg",
    SidePanel => "sidePanel",
    ToolPendingBg => "toolPendingBg",
    ToolSuccessBg => "toolSuccessBg",
    ToolErrorBg => "toolErrorBg",
}

/// How much color this theme may spend, per terminal rung (gh #172, gh #600).
///
/// The rungs mirror [`lca_tui::engine::colors::ColorDepth`] minus the "no
/// detection" case: the engine decides *which* rung a terminal is on, and a
/// theme is built at that rung. **The lowering happens once, here at build
/// time** - an [`ColorSupport::Ansi256`] theme's palette holds indices, so the
/// paint path is a captured [`Color`] and never arithmetic (gh #600's cost rule).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ColorSupport {
    /// The full palette: roles and `#RRGGBB` as RGB bytes.
    Truecolor,
    /// The 256-color palette: every RGB role is lowered to its nearest index
    /// (`theme::depth::nearest_256`, pi's three rules) at build time, and a
    /// theme file's own index passes through untouched.
    Ansi256,
    /// Sixteen ANSI colors: every channel maps to its nearest.
    Ansi16,
    /// No escapes at all (FR-UI-5).
    None,
}

impl ColorSupport {
    /// Whether this rung spends escapes at all. `None` is FR-UI-5's answer.
    #[must_use]
    pub fn paints(self) -> bool {
        self != ColorSupport::None
    }

    /// The rung the engine's detected depth asks for, or `None` when nothing
    /// should be painted.
    ///
    /// `ColorDepth::None` maps to [`ColorSupport::None`], which is the same
    /// answer `ui.color = never` gives - so a pipe or a `TERM=dumb` session
    /// spends nothing either, and an already-plain theme is never upgraded.
    #[must_use]
    pub fn for_depth(depth: lca_tui::engine::colors::ColorDepth) -> ColorSupport {
        match depth {
            lca_tui::engine::colors::ColorDepth::Truecolor => ColorSupport::Truecolor,
            lca_tui::engine::colors::ColorDepth::Ansi256 => ColorSupport::Ansi256,
            lca_tui::engine::colors::ColorDepth::Ansi16 => ColorSupport::Ansi16,
            lca_tui::engine::colors::ColorDepth::None => ColorSupport::None,
        }
    }
}

/// One color: the terminal default, a 24-bit color, or a 256-color index.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum Color {
    /// The terminal's default foreground (`""` in pi).
    #[default]
    Default,
    /// A 24-bit color.
    Rgb(u8, u8, u8),
    /// A 256-color palette index.
    Ansi256(u8),
}

impl Color {
    /// This colour as RGB bytes, or `None` for the terminal default.
    ///
    /// A destination with no terminal - the exported page - needs bytes or
    /// nothing; `Default` means "whatever the terminal shows", which is not an
    /// answer a `.html` file can give. A 256-colour index expands through the
    /// same standard cube the ANSI-16 lowering reads (gh #404 slice 1).
    #[must_use]
    pub fn rgb(self) -> Option<lca_tui::engine::colors::RgbColor> {
        match self {
            Self::Default => None,
            Self::Rgb(r, g, b) => Some(lca_tui::engine::colors::RgbColor { r, g, b }),
            Self::Ansi256(index) => {
                let (r, g, b) = ansi256_rgb(index);
                Some(lca_tui::engine::colors::RgbColor { r, g, b })
            }
        }
    }
}

/// The SGR parameters that select this color on the given channel, or
/// `None` for the terminal default. `channel` is `38` (foreground) or `48`
/// (background) - pi's `getFgAnsi`/`getBgAnsi` pair.
fn color_sgr(color: Color, channel: u8) -> Option<String> {
    match color {
        Color::Default => None,
        Color::Rgb(r, g, b) => Some(format!("{channel};2;{r};{g};{b}")),
        Color::Ansi256(index) => Some(format!("{channel};5;{index}")),
    }
}

/// The SGR code that turns one decoration back off. A style closes only
/// what it opened, so a nested style cannot kill the one around it
/// (`theme.md` §2's channel-scoped reset, extended to decorations).
fn decoration_reset(decoration: &str) -> &'static str {
    match decoration {
        "1" | "2" => "22", // bold, dim share the reset code
        "3" => "23",       // italic
        "4" => "24",       // underline
        "7" => "27",       // reverse video
        "9" => "29",       // strikethrough (ECMA-48 / ANSI SGR 29)
        _ => "22",
    }
}

/// The SGR for one style color on one channel (`38` fg, `48` bg): RGB
/// bytes in full color, the nearest ANSI index capped at sixteen.
fn channel_sgr(color: Color, channel: u8, support: ColorSupport) -> String {
    // Gh #600: the 256 rung. A theme-file index passes through untouched - it is
    // already the author's palette choice - and only an RGB value is lowered, by
    // the same function the palette build uses.
    if support == ColorSupport::Ansi256 {
        let index = match color {
            Color::Default => return String::new(),
            Color::Ansi256(index) => index,
            Color::Rgb(r, g, b) => depth::nearest_256(r, g, b),
        };
        return format!("{channel};5;{index}");
    }
    if support == ColorSupport::Ansi16 {
        let (r, g, b) = color_rgb(color);
        let index = nearest_16(r, g, b);
        // The dim half sits at the base (30-37 fg, 40-47 bg); the
        // bright half sits sixty higher (90-97/100-107). A bare
        // `base + index` would land bright red on `39` - the fg reset.
        let base = if channel == 38 { 30 } else { 40 };
        let code = if index < 8 {
            base + index
        } else {
            base + 60 + (index - 8)
        };
        return code.to_string();
    }
    match color {
        Color::Default => String::new(),
        Color::Rgb(r, g, b) => format!("{channel};2;{r};{g};{b}"),
        Color::Ansi256(index) => format!("{channel};5;{index}"),
    }
}

/// One color as RGB bytes, for the capped ladder: 256-color indices
/// expand through the standard cube first.
fn color_rgb(color: Color) -> (u8, u8, u8) {
    match color {
        Color::Default => (0, 0, 0),
        Color::Rgb(r, g, b) => (r, g, b),
        Color::Ansi256(index) => ansi256_rgb(index),
    }
}

/// The standard 256-color index as RGB: the 16 system colors (the VGA
/// table below), the 6x6x6 cube, then the grayscale ramp.
fn ansi256_rgb(index: u8) -> (u8, u8, u8) {
    const SYSTEM: [(u8, u8, u8); 16] = [
        (0, 0, 0),
        (170, 0, 0),
        (0, 170, 0),
        (170, 85, 0),
        (0, 0, 170),
        (170, 0, 170),
        (0, 170, 170),
        (170, 170, 170),
        (85, 85, 85),
        (255, 85, 85),
        (85, 255, 85),
        (255, 255, 85),
        (85, 85, 255),
        (255, 85, 255),
        (85, 255, 255),
        (255, 255, 255),
    ];
    if index < 16 {
        return SYSTEM[index as usize];
    }
    if index < 232 {
        let cube = index - 16;
        let step = |n: u8| if n == 0 { 0 } else { 55 + 40 * n };
        return (step(cube / 36), step((cube / 6) % 6), step(cube % 6));
    }
    let gray = 8 + 10 * (index - 232);
    (gray, gray, gray)
}

/// The nearest of the sixteen ANSI colors to one RGB triple: squared
/// Euclidean distance over the VGA table, ties going to the dimmer
/// entry (the first minimum wins).
fn nearest_16(r: u8, g: u8, b: u8) -> u8 {
    const TABLE: [(u8, u8, u8); 16] = [
        (0, 0, 0),
        (170, 0, 0),
        (0, 170, 0),
        (170, 85, 0),
        (0, 0, 170),
        (170, 0, 170),
        (0, 170, 170),
        (170, 170, 170),
        (85, 85, 85),
        (255, 85, 85),
        (85, 255, 85),
        (255, 255, 85),
        (85, 85, 255),
        (255, 85, 255),
        (85, 255, 255),
        (255, 255, 255),
    ];
    let distance = |(tr, tg, tb): (u8, u8, u8)| {
        let (dr, dg, db) = (
            r as i32 - tr as i32,
            g as i32 - tg as i32,
            b as i32 - tb as i32,
        );
        dr * dr + dg * dg + db * db
    };
    TABLE
        .iter()
        .enumerate()
        .min_by_key(|(_, entry)| distance(**entry))
        .map(|(index, _)| index as u8)
        .unwrap_or(7)
}

/// Build a foreground style function: pi's `fg()` - opens the color (and
/// any decoration) and resets **only those channels** (`ESC[39m`), so
/// layered styles compose and a nested reset cannot blank the outer color.
fn style(color: Color, decoration: &str, colored: bool) -> StyleFn {
    let decoration = decoration.to_string();
    Arc::new(move |text: &str| {
        if !colored {
            return text.to_string();
        }
        let mut open = Vec::new();
        let mut close = Vec::new();
        if !decoration.is_empty() {
            open.push(decoration.clone());
            close.push(decoration_reset(&decoration).to_string());
        }
        if let Some(color) = color_sgr(color, 38) {
            open.push(color);
            close.push("39".to_string());
        }
        if open.is_empty() {
            text.to_string()
        } else {
            format!("\x1b[{}m{text}\x1b[{}m", open.join(";"), close.join(";"))
        }
    })
}

/// Build a background style function: pi's `bg()` - same discipline on the
/// background channel (`ESC[49m`).
fn bg_style(color: Color, colored: bool) -> StyleFn {
    Arc::new(move |text: &str| {
        if !colored {
            return text.to_string();
        }
        match color_sgr(color, 48) {
            Some(open) => format!("\x1b[{open}m{text}\x1b[49m"),
            None => text.to_string(),
        }
    })
}

fn identity() -> StyleFn {
    Arc::new(|text: &str| text.to_string())
}

/// The UI's style roles.
#[derive(Clone)]
pub struct Theme {
    /// Whether color is enabled.
    pub colored: bool,
    /// The resolved role table (S5).
    pub palette: Palette,
    /// The theme's name (a built-in, or the file's stem).
    pub name: String,
    /// The theme file's optional `[export]` surfaces (gh #404 slice 1): what an
    /// exported page paints behind its content, when the theme pinned it.
    /// `Default` derives them from `userMessageBg`'s luminance.
    pub export: ExportOverrides,
    /// Dim text (reasoning, status).
    pub dim: StyleFn,
    /// Bold text.
    pub bold: StyleFn,
    /// The user prompt band.
    pub user: StyleFn,
    /// The assistant answer.
    pub assistant: StyleFn,
    /// Reasoning text.
    pub reasoning: StyleFn,
    /// Tool card text.
    pub tool: StyleFn,
    /// Success status.
    pub success: StyleFn,
    /// Error status.
    pub error: StyleFn,
    /// Warning status.
    pub warn: StyleFn,
    /// The footer's normal text.
    pub footer: StyleFn,
    /// The footer's accent (branch, model).
    pub accent: StyleFn,
    /// Every role's style, precomputed for `role()`.
    roles: BTreeMap<Role, StyleFn>,
    /// Every role's background style, precomputed for `bg()`.
    bgs: BTreeMap<Role, StyleFn>,
    /// How much color extension styled text may spend (gh #172).
    pub color_support: ColorSupport,
}

impl Theme {
    /// Build a theme from a palette at **full color**: the accessors are derived
    /// from the role table, so a custom overlay moves them too.
    ///
    /// This is the `Truecolor` form, which is what a caller that names no rung
    /// means (every unit fixture and every palette assertion). A session builds at
    /// its terminal's rung with [`Self::from_palette_at`], chosen once from
    /// `lca_tui::engine::colors::color_depth`.
    pub fn from_palette(name: &str, palette: Palette, colored: bool) -> Theme {
        Self::from_palette_at(name, palette, colored, ColorSupport::Truecolor)
    }

    /// Build a theme from a palette at a chosen rung (gh #600).
    ///
    /// At [`ColorSupport::Ansi256`] the palette is **lowered first**, so every
    /// style closure captures an index: the paint path does no arithmetic.
    pub fn from_palette_at(
        name: &str,
        palette: Palette,
        colored: bool,
        support: ColorSupport,
    ) -> Theme {
        // Gh #600: a `None` rung is FR-UI-5's answer - no escapes at all - so it
        // behaves exactly like a plain theme rather than a coloured one whose field
        // happens to say `None`. Without this, a `TERM=dumb` or piped session built
        // coloured style closures and painted 24-bit SGR into a pipe.
        //
        // The **caller's** flag is what "plain" means on the way back: `at_support`
        // rebuilds a plain theme from its own palette with the caller's `colored ==
        // false`, and a runtime `/theme` switch back to `dark` must restore colour.
        let colored = colored && support != ColorSupport::None;
        let palette = if support == ColorSupport::Ansi256 {
            depth::lowered_palette(&palette)
        } else {
            palette
        };
        let roles: BTreeMap<Role, StyleFn> = Role::ALL
            .iter()
            .map(|role| (*role, style(palette.get(*role), "", colored)))
            .collect();
        let bgs: BTreeMap<Role, StyleFn> = Role::ALL
            .iter()
            .map(|role| (*role, bg_style(palette.get(*role), colored)))
            .collect();
        let dim = style(palette.get(Role::Dim), "2", colored);
        let bold = style(palette.get(Role::Text), "1", colored);
        let user = style(palette.get(Role::UserMessageText), "1", colored);
        let reasoning = style(palette.get(Role::ThinkingText), "3", colored);
        let tool = style(palette.get(Role::ToolTitle), "", colored);
        let success = style(palette.get(Role::Success), "", colored);
        let error = style(palette.get(Role::Error), "", colored);
        let warn = style(palette.get(Role::Warning), "", colored);
        let footer = style(palette.get(Role::Muted), "", colored);
        let accent = style(palette.get(Role::Accent), "", colored);
        let color_support = if colored { support } else { ColorSupport::None };
        Theme {
            colored,
            palette,
            name: name.to_string(),
            export: ExportOverrides::default(),
            color_support,
            dim: if colored { dim } else { identity() },
            bold: if colored { bold } else { identity() },
            user: if colored { user } else { identity() },
            assistant: identity(),
            reasoning: if colored { reasoning } else { identity() },
            tool,
            success,
            error,
            warn,
            footer,
            accent,
            roles,
            bgs,
        }
    }

    /// This theme rebuilt at a terminal colour rung (gh #600).
    ///
    /// The palette is the theme's own (a custom overlay's, a derived `system`
    /// surface's), so a rung change never moves a role - only how it is spelled.
    /// A plain theme stays plain: `colored == false` forces the `None` rung.
    #[must_use]
    pub fn at_support(&self, support: ColorSupport) -> Theme {
        let mut theme =
            Self::from_palette_at(&self.name, self.palette.clone(), self.colored, support);
        // The file's export surfaces are the theme's, not the rung's: a 256-colour
        // terminal still exports a truecolor page.
        theme.export = self.export;
        theme
    }

    /// The **late-paint** theme (gh #397 slice 2): every style function emits a
    /// reserved placeholder colour encoding its role, so the transcript's
    /// width-keyed cache can hold theme-free layout rows and apply the live
    /// palette at paint time (`transcript::paint`).
    pub(crate) fn marker_theme() -> &'static Theme {
        static MARKER: std::sync::OnceLock<Theme> = std::sync::OnceLock::new();
        MARKER.get_or_init(|| Self::from_palette("marker", Palette::marker(), true))
    }

    /// The SGR parameter for one role on a channel (`38` fg, `48` bg) at this
    /// theme's colour rung, or the empty string for the terminal default.
    /// The late-paint decoder calls this once per marker span.
    pub(crate) fn role_sgr(&self, role: Role, channel: u8) -> String {
        if !self.colored {
            return String::new();
        }
        channel_sgr(self.palette.get(role), channel, self.color_support)
    }

    /// The SGR parameter for a fixed RGB value at this theme's colour rung
    /// (the logo's brand hexes and any raw truecolor a cached row carries).
    pub(crate) fn rgb_sgr(&self, r: u8, g: u8, b: u8, channel: u8) -> String {
        if !self.colored {
            return String::new();
        }
        channel_sgr(Color::Rgb(r, g, b), channel, self.color_support)
    }

    /// The colored theme (the dark-terminal palette).
    pub fn colored() -> Self {
        Self::from_palette("dark", Palette::dark(), true)
    }

    /// A light-terminal palette.
    pub fn light() -> Self {
        Self::from_palette("light", Palette::light(), true)
    }

    /// The `system` theme (gh #10): pi's shape with our TOML divergence.
    /// Foreground and background roles derive from the detected terminal
    /// palette ([`Palette::system`]); a terminal that answers nothing
    /// falls back to the scheme's hues, exactly like `auto` plus the
    /// terminal-default foreground. Rebuilt (and repainted) on every
    /// scheme/background answer while the theme follows detection.
    ///
    /// Not this cycle (mapped for pi-parity): `oklch()`/`okhsl()` color
    /// math, which full hue derivation would need, and pi's
    /// `theme.style()`/`colors`/`appearance` extension accessors - our
    /// role-based `role()`/`bg()` accessors already answer the theming
    /// need in our model (documented divergence, not a gap).
    pub fn system_theme(
        background: Option<lca_tui::engine::colors::RgbColor>,
        scheme: Option<lca_tui::engine::colors::ColorScheme>,
    ) -> Self {
        let scheme = scheme
            .or_else(|| background.map(|background| background.scheme()))
            .unwrap_or(lca_tui::engine::colors::ColorScheme::Dark);
        Self::from_palette("system", Palette::system(background, scheme), true)
    }

    /// Paint one extension span under a `text-style` (gh #172): each
    /// color resolves as a role through the palette or a `#RRGGBB`
    /// to its bytes, and the span closes
    /// every channel it opened - decorations, then foreground (`39`),
    /// then background (`49`) - so a custom background never leaks
    /// into the rows behind the widget.
    ///
    /// `content` must already be sanitized ([`crate::state::sanitize_text`]):
    /// this paints over live styles too (a tinted box washes styled
    /// children), and sanitizing here would escape those bytes twice.
    pub fn style_text(&self, content: &str, style: &lca_protocol::TextStyle) -> String {
        let content = content.to_string();
        match self.color_support {
            ColorSupport::None => content,
            support @ (ColorSupport::Truecolor | ColorSupport::Ansi256 | ColorSupport::Ansi16) => {
                let mut open = Vec::new();
                let mut close = Vec::new();
                // Bold and dim share the `22` reset, so one close
                // covers both.
                if style.bold {
                    open.push("1".to_string());
                }
                if style.dim {
                    open.push("2".to_string());
                }
                if style.bold || style.dim {
                    close.push("22".to_string());
                }
                if style.italic {
                    open.push("3".to_string());
                    close.push("23".to_string());
                }
                if style.underline {
                    open.push("4".to_string());
                    close.push("24".to_string());
                }
                if let Some(color) = style
                    .fg
                    .as_deref()
                    .and_then(|fg| self.resolve_style_color(fg))
                {
                    open.push(channel_sgr(color, 38, support));
                    close.push("39".to_string());
                }
                if let Some(color) = style
                    .bg
                    .as_deref()
                    .and_then(|bg| self.resolve_style_color(bg))
                {
                    open.push(channel_sgr(color, 48, support));
                    close.push("49".to_string());
                }
                if open.is_empty() {
                    content
                } else {
                    format!("\x1b[{}m{content}\x1b[{}m", open.join(";"), close.join(";"))
                }
            }
        }
    }

    /// One style color to a terminal color: a `#RRGGBB` (or pi's
    /// three-digit form) parses to its bytes, anything else resolves
    /// as a role through the palette. `None` is an unknown role or
    /// junk hex: the channel stays default, never a guess.
    fn resolve_style_color(&self, color: &str) -> Option<Color> {
        if color.starts_with('#') {
            // Hex must carry real bytes: `Default` (an empty value)
            // paints nothing, so only RGB survives.
            return match palette::parse_color(color) {
                Some(rgb @ Color::Rgb(..)) => Some(rgb),
                _ => None,
            };
        }
        match Role::parse(color).map(|role| self.palette.get(role)) {
            // The terminal default paints nothing: the channel stays
            // default, which reads the same and nests safely.
            Some(Color::Default) | None => None,
            some => some,
        }
    }

    /// The 16-color theme (gh #172): the dark palette capped at the
    /// ANSI ladder. The transcript keeps its own styles; only the
    /// extension styled-text path reads `color_support`.
    pub fn limited() -> Self {
        Self::from_palette_at("limited", Palette::dark(), true, ColorSupport::Ansi16)
    }

    /// The plain theme (FR-UI-5).
    pub fn plain() -> Self {
        let mut plain = Self::from_palette("plain", Palette::dark(), false);
        plain.dim = identity();
        plain.bold = identity();
        plain.user = identity();
        plain.reasoning = identity();
        plain.tool = identity();
        plain.success = identity();
        plain.error = identity();
        plain.warn = identity();
        plain.footer = identity();
        plain.accent = identity();
        plain.roles = Role::ALL.iter().map(|role| (*role, identity())).collect();
        plain.bgs = Role::ALL.iter().map(|role| (*role, identity())).collect();
        plain
    }

    /// A built-in theme by name, or `None` when the name is unknown.
    pub fn named(name: &str) -> Option<Theme> {
        match name {
            "default" | "dark" => Some(Self::colored()),
            "light" => Some(Self::light()),
            "plain" => Some(Self::plain()),
            _ => None,
        }
    }

    /// The scheme-aware default (FR-UI-17): the light palette when the
    /// terminal reports a light background, the dark one otherwise.
    pub fn auto() -> Self {
        Self::for_scheme(detect_scheme())
    }

    /// The palette for a detected scheme (`None`: assume dark).
    pub fn for_scheme(scheme: Option<lca_tui::engine::colors::ColorScheme>) -> Self {
        match scheme {
            Some(lca_tui::engine::colors::ColorScheme::Light) => Self::light(),
            _ => Self::colored(),
        }
    }

    /// The underline decoration (pi's `chalk.underline`).
    pub fn underline(&self) -> StyleFn {
        if self.colored {
            style(self.palette.get(Role::Text), "4", true)
        } else {
            identity()
        }
    }

    /// The style function for any role in the vocabulary.
    pub fn role(&self, role: Role) -> StyleFn {
        self.roles
            .get(&role)
            .cloned()
            .unwrap_or_else(|| style(self.palette.get(role), "", self.colored))
    }

    /// A role's color with pi's bold on top: every tool-card title is
    /// `theme.fg("toolTitle", theme.bold(name))` in pi's renderers, and a
    /// colorless bold is what lets the role's color survive (`theme.md`
    /// §3's nesting rule).
    pub fn role_bold(&self, role: Role) -> StyleFn {
        style(self.palette.get(role), "1", self.colored)
    }

    /// The background style function for any role in the vocabulary (pi's
    /// `theme.bg(...)`): wraps a run of text - or a row padded to the
    /// screen width - in the role's background and resets only that
    /// channel.
    pub fn bg(&self, role: Role) -> StyleFn {
        self.bgs
            .get(&role)
            .cloned()
            .unwrap_or_else(|| bg_style(self.palette.get(role), self.colored))
    }

    /// The markdown theme derived from these roles.
    pub fn markdown(&self) -> MarkdownTheme {
        // pi's `getCliHighlightTheme`: the nine `syntax*` roles resolved
        // once per call. An operator/punctuation role that paints exactly
        // like `text` (pi's own defaults do) stays `None`, so a block of
        // code carries no no-op escapes.
        let syntax = SyntaxStyles {
            comment: self.role(Role::SyntaxComment),
            keyword: self.role(Role::SyntaxKeyword),
            function: self.role(Role::SyntaxFunction),
            variable: self.role(Role::SyntaxVariable),
            string: self.role(Role::SyntaxString),
            number: self.role(Role::SyntaxNumber),
            type_: self.role(Role::SyntaxType),
            operator: (self.palette.get(Role::SyntaxOperator) != self.palette.get(Role::Text))
                .then(|| self.role(Role::SyntaxOperator)),
            punctuation: (self.palette.get(Role::SyntaxPunctuation)
                != self.palette.get(Role::Text))
            .then(|| self.role(Role::SyntaxPunctuation)),
        };
        // `(code, lang)` -> styled lines, or `None` for a language this
        // port does not know; the markdown renderer then paints every line
        // `mdCodeBlock`, exactly pi's unknown-language path.
        let hook: lca_tui::widgets::markdown::HighlightFn =
            Arc::new(move |code, lang| highlight(code, lang, &syntax));
        MarkdownTheme {
            // pi's heading is a color and nothing else - the renderer adds
            // the bold (markdown.md §4), and h3+ gets no bold at all.
            heading: if self.colored {
                style(self.palette.get(Role::MdHeading), "", true)
            } else {
                identity()
            },
            // pi's markdown decorations are chalk: bold, italic, underline
            // and strikethrough are decoration-only, so a colored style
            // around them survives (markdown.md §3 - a nested reset must
            // never carry a color, or `heading(bold(x))` renders in the
            // body color instead of `mdHeading`).
            bold: self.decoration("1"),
            underline: self.decoration("4"),
            italic: self.decoration("3"),
            strike: self.decoration("9"),
            code: self.role(Role::MdCode),
            code_block: self.role(Role::MdCodeBlock),
            code_block_border: self.role(Role::MdCodeBlockBorder),
            link: self.role(Role::MdLink),
            link_url: self.role(Role::MdLinkUrl),
            list_bullet: self.role(Role::MdListBullet),
            quote: self.role(Role::MdQuote),
            quote_border: self.role(Role::MdQuoteBorder),
            hr: self.role(Role::MdHr),
            // pi's mermaid roles (chrome.md §mermaid): the title is
            // accent-over-bold, the rest are the roles pi's theme maps.
            mermaid_border: self.role(Role::BorderMuted),
            mermaid_text: self.role(Role::Text),
            mermaid_edge: self.role(Role::Accent),
            mermaid_edge_label: self.role(Role::Muted),
            mermaid_title: {
                let accent = self.role(Role::Accent);
                let bold = self.decoration("1");
                Arc::new(move |s: &str| accent(&bold(s))) as StyleFn
            },
            warning: self.role(Role::Warning),
            highlight: Some(hook),
        }
    }

    /// A decoration-only style: SGR code on, its own close code off, no
    /// color touched.
    fn decoration(&self, code: &'static str) -> StyleFn {
        if self.colored {
            style(Color::Default, code, true)
        } else {
            identity()
        }
    }
}

/// The built-in theme names (`/theme`'s picker).
pub const THEMES: &[&str] = &["dark", "light", "plain", "system"];

/// The built-in theme names plus every custom `<name>.toml` in `dir`,
/// sorted (S5: a custom theme joins the picker).
pub fn theme_names(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = THEMES.iter().map(|name| name.to_string()).collect();
    if let Ok(entries) = std::fs::read_dir(dir) {
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().to_string();
            // `<name>.toml` and `<name>.light.toml` / `<name>.dark.toml`
            // both register the bare `<name>`.
            if let Some(stem) = name.strip_suffix(".toml") {
                let stem = stem
                    .strip_suffix(".light")
                    .or_else(|| stem.strip_suffix(".dark"))
                    .unwrap_or(stem);
                if !stem.is_empty() && !names.iter().any(|existing| existing == stem) {
                    names.push(stem.to_string());
                }
            }
        }
    }
    names
}

/// The directory custom theme files live in.
pub fn themes_dir(config_dir: &Path) -> std::path::PathBuf {
    config_dir.join("themes")
}

/// The built-in names plus every custom file across dirs (gh #70):
/// explicit `--theme` dirs first, so an explicit file wins a shared
/// name, then the configured dir unless `--no-themes` skipped it.
pub fn theme_names_all(dirs: &[std::path::PathBuf]) -> Vec<String> {
    let mut names: Vec<String> = THEMES.iter().map(|name| name.to_string()).collect();
    for dir in dirs {
        for name in theme_names(dir) {
            if !names.iter().any(|existing| existing == &name) {
                names.push(name);
            }
        }
    }
    names
}

impl Default for Theme {
    fn default() -> Self {
        Self::colored()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn colored_styles_wrap_and_reset() {
        let t = Theme::colored();
        // `theme.md` §2: a style closes only the channels it opened - the
        // decoration and the color - so a style around it survives.
        assert_eq!((t.bold)("x"), "\x1b[1;38;2;212;212;212mx\x1b[22;39m");
        assert!(t.colored);
    }

    // Verifies: R1 - `fg()`/`bg()` reset only their own channel, so a
    // colored run inside another colored run composes instead of blanking
    // the outer style.
    #[test]
    fn fg_and_bg_reset_only_their_own_channel() {
        let t = Theme::colored();
        assert!(
            (t.role(Role::Accent))("x").ends_with("\x1b[39m"),
            "foreground closes with 39"
        );
        let bg = (t.bg(Role::UserMessageBg))("x");
        assert!(
            bg.starts_with("\x1b[48;2;"),
            "background opens on channel 48: {bg:?}"
        );
        assert!(
            bg.ends_with("\x1b[49m"),
            "background closes with 49: {bg:?}"
        );
        // The band's content color inside the band's background: the
        // inner close must not be `0m`, or the band would go transparent
        // for the rest of the row.
        let inner = (t.role(Role::UserMessageText))("hello");
        let row = (t.bg(Role::UserMessageBg))(&inner);
        assert!(
            !row.contains("\x1b[0m") && row.ends_with("\x1b[49m"),
            "no full reset inside a band: {row:?}"
        );
        assert!(
            row.contains("\x1b[39m"),
            "the inner color still closes: {row:?}"
        );
    }

    #[test]
    fn plain_is_identity() {
        let t = Theme::plain();
        assert_eq!((t.bold)("x"), "x");
        assert_eq!((t.user)("hi"), "hi");
        assert!(!t.colored);
    }

    #[test]
    fn every_role_resolves_in_both_builtin_palettes() {
        assert!(Palette::dark().is_complete(), "dark palette is complete");
        assert!(Palette::light().is_complete(), "light palette is complete");
        assert_eq!(Role::ALL.len(), 57, "the ~50-token vocabulary");
    }

    #[test]
    fn a_custom_overlay_moves_only_the_roles_it_names() {
        let base = Palette::dark();
        let (overlaid, applied) = base
            .overlay("accent = \"#123456\"\nmdCode = \"#abcdef\"\n")
            .expect("valid overlay");
        assert_eq!(applied, 2);
        assert_eq!(overlaid.get(Role::Accent), Color::Rgb(0x12, 0x34, 0x56));
        assert_eq!(overlaid.get(Role::MdCode), Color::Rgb(0xab, 0xcd, 0xef));
        // Untouched roles keep the base value.
        assert_eq!(overlaid.get(Role::Error), base.get(Role::Error));
    }

    #[test]
    fn a_custom_overlay_resolves_named_vars_and_256_indices() {
        let base = Palette::dark();
        let (overlaid, _) = base
            .overlay(
                "vars = { teal = \"#00ffcc\" }\n[colors]\naccent = \"teal\"\nborder = \"42\"\n",
            )
            .expect("valid overlay");
        assert_eq!(overlaid.get(Role::Accent), Color::Rgb(0, 0xff, 0xcc));
        assert_eq!(overlaid.get(Role::Border), Color::Ansi256(42));
    }

    #[test]
    fn an_invalid_overlay_is_refused() {
        let base = Palette::dark();
        assert!(base.overlay("accent = \"not-a-color\"").is_err());
        assert!(base.overlay("this is not toml = = =").is_err());
    }

    #[test]
    fn a_missing_role_falls_back_to_text() {
        let palette = Palette::from(&[(Role::Text, "#ffffff")]);
        assert_eq!(palette.get(Role::Accent), Color::Rgb(0xff, 0xff, 0xff));
    }

    #[test]
    fn plain_theme_keeps_the_role_table_but_paints_nothing() {
        let t = Theme::plain();
        assert_eq!((t.role(Role::MdHeading))("h"), "h");
        assert_eq!((t.role(Role::SyntaxKeyword))("fn"), "fn");
    }

    // Verifies: F2 - a built-in theme name resolves without the custom-file
    // "not found" notice, and an unknown name still says so.
    #[test]
    fn built_in_theme_names_resolve_without_a_notice() {
        let dir = std::path::Path::new("/nonexistent-theme-dir");
        assert!(load("dark", None, dir).1.is_none());
        assert!(load("light", None, dir).1.is_none());
        assert!(load("plain", None, dir).1.is_none());
        assert!(load("auto", None, dir).1.is_none());
        let notice = load("nope", None, dir).1.expect("unknown name reports");
        assert!(notice.contains("not found"), "{notice}");
    }

    // Verifies: R3 - the operator and punctuation roles are painted only
    // when the palette paints them differently from `text` (pi's own
    // defaults are the text color), so a default block carries no no-op
    // escapes while a custom theme that colors them does.
    #[test]
    fn operator_roles_paint_only_when_the_palette_colors_them() {
        let code = "a = 1;";
        let run = |theme: &Theme| {
            let hook = theme.markdown().highlight.expect("a highlight hook");
            hook(code, "rust").expect("rust is known")
        };

        let default = run(&Theme::colored());
        assert!(
            !default.iter().any(|l| l.contains("38;2;212;212;212")),
            "the default palette paints operators exactly like text, so it skips them: {default:?}"
        );
        assert!(
            default.iter().any(|l| l.contains("38;2;156;220;254")),
            "the variable is still a variable: {default:?}"
        );

        let (palette, _) = Palette::dark()
            .overlay("syntaxOperator = \"#ff0000\"\nsyntaxPunctuation = \"#00ff00\"\n")
            .expect("a valid overlay");
        let custom = run(&Theme::from_palette("custom", palette, true));
        assert!(
            custom.iter().any(|l| l.contains("38;2;255;0;0")),
            "a palette that colors operators gets them: {custom:?}"
        );
        assert!(
            custom.iter().any(|l| l.contains("38;2;0;255;0")),
            "and punctuation too: {custom:?}"
        );
    }

    #[test]
    fn role_keys_round_trip() {
        for role in Role::ALL {
            assert_eq!(Role::parse(role.key()), Some(*role));
        }
    }
}

#[cfg(test)]
mod styled_text_tests {
    use super::*;

    fn styled(fg: Option<&str>, bg: Option<&str>) -> lca_protocol::TextStyle {
        lca_protocol::TextStyle {
            fg: fg.map(str::to_string),
            bg: bg.map(str::to_string),
            bold: false,
            dim: false,
            italic: false,
            underline: false,
        }
    }

    // Verifies: gh #172 pillar 1 - hex parses to RGB bytes on both
    // channels at once, and each channel closes independently (39/49,
    // never a shared 0m that would blank the row behind the widget).
    #[test]
    fn hex_paints_both_channels_with_independent_resets() {
        let theme = Theme::colored();
        let mut style = styled(Some("#50fa7b"), Some("#282a36"));
        style.bold = true;
        style.underline = true;
        assert_eq!(
            theme.style_text("hex", &style),
            "\x1b[1;4;38;2;80;250;123;48;2;40;42;54mhex\x1b[22;24;39;49m"
        );
    }

    // Verifies: gh #172 - a role resolves through the palette, and an
    // unknown role degrades to the channel default (no SGR for that
    // channel), never an error and never a guess.
    #[test]
    fn roles_resolve_and_unknown_roles_degrade() {
        let theme = Theme::colored();
        let out = theme.style_text("x", &styled(Some("accent"), None));
        assert!(
            out.starts_with("\x1b[38;2;") && out.ends_with("x\x1b[39m"),
            "the accent role paints and closes fg-only: {out:?}"
        );
        assert_eq!(
            theme.style_text("x", &styled(Some("no-such-role"), None)),
            "x",
            "an unknown role paints nothing"
        );
        assert_eq!(
            theme.style_text("x", &styled(Some("#zzzzzz"), Some("#12345"))),
            "x",
            "junk hex paints nothing"
        );
    }

    // Verifies: FR-UI-5 on the new surface - without color the styled
    // span is its bare text, decorations included.
    #[test]
    fn no_color_renders_bare_text() {
        let theme = Theme::plain();
        let mut style = styled(Some("#50fa7b"), Some("#282a36"));
        style.bold = true;
        assert_eq!(theme.style_text("x", &style), "x");
    }

    // Verifies: gh #172 - the 16-color ladder maps each channel to the
    // nearest ANSI color, decorations intact.
    #[test]
    fn sixteen_color_maps_to_the_nearest_ansi() {
        let theme = Theme::limited();
        let out = theme.style_text("x", &styled(Some("#ff0000"), Some("#0000ff")));
        assert_eq!(out, "\x1b[31;44mx\x1b[39;49m", "red on blue: {out:?}");
        let out = theme.style_text("x", &styled(Some("accent"), None));
        assert!(
            out.starts_with("\x1b[3") && out.ends_with("x\x1b[39m"),
            "a role rides the same ladder: {out:?}"
        );
    }
}

#[cfg(test)]
mod extra_dir_tests {
    use super::*;

    // Verifies: gh #70 - explicit dirs join the picker's pool first, so
    // an explicit file wins a shared name.
    #[test]
    fn explicit_dirs_join_the_pool_first() {
        let root = std::env::temp_dir().join(format!(
            "lca-theme-pool-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|elapsed| elapsed.as_nanos())
                .unwrap_or(0)
        ));
        std::fs::create_dir_all(&root).expect("mkdir");
        std::fs::write(root.join("custom.toml"), "[roles]\n").expect("write");
        let names = theme_names_all(&[root.clone(), std::path::PathBuf::new()]);
        assert!(
            names.contains(&"custom".to_string()),
            "pool lists it: {names:?}"
        );
        assert!(names.contains(&"dark".to_string()), "built-ins stay");
        let _ = std::fs::remove_dir_all(&root);
    }

    // Verifies: gh #70 - the loader falls back across dirs in order.
    #[test]
    fn loader_falls_back_across_dirs() {
        let root = std::env::temp_dir().join(format!(
            "lca-theme-load-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|elapsed| elapsed.as_nanos())
                .unwrap_or(0)
        ));
        std::fs::create_dir_all(&root).expect("mkdir");
        std::fs::write(root.join("custom.toml"), "[roles]\n").expect("write");
        let (theme, notice) = load_all("custom", None, std::slice::from_ref(&root));
        assert_eq!(theme.name, "custom", "loads from the extra dir");
        assert!(notice.is_some_and(|notice| notice.contains("role(s) applied")));
        let (_, missing) = load_all(
            "nope",
            None,
            &[
                root.clone(),
                std::path::PathBuf::from("/nonexistent-lca-dir"),
            ],
        );
        assert!(missing.is_some_and(|notice| notice.contains("not found")));
        let _ = std::fs::remove_dir_all(&root);
    }
}
