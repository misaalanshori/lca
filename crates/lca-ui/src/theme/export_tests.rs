//! Rows for the exported page's colour sheet (gh #404 slice 1).
//!
//! The rule is pi's (`export-html/index.ts`'s `deriveExportColors`), so the
//! dark/light expectations below are that function's arithmetic, written out:
//! a hex that changes is a rule that changed.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code: a panic here is a failed assertion.

use super::{ExportOverrides, css_vars};
use crate::theme::{Color, Theme, accents};
use lca_tui::engine::colors::{ColorScheme, RgbColor};

/// One variable's value, by name.
fn var(vars: &[(String, String)], name: &str) -> String {
    vars.iter()
        .find(|(key, _)| key == name)
        .map(|(_, value)| value.clone())
        .unwrap_or_else(|| panic!("the page carries --{name}"))
}

/// `#rrggbb` back to bytes, so the rows can assert contrast rather than hex.
fn rgb(hex: &str) -> RgbColor {
    let hex = hex.strip_prefix('#').expect("a hex colour");
    let channel = |at: usize| {
        u8::from_str_radix(hex.get(at..at + 2).expect("two hex digits"), 16).expect("hex")
    };
    RgbColor {
        r: channel(0),
        g: channel(2),
        b: channel(4),
    }
}

// Verifies: gh #404 slice 1 - a dark theme's exported page is derived from the
// user-message band by pi's factors (page × 0.7, card × 0.85, info +20/+15/+0),
// so a dark session does not open as a white page.
#[test]
fn a_dark_theme_derives_the_page_from_the_user_message_band() {
    let vars = css_vars(&Theme::colored());
    // `#343541` × 0.7 = #24252e; × 0.85 = #2c2d37; +20/+15/+0 = #484441.
    assert_eq!(var(&vars, "pageBg"), "#24252e");
    assert_eq!(var(&vars, "cardBg"), "#2c2d37");
    assert_eq!(var(&vars, "infoBg"), "#484441");
    // The body text is the theme's own, not derived: a dark theme that named
    // its ink keeps it.
    assert_eq!(var(&vars, "text"), "#d4d4d4");
}

// Verifies: gh #404 slice 1 - the light half of pi's rule: page × 0.96, card is
// the band itself, info +10/+5/−20.
#[test]
fn a_light_theme_derives_a_light_page() {
    let vars = css_vars(&Theme::light());
    // `#e8e8e8` × 0.96 = #dfdfdf; card = #e8e8e8; +10/+5/−20 = #f2edd4.
    assert_eq!(var(&vars, "pageBg"), "#dfdfdf");
    assert_eq!(var(&vars, "cardBg"), "#e8e8e8");
    assert_eq!(var(&vars, "infoBg"), "#f2edd4");
    assert_eq!(var(&vars, "text"), "#1f2328");
}

// Verifies: gh #404 slice 1 - the row the brief names: a theme that resolved no
// colour roles at all (the `system` theme on a terminal that answered nothing)
// still exports pi's dark surfaces, and the ink the page prints with clears the
// WCAG AA body-text floor against the page it is printed on.
#[test]
fn a_theme_without_colour_roles_falls_back_by_luminance() {
    let theme = Theme::system_theme(None, Some(ColorScheme::Dark));
    let vars = css_vars(&theme);
    assert_eq!(var(&vars, "pageBg"), "#18181e");
    assert_eq!(var(&vars, "cardBg"), "#1e1e24");
    assert_eq!(var(&vars, "infoBg"), "#3c3728");
    let page = rgb(&var(&vars, "pageBg"));
    let text = rgb(&var(&vars, "text"));
    assert!(
        accents::relative_luminance(page) < 0.5,
        "the fallback page is dark: {page:?}"
    );
    let ratio = accents::contrast(text, page);
    assert!(
        ratio >= 4.5,
        "fallback text on the fallback page clears 4.5:1, got {ratio:.2}"
    );
}

