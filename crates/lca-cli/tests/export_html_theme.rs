//! The exported page's colours and card state, through the seam that ships
//! (gh #404 slice 1).
//!
//! `lca-session` renders the page and `lca-ui` owns the theme vocabulary, so
//! neither crate can prove the two join up. This is the join: a real theme, the
//! real derivation, a real session on disk, and the page that comes out.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code: a panic here is a failed assertion.

use lca_session::SessionStore;
use lca_session::export_html::HtmlView;

/// One session with one tool card, exported through `export_html`.
fn exported(theme: &lca_ui::theme::Theme, expanded: &[&str]) -> String {
    let root = lca_testkit::scratch_path("lca-export-theme-wiring");
    let store = SessionStore::new(root.join("data"));
    let project = root.join("project");
    std::fs::create_dir_all(&project).expect("mkdir");
    let session = store.create_session(&project, "shot").expect("session");
    for record in [
        lca_protocol::Record::User {
            v: 1,
            ts: 1,
            id: "u1".to_string(),
            parent: None,
            content: "run the tests".to_string(),
            attachments: Vec::new(),
            queue: None,
        },
        lca_protocol::Record::ToolCall {
            v: 1,
            ts: 2,
            id: "t1".to_string(),
            parent: None,
            call_id: "c-1".to_string(),
            name: "shell".to_string(),
            arguments: "{\"command\":\"cargo test\"}".to_string(),
            source: lca_protocol::ToolSource::Builtin,
        },
        lca_protocol::Record::ToolResult {
            v: 1,
            ts: 3,
            id: "r1".to_string(),
            parent: None,
            call_id: "c-1".to_string(),
            status: lca_protocol::ToolResultStatus::Ok,
            content: Some("42 passed".to_string()),
            attachment: None,
            truncated: false,
            duration_ms: Some(900),
            exit_code: Some(0),
            nested: Vec::new(),
            full_output_path: None,
            images: Vec::new(),
        },
    ] {
        store.append(&session, record).expect("append");
    }
    let view = HtmlView {
        theme_vars: lca_ui::theme::css_vars(theme),
        expanded: expanded.iter().map(|id| (*id).to_string()).collect(),
        ..HtmlView::default()
    };
    let path = store
        .export_html(&session, lca_session::ExportOptions { audit: false }, &view)
        .expect("export");
    std::fs::read_to_string(path).expect("read the page")
}

/// One custom property's value, read back out of the page's `:root` block.
fn var(html: &str, name: &str) -> String {
    let key = format!("--{name}:");
    html.split(&key)
        .nth(1)
        .and_then(|rest| rest.split(';').next())
        .map(str::to_string)
        .unwrap_or_else(|| panic!("the page defines {key}"))
}

/// WCAG relative luminance, for the readability assertion below.
fn luminance(hex: &str) -> f64 {
    let hex = hex.strip_prefix('#').expect("a hex colour");
    let channel = |at: usize| {
        let value = u8::from_str_radix(hex.get(at..at + 2).expect("two digits"), 16).expect("hex")
            as f64
            / 255.0;
        if value <= 0.039_28 {
            value / 12.92
        } else {
            ((value + 0.055) / 1.055).powf(2.4)
        }
    };
    0.2126 * channel(0) + 0.7152 * channel(2) + 0.0722 * channel(4)
}

/// The contrast ratio between two `#rrggbb` values.
fn contrast(a: &str, b: &str) -> f64 {
    let (l1, l2) = (luminance(a), luminance(b));
    let (lighter, darker) = if l1 > l2 { (l1, l2) } else { (l2, l1) };
    (lighter + 0.05) / (darker + 0.05)
}

// Verifies: gh #404 slice 1 - the page carries the theme's colours as CSS custom
// properties and opens the cards the reader had open, so an export of a dark
// session is a dark page (the defect was a hardcoded light stylesheet).
#[test]
fn an_exported_page_carries_the_themes_colours_as_variables() {
    let theme = lca_ui::theme::Theme::colored();
    let html = exported(&theme, &["c-1"]);
    // The dark palette's `#343541` band, by pi's derivation.
    assert_eq!(var(&html, "pageBg"), "#24252e");
    assert_eq!(var(&html, "cardBg"), "#2c2d37");
    assert_eq!(var(&html, "text"), "#d4d4d4");
    assert!(
        html.contains("class=\"message message-tool tool-ok\" data-role=\"tool\" open>"),
        "the card the reader had open is exported open"
    );
    // The page paints itself from those variables, not from literals.
    assert!(
        html.contains("background:var(--pageBg,#18181e)"),
        "the page's own background reads the variable"
    );
    assert!(
        contrast(&var(&html, "text"), &var(&html, "pageBg")) >= 4.5,
        "the dark theme's ink reads on its own page"
    );
}

// Verifies: gh #404 slice 1 - the brief's readability promise on the artifact:
// a theme that resolved no colour roles still exports a **dark** page whose ink
// is readable on it, so the reader never gets dark text on a white page (or the
// reverse) from a theme that declined to name colours.
// (The luminance rule itself is `lca_ui::theme::export`'s row; this is the page
// it produces.)
#[test]
fn an_exported_page_without_theme_roles_is_still_readable() {
    let theme =
        lca_ui::theme::Theme::system_theme(None, Some(lca_tui::engine::colors::ColorScheme::Dark));
    let html = exported(&theme, &[]);
    let page = var(&html, "pageBg");
    let text = var(&html, "text");
    assert_eq!(page, "#18181e", "pi's dark fallback page");
    assert!(
        luminance(&page) < 0.5,
        "the page is dark, not a white page with dark text"
    );
    assert!(
        contrast(&text, &page) >= 4.5,
        "the fallback ink clears the body-text floor: {text} on {page}"
    );
    assert!(
        html.contains("class=\"message message-tool tool-ok\" data-role=\"tool\">"),
        "with nothing expanded, the card stays collapsed"
    );
}

// Verifies: gh #404 slice 1 - the interface's snapshot is what makes the export
// open the reader's cards: the same session, exported with no `view`, opens
// every card collapsed. Both halves of the page are the caller's choice, never a
// guess.
#[test]
fn a_caller_with_no_view_opens_every_card_collapsed() {
    let theme = lca_ui::theme::Theme::colored();
    let collapsed = exported(&theme, &[]);
    let open = exported(&theme, &["c-1"]);
    assert!(
        collapsed.contains("<details "),
        "the card is a details pair"
    );
    assert!(
        !collapsed.contains("tool-ok\" data-role=\"tool\" open>"),
        "no card is open without a view"
    );
    assert!(
        open.contains("tool-ok\" data-role=\"tool\" open>"),
        "the same card is open with one"
    );
    // Both views are in the page either way: the toggle is a client-side
    // `<details>`, so the state is presentation, not content.
    for html in [&collapsed, &open] {
        assert_eq!(html.matches("view view-collapsed").count(), 1);
        assert_eq!(html.matches("view view-expanded").count(), 1);
    }
}
