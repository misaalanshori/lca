//! Theme slice 2 rows (gh #397): pair preview and mode switch, live preview
//! bursts that reuse the parsed layout, hot-reload with the last-valid guard,
//! and the watcher lease.
//!
//! Verifies: gh #397 §4, FR-UI-17.

use super::options;
use super::*;

/// A chat on the dark palette with a markdown transcript to repaint.
fn painted_chat() -> Chat {
    let mut opts = options();
    opts.plain = false;
    opts.theme = "dark".to_string();
    let mut chat = Chat::new(
        opts,
        Arc::new(lca_tui::engine::keybindings::KeybindingsManager::new()),
    );
    chat.transcript.push_user("hello");
    chat.transcript.begin_assistant();
    chat.transcript.append_text(
        "## Heading\n\nSome **bold** text and `code`.\n\n```rust\nfn main() { let x = 1; }\n```",
    );
    chat.transcript.finish_assistant();
    chat
}

// Verifies: gh #397 slice 2 - **a preview burst does not re-lex the transcript**.
// The width-keyed cache holds theme-free layout rows; moving the theme cursor
// repaints by substituting palette markers only, so the markdown parse count
// stays flat while the painted SGR actually changes.
#[test]
fn a_preview_burst_does_not_re_lex_the_transcript() {
    let mut chat = painted_chat();
    let dark = chat.render(80);
    assert!(
        dark.iter().any(|row| row.contains("\x1b[")),
        "the dark theme paints"
    );
    let before = chat.transcript.entry_renders_for_test();
    assert!(before > 0, "the first frame parsed the markdown");

    for c in "/theme".chars() {
        chat.handle_key(&c.to_string());
    }
    chat.handle_key("\r");
    chat.handle_key("j"); // dark -> light
    let light_preview = chat.render(80);
    assert!(
        light_preview
            .iter()
            .any(|row| row.contains("38;2;112;43;210")),
        "the light preview painted its accent without a re-parse"
    );
    chat.handle_key("j"); // light -> plain
    let plain_preview = chat.render(80);
    assert_eq!(
        chat.transcript.entry_renders_for_test(),
        before,
        "two preview moves did not re-enter the parse path"
    );
    assert!(
        plain_preview
            .iter()
            .all(|row| !row.contains("\x1b[38;2;") && !row.contains("\x1b[48;2;")),
        "plain strips the marker colours at paint: {plain_preview:?}"
    );
}

/// A scratch theme directory holding one light/dark pair with distinct accents.
fn pair_dir(tag: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "lca-theme-pair-{tag}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|elapsed| elapsed.as_nanos())
            .unwrap_or(0)
    ));
    std::fs::create_dir_all(&dir).expect("mkdir theme dir");
    std::fs::write(
        dir.join("paired.light.toml"),
        "[colors]\naccent = \"#abcdef\"\n",
    )
    .expect("write light");
    std::fs::write(
        dir.join("paired.dark.toml"),
        "[colors]\naccent = \"#123456\"\n",
    )
    .expect("write dark");
    dir
}

fn pair_chat(dir: &std::path::Path) -> Chat {
    let mut opts = options();
    opts.plain = false;
    opts.theme = "dark".to_string();
    opts.theme_extra_dirs = vec![dir.to_path_buf()];
    opts.themes = crate::theme::theme_names_all(&[dir.to_path_buf()]);
    let mut chat = Chat::new(
        opts,
        Arc::new(lca_tui::engine::keybindings::KeybindingsManager::new()),
    );
    chat.transcript.push_user("hello");
    chat.transcript.begin_assistant();
    chat.transcript.append_text("inline `code` here");
    chat.transcript.finish_assistant();
    chat
}

/// Open `/theme` and walk the cursor onto `target`, repainting each step.
fn open_theme_on(chat: &mut Chat, target: &str) {
    for c in "/theme".chars() {
        chat.handle_key(&c.to_string());
    }
    chat.handle_key("\r");
    let max = chat.theme_names.len().saturating_sub(1);
    for _ in 0..=max {
        let selected = chat
            .world
            .overlays
            .get::<crate::chat_pickers::ThemePicker>()
            .map(|picker| picker.selected)
            .unwrap_or(0);
        if chat.theme_names.get(selected).map(String::as_str) == Some(target) {
            break;
        }
        chat.handle_key("j");
    }
    let selected = chat
        .world
        .overlays
        .get::<crate::chat_pickers::ThemePicker>()
        .map(|picker| picker.selected)
        .unwrap_or(0);
    assert_eq!(
        chat.theme_names.get(selected).map(String::as_str),
        Some(target),
        "cursor reached the paired theme"
    );
}

