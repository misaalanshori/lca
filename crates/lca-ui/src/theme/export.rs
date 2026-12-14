//! The exported page's colour sheet (gh #404 slice 1).
//!
//! # The rule, and where it came from
//!
//! pi's HTML export writes the **resolved** theme into the page as CSS custom
//! properties, and adds three surfaces the terminal vocabulary does not have:
//! `pageBg`, `cardBg`, `infoBg` (`export-html/index.ts`'s `generateThemeVars`).
//! A theme may pin those three in an `export` section; when it does not, pi
//! derives them from `userMessageBg`'s relative luminance
//! (`deriveExportColors`), which is the half that matters: an exported dark
//! session must not open as a white page with dark text.
//!
//! The derivation is kept **exact**, factors and offsets included:
//!
//! | | light (`luminance > 0.5`) | dark |
//! |---|---|---|
//! | page | base × 0.96 | base × 0.7 |
//! | card | base | base × 0.85 |
//! | info | r+10, g+5, b−20 (clamped) | r+20, g+15, b (clamped) |
//!
//! A theme that names no `userMessageBg` at all (the `plain` and `system`
//! themes both resolve it to the terminal default) falls back to pi's literal
//! dark surfaces, `#18181e` / `#1e1e24` / `#3c3728`.
//!
//! # Why this lives in the theme crate and not in the exporter
//!
//! `lca-session` depends on `lca-protocol` only; it has no theme, no palette and
//! no vocabulary, and giving it one would invert the layering for a page's
//! colours. So the *rule* lives here, beside the roles it reads, and the
//! exporter is handed the finished variables and writes them out
//! (`lca_session::export_html::render_html`). The split is why the luminance
//! rows are beside the roles rather than in the export tests.
//!
//! # Ink
//!
//! One case pi does not handle, because pi's themes always define `text`: a
//! theme that names **no** roles (`plain`, `system` on a terminal that answered
//! nothing) still has to produce a readable page. Every role the page prints
//! with therefore has a fallback: `text` and its family become a neutral ink
//! picked from the page's own luminance, so the pair the reader gets is
//! readable by construction rather than by luck. The rows assert the contrast
//! ratio, not the hex.

use lca_tui::engine::colors::RgbColor;

use super::error::ThemeError;
use super::{Color, Role, Theme, accents};

/// pi's dark surfaces, used when the theme resolves no `userMessageBg`.
const DARK_PAGE: RgbColor = RgbColor {
    r: 24,
    g: 24,
    b: 30,
};
/// See [`DARK_PAGE`].
const DARK_CARD: RgbColor = RgbColor {
    r: 30,
    g: 30,
    b: 36,
};
/// See [`DARK_PAGE`].
const DARK_INFO: RgbColor = RgbColor {
    r: 60,
    g: 55,
    b: 40,
};

/// The light page's ink: near-black, not pure black (a pure pair reads as a
/// scan line on an LCD and is harsher than any terminal theme).
const LIGHT_INK: RgbColor = RgbColor {
    r: 26,
    g: 26,
    b: 26,
};
/// The dark page's ink: the same idea inverted.
const DARK_INK: RgbColor = RgbColor {
    r: 230,
    g: 230,
    b: 230,
};
/// The muted ink on a light page.
const LIGHT_DIM_INK: RgbColor = RgbColor {
    r: 90,
    g: 90,
    b: 90,
};
/// The muted ink on a dark page.
const DARK_DIM_INK: RgbColor = RgbColor {
    r: 154,
    g: 154,
    b: 154,
};

/// A theme file's optional `[export]` section: the page's three surfaces
/// (gh #404 slice 1, pi's `ThemeJsonSchema.export`).
///
/// `None` means "derive it", which is the whole point of the fallback: a theme
/// written before this table existed keeps rendering, and one that wants a
/// exact page colour says so.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ExportOverrides {
    /// The page's own background.
    pub page_bg: Option<Color>,
    /// The background of a card (a tool result, a message bubble).
    pub card_bg: Option<Color>,
    /// The background of the informational surfaces (the header, a notice).
    pub info_bg: Option<Color>,
}

impl ExportOverrides {
    /// Read the `[export]` table of a theme file.
    ///
    /// A file with no `[export]` table is every existing theme and yields
    /// [`Self::default`]. A malformed colour **is** an error, for the same
    /// reason a malformed role is: the file asked for something and the answer
    /// would otherwise be a silently different page.
    ///
    /// `""` - the theme vocabulary's "terminal default" - means "no override"
    /// here, because a page has no terminal to fall back to.
    pub fn parse(text: &str) -> Result<Self, ThemeError> {
        let Ok(value) = toml::from_str::<toml::Value>(text) else {
            // The overlay already refused the file for the same reason; a
            // second complaint would be a second notice for one defect.
            return Ok(Self::default());
        };
        let Some(table) = value.get("export").and_then(|entry| entry.as_table()) else {
            return Ok(Self::default());
        };
        let read = |key: &str, wanted: &mut Option<Color>| -> Result<(), ThemeError> {
            let Some(raw) = table.get(key) else {
                return Ok(());
            };
            let Some(spelled) = raw.as_str() else {
                return Err(ThemeError::ExportNotAString {
                    key: key.to_string(),
                });
            };
            let Some(color) = super::palette::parse_color(spelled) else {
                return Err(ThemeError::ExportColor {
                    key: key.to_string(),
                    value: spelled.to_string(),
                });
            };
            // `""` is the terminal default, which a page cannot express.
            *wanted = (color != Color::Default).then_some(color);
            Ok(())
        };
        let mut overrides = Self::default();
        read("pageBg", &mut overrides.page_bg)?;
        read("cardBg", &mut overrides.card_bg)?;
        read("infoBg", &mut overrides.info_bg)?;
        Ok(overrides)
    }
}