// Verifies: gh #404 slice 1 - a pinned page decides the ink, not the theme's
// name. A dark theme that pins a white page must not export white text on it.
#[test]
fn a_pinned_page_takes_its_ink_from_its_own_luminance() {
    let mut theme = Theme::colored();
    theme.export = ExportOverrides {
        page_bg: Some(Color::Rgb(0xff, 0xff, 0xff)),
        ..ExportOverrides::default()
    };
    let vars = css_vars(&theme);
    assert_eq!(var(&vars, "pageBg"), "#ffffff");
    let text = rgb(&var(&vars, "text"));
    let ratio = accents::contrast(text, rgb("#ffffff"));
    assert!(
        ratio >= 4.5,
        "the pinned page's ink is readable on it, got {ratio:.2}"
    );
}

// Verifies: gh #404 slice 1 - every variable the stylesheet reads is present,
// in the documented order, and every value is a `#rrggbb` a browser accepts.
#[test]
fn every_role_the_page_prints_with_is_a_variable() {
    let vars = css_vars(&Theme::colored());
    let names: Vec<&str> = vars.iter().map(|(name, _)| name.as_str()).collect();
    assert_eq!(
        names,
        vec![
            "pageBg",
            "cardBg",
            "infoBg",
            "text",
            "muted",
            "accent",
            "border",
            "userBg",
            "userText",
            "toolBg",
            "toolOkBg",
            "toolErrBg",
            "toolOkInk",
            "toolErrInk",
        ],
        "the page's variable vocabulary is fixed"
    );
    for (name, value) in &vars {
        assert!(
            value.len() == 7 && value.starts_with('#'),
            "--{name} is a #rrggbb colour, got {value}"
        );
        rgb(value); // panics on a malformed pair, which is the assertion
    }
}

// Verifies: gh #404 slice 1 - a theme file may pin the three page surfaces (pi's
// `export` section), and the pin reaches the page through `theme::load`.
#[test]
fn a_theme_file_may_pin_the_page_surfaces() {
    let text = "[colors]\nuserMessageBg = \"#343541\"\n[export]\npageBg = \"#000080\"\ncardBg = \"#101010\"\n";
    let overrides = ExportOverrides::parse(text).expect("the export table parses");
    assert_eq!(overrides.page_bg, Some(Color::Rgb(0, 0, 0x80)));
    assert_eq!(overrides.card_bg, Some(Color::Rgb(0x10, 0x10, 0x10)));
    assert_eq!(overrides.info_bg, None, "an absent key derives");

    let root = lca_testkit::scratch_path("lca-export-theme-pin");
    let dir = root.join("themes");
    std::fs::create_dir_all(&dir).expect("mkdir");
    std::fs::write(dir.join("pinned.toml"), text).expect("write theme");
    let (theme, notice) = crate::theme::parse::load("pinned", Some(ColorScheme::Dark), &dir);
    assert!(
        notice.unwrap_or_default().contains("role(s) applied"),
        "the file loaded"
    );
    let vars = css_vars(&theme);
    assert_eq!(var(&vars, "pageBg"), "#000080");
    assert_eq!(var(&vars, "cardBg"), "#101010");
}

// Verifies: gh #404 slice 1 - the two ways an `[export]` table can be wrong are
// refused by name rather than silently ignored, and `""` (the vocabulary's
// terminal default) means "derive" because a page has no terminal.
#[test]
fn a_malformed_export_table_is_refused_by_name() {
    let junk = ExportOverrides::parse("[export]\npageBg = \"not a colour\"\n")
        .expect_err("a malformed colour is an error");
    assert!(junk.to_string().contains("pageBg"), "{junk}");
    assert!(junk.to_string().contains("invalid color"), "{junk}");
    let number =
        ExportOverrides::parse("[export]\ninfoBg = 5\n").expect_err("a non-string is an error");
    assert!(number.to_string().contains("not a string"), "{number}");
    let empty = ExportOverrides::parse("[export]\npageBg = \"\"\n").expect("empty parses");
    assert_eq!(
        empty.page_bg, None,
        "the terminal default cannot be pinned in a page"
    );
    assert!(
        ExportOverrides::parse("[colors]\naccent = \"#fff\"\n")
            .expect("no export table is not an error")
            .page_bg
            .is_none()
    );
}