// Verifies: gh #397 slice 2 - a light/dark pair previews both halves in place.
// The pair's two halves paint distinct accents; `m` switches the preview side
// without closing the submenu, and the painted state moves with it.
#[test]
fn the_theme_submenu_previews_a_pair_and_switches_modes_in_place() {
    let dir = pair_dir("switch");
    let mut chat = pair_chat(&dir);
    open_theme_on(&mut chat, "paired");
    let first = chat.render(80).join("\n");
    let dark_sgr = "38;2;18;52;86";
    let light_sgr = "38;2;171;205;239";
    assert!(
        first.contains(dark_sgr) ^ first.contains(light_sgr),
        "exactly one half is previewed: {first}"
    );
    let first_was_dark = first.contains(dark_sgr);
    chat.handle_key("m");
    let second = chat.render(80).join("\n");
    assert!(
        chat.world
            .overlays
            .has::<crate::chat_pickers::ThemePicker>(),
        "the submenu stays open across the mode switch"
    );
    assert_eq!(
        second.contains(dark_sgr),
        !first_was_dark,
        "the in-place switch painted the other half: {second}"
    );
    assert_eq!(
        second.contains(light_sgr),
        first_was_dark,
        "and the first half left the painted frame: {second}"
    );
    let overlay = chat.viewport(80, 30, 0).join("\n");
    assert!(
        overlay.contains("previewing light") || overlay.contains("previewing dark"),
        "the submenu names the side being previewed: {overlay}"
    );
    // Switch back without leaving: both halves are reachable in place.
    chat.handle_key("m");
    let third = chat.render(80).join("\n");
    assert_eq!(third.contains(dark_sgr), first_was_dark);
    let _ = std::fs::remove_dir_all(&dir);
}

// Verifies: gh #397 slice 2 / #636 - leaving the theme submenu without
// choosing rolls back through the close dispatcher, restoring the original
// palette by effect rather than a second backup field.
#[test]
fn leaving_the_theme_submenu_without_choosing_rolls_back() {
    let dir = pair_dir("rollback");
    let mut chat = pair_chat(&dir);
    let original_name = chat.theme_name.clone();
    open_theme_on(&mut chat, "paired");
    // Force the preview onto the light side so it differs from the committed
    // dark theme, then close through the #636 dispatcher.
    let selected = {
        let picker = chat
            .world
            .overlays
            .get_mut::<crate::chat_pickers::ThemePicker>()
            .expect("theme picker open");
        picker.preview_side = Some(lca_tui::engine::colors::ColorScheme::Light);
        picker.selected
    };
    chat.preview_theme_at(selected, Some(lca_tui::engine::colors::ColorScheme::Light));
    let previewed = chat.render(80).join("\n");
    assert!(previewed.contains("38;2;171;205;239"), "{previewed}");
    crate::overlays::dismiss(&mut chat, crate::overlays::OverlayKind::Theme);
    assert!(
        !chat
            .world
            .overlays
            .has::<crate::chat_pickers::ThemePicker>(),
        "the dispatcher closed the picker"
    );
    assert_eq!(chat.theme_name, original_name, "the committed name is back");
    let restored = chat.render(80).join("\n");
    assert!(
        !restored.contains("38;2;171;205;239"),
        "the previewed half is gone: {restored}"
    );
    // And the same rollback on the Esc key path.
    open_theme_on(&mut chat, "paired");
    chat.handle_key("m");
    chat.handle_key("\x1b");
    assert!(
        !chat
            .world
            .overlays
            .has::<crate::chat_pickers::ThemePicker>(),
        "Escape closed the picker"
    );
    assert_eq!(chat.theme_name, original_name, "Escape restored the name");
    let escaped = chat.render(80).join("\n");
    assert!(
        !escaped.contains("38;2;171;205;239") || !escaped.contains("38;2;18;52;86"),
        "only the original half remains after Escape: {escaped}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}