/// The page's colour variables, as `(name, css value)` pairs in a fixed order.
///
/// The names are the theme's own role keys plus the three page surfaces, so a
/// reader who writes a theme finds the same words in the page's stylesheet.
pub fn css_vars(theme: &Theme) -> Vec<(String, String)> {
    let base = role_rgb(theme, Role::UserMessageBg);
    let derived = match base {
        Some(base) => derive(base),
        None => Surfaces {
            page: DARK_PAGE,
            card: DARK_CARD,
            info: DARK_INFO,
        },
    };
    let page = pinned(theme.export.page_bg).unwrap_or(derived.page);
    let card = pinned(theme.export.card_bg).unwrap_or(derived.card);
    let info = pinned(theme.export.info_bg).unwrap_or(derived.info);
    // The page's own lightness decides the fallback ink, not the theme's name:
    // a light page pinned in a dark theme must still get dark ink.
    let light = accents::relative_luminance(page) > 0.5;
    let ink = if light { LIGHT_INK } else { DARK_INK };
    let dim = if light { LIGHT_DIM_INK } else { DARK_DIM_INK };
    // Body ink is *checked against the surface it lands on*: a theme's `text` is
    // kept when it reads there and replaced when it does not, which is the one
    // case a pinned page can create (a dark theme pinning a white page) and the
    // one case the `system` theme always creates (it names no ink at all).
    let text = readable(role_rgb(theme, Role::Text), page, ink);
    let muted = role_rgb(theme, Role::Muted).unwrap_or(dim);
    let accent = role_rgb(theme, Role::Accent).unwrap_or(text);
    let border = role_rgb(theme, Role::Border).unwrap_or(dim);
    let user_bg = base.unwrap_or(card);
    let user_text = readable(role_rgb(theme, Role::UserMessageText), user_bg, text);
    let tool_bg = role_rgb(theme, Role::ToolPendingBg).unwrap_or(card);
    let tool_ok = role_rgb(theme, Role::ToolSuccessBg).unwrap_or(tool_bg);
    let tool_err = role_rgb(theme, Role::ToolErrorBg).unwrap_or(tool_bg);
    // The card's state word is ink, not a band, so it takes the status roles.
    let tool_ok_ink = role_rgb(theme, Role::Success).unwrap_or(text);
    let tool_err_ink = role_rgb(theme, Role::Error).unwrap_or(text);
    let vars = [
        ("pageBg", page),
        ("cardBg", card),
        ("infoBg", info),
        ("text", text),
        ("muted", muted),
        ("accent", accent),
        ("border", border),
        ("userBg", user_bg),
        ("userText", user_text),
        ("toolBg", tool_bg),
        ("toolOkBg", tool_ok),
        ("toolErrBg", tool_err),
        ("toolOkInk", tool_ok_ink),
        ("toolErrInk", tool_err_ink),
    ];
    vars.iter()
        .map(|(name, color)| ((*name).to_string(), accents::hex(*color)))
        .collect()
}

/// The three surfaces the derivation produces.
struct Surfaces {
    page: RgbColor,
    card: RgbColor,
    info: RgbColor,
}

/// pi's `deriveExportColors`, step for step.
fn derive(base: RgbColor) -> Surfaces {
    if accents::relative_luminance(base) > 0.5 {
        Surfaces {
            page: scale(base, 0.96),
            card: base,
            info: shift(base, 10, 5, -20),
        }
    } else {
        Surfaces {
            page: scale(base, 0.7),
            card: scale(base, 0.85),
            info: shift(base, 20, 15, 0),
        }
    }
}

/// A role as RGB bytes; `None` when the theme resolved it to the terminal
/// default (nothing to promise an HTML page).
fn role_rgb(theme: &Theme, role: Role) -> Option<RgbColor> {
    theme.palette.get(role).rgb()
}

/// The WCAG AA floor for body text: what "readable" means in the rows.
const BODY_CONTRAST: f64 = 4.5;

/// The preferred ink when it reads on `surface`, else the surface's own.
fn readable(preferred: Option<RgbColor>, surface: RgbColor, fallback: RgbColor) -> RgbColor {
    match preferred {
        Some(color) if accents::contrast(color, surface) >= BODY_CONTRAST => color,
        _ => fallback,
    }
}

/// A pinned surface, if the theme set one to something a page can paint.
fn pinned(color: Option<Color>) -> Option<RgbColor> {
    color.and_then(Color::rgb)
}

/// Multiply each channel, the way pi's `adjustBrightness` does.
fn scale(color: RgbColor, factor: f64) -> RgbColor {
    let adjust = |channel: u8| (f64::from(channel) * factor).round().clamp(0.0, 255.0) as u8;
    RgbColor {
        r: adjust(color.r),
        g: adjust(color.g),
        b: adjust(color.b),
    }
}

/// Add offsets per channel, saturating: pi's light/dark `info` surface.
fn shift(color: RgbColor, dr: i16, dg: i16, db: i16) -> RgbColor {
    let adjust = |channel: u8, delta: i16| (i16::from(channel) + delta).clamp(0, 255) as u8;
    RgbColor {
        r: adjust(color.r, dr),
        g: adjust(color.g, dg),
        b: adjust(color.b, db),
    }
}

#[cfg(test)]
#[path = "export_tests.rs"]
mod export_tests;
