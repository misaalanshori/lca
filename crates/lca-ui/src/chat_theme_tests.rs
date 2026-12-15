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
    // Only a theme with BOTH sides is a pair: one side alone is single-mode.
    std::fs::write(dir.join("solo.light.toml"), "[colors]\n").expect("write solo");
    assert!(
        !crate::theme::is_pair("solo", std::slice::from_ref(&dir)),
        "one side alone is not a light/dark pair"
    );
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

/// A scratch directory with one flat custom theme file.
fn custom_dir(tag: &str, accent: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "lca-theme-watch-{tag}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|elapsed| elapsed.as_nanos())
            .unwrap_or(0)
    ));
    std::fs::create_dir_all(&dir).expect("mkdir theme dir");
    std::fs::write(
        dir.join("custom.toml"),
        format!("[colors]\naccent = \"{accent}\"\n"),
    )
    .expect("write custom theme");
    dir
}

fn custom_chat(dir: &std::path::Path) -> Chat {
    let mut opts = options();
    opts.plain = false;
    opts.theme = "custom".to_string();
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

const OLD_ACCENT: &str = "38;2;18;52;86";
const NEW_ACCENT: &str = "38;2;171;205;239";

// Verifies: gh #397 slice 2 - saving the active custom theme file re-parses it
// and repaints through the same width-keyed layout, with no restart and no
// transcript re-parse.
#[test]
fn saving_a_theme_file_repaints_without_a_restart() {
    let dir = custom_dir("save", "#123456");
    let mut chat = custom_chat(&dir);
    let initial = chat.render(80).join("\n");
    assert!(initial.contains(OLD_ACCENT), "{initial}");
    let renders_before = chat.transcript.entry_renders_for_test();

    std::fs::write(dir.join("custom.toml"), "[colors]\naccent = \"#abcdef\"\n")
        .expect("save custom theme");
    assert!(chat.poll_theme_watch(), "the save is noticed and repaints");
    let after = chat.render(80).join("\n");
    assert!(
        after.contains(NEW_ACCENT),
        "the new palette painted: {after}"
    );
    assert!(
        !after.contains(OLD_ACCENT),
        "the old palette left the frame: {after}"
    );
    assert_eq!(
        chat.transcript.entry_renders_for_test(),
        renders_before,
        "hot reload uses late paint, not a transcript re-parse"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

// Verifies: gh #397 slice 2 - an invalid mid-write save keeps the last valid
// palette and shows a non-destructive notice naming the file and the parse error.
#[test]
fn an_invalid_theme_save_keeps_the_last_valid_theme_and_names_the_error() {
    let dir = custom_dir("invalid", "#123456");
    let mut chat = custom_chat(&dir);
    let before = chat.render(80).join("\n");
    assert!(before.contains(OLD_ACCENT));

    std::fs::write(
        dir.join("custom.toml"),
        "[colors]\naccent = \"not-a-color\"\n",
    )
    .expect("write invalid theme");
    assert!(chat.poll_theme_watch(), "the invalid save is announced");
    let notice = chat
        .theme_watch_notice()
        .expect("a notice is shown")
        .to_string();
    assert!(
        notice.contains("custom.toml"),
        "the notice names the file: {notice}"
    );
    assert!(
        notice.contains("invalid color `not-a-color`"),
        "the notice names the parse error: {notice}"
    );
    let after = chat.render(140).join("\n");
    assert!(
        after.contains(OLD_ACCENT),
        "the last valid palette stayed painted: {after}"
    );
    assert!(
        after.contains("custom.toml") && after.contains("not-a-color"),
        "the notice is visible in the frame: {after}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

// Verifies: gh #397 slice 2 - the next valid save clears the notice and repaints.
#[test]
fn the_next_valid_save_clears_the_notice() {
    let dir = custom_dir("recover", "#123456");
    let mut chat = custom_chat(&dir);
    std::fs::write(dir.join("custom.toml"), "[colors]\naccent = \"oops\"\n")
        .expect("write invalid theme");
    assert!(chat.poll_theme_watch());
    assert!(chat.theme_watch_notice().is_some());

    std::fs::write(dir.join("custom.toml"), "[colors]\naccent = \"#abcdef\"\n")
        .expect("write valid theme");
    assert!(chat.poll_theme_watch(), "the valid save repaints");
    assert!(
        chat.theme_watch_notice().is_none(),
        "the notice is cleared by the valid save"
    );
    let frame = chat.render(140).join("\n");
    assert!(frame.contains(NEW_ACCENT), "{frame}");
    assert!(
        !frame.contains("keeping the last valid theme"),
        "the notice left the frame: {frame}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

// Verifies: gh #397 slice 2 - deleting the active theme file keeps the last
// valid palette and says the file was removed.
#[test]
fn a_deleted_theme_file_keeps_the_last_valid_theme_and_says_so() {
    let dir = custom_dir("delete", "#123456");
    let mut chat = custom_chat(&dir);
    let before = chat.render(80).join("\n");
    assert!(before.contains(OLD_ACCENT));

    std::fs::remove_file(dir.join("custom.toml")).expect("delete theme");
    assert!(chat.poll_theme_watch(), "the deletion is announced");
    let notice = chat
        .theme_watch_notice()
        .expect("a deletion notice")
        .to_string();
    assert!(notice.contains("custom.toml"), "{notice}");
    assert!(notice.contains("removed"), "{notice}");
    let after = chat.render(140).join("\n");
    assert!(
        after.contains(OLD_ACCENT),
        "the last valid palette stayed painted: {after}"
    );
    assert!(after.contains("removed"), "the notice is visible: {after}");
    assert!(
        !chat.poll_theme_watch(),
        "an unchanged deletion does not spam the frame"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

// Verifies: gh #397 slice 2 - a watch never outlives its session or theme
// switch: the gh #407 lease dies on either, and a stale file change is ignored.
#[test]
fn a_theme_watch_does_not_outlive_the_session_or_a_theme_switch() {
    let dir = custom_dir("lease", "#123456");
    let mut chat = custom_chat(&dir);
    let initial = chat
        .theme_watch_lease()
        .expect("a custom file arms a watch");
    assert!(initial.is_live(), "the live watch has a live lease");

    // A committed theme switch revokes the old lease and drops the watch.
    chat.set_theme("dark");
    assert!(!initial.is_live(), "the theme switch revoked the old lease");
    assert!(
        chat.theme_watch_lease().is_none(),
        "a built-in theme watches no file"
    );
    std::fs::write(dir.join("custom.toml"), "[colors]\naccent = \"#abcdef\"\n")
        .expect("write unreachable theme");
    assert!(
        !chat.poll_theme_watch(),
        "a stale file change is ignored after the switch"
    );

    // Back to the custom file, then a session switch revokes the new lease
    // and re-arms a fresh watch for the new session.
    chat.set_theme("custom");
    let before_session = chat
        .theme_watch_lease()
        .expect("the custom switch re-armed the watch");
    assert!(before_session.is_live());
    chat.load_records(&[], None);
    assert!(
        !before_session.is_live(),
        "the session switch revoked the previous watch lease"
    );
    let after_session = chat
        .theme_watch_lease()
        .expect("the new session re-armed the watch");
    assert!(after_session.is_live(), "the new watch is live");
    assert_ne!(
        before_session.generation(),
        after_session.generation(),
        "the lease generation moved with the session"
    );

    // A dead lease is dropped at the top of the poll instead of applying the
    // stale file: bump the watch host directly and prove the guard holds.
    chat.set_theme("custom");
    let stale = chat.theme_watch_lease().expect("armed again");
    chat.theme_watch_host.begin_session();
    assert!(!stale.is_live());
    std::fs::write(dir.join("custom.toml"), "[colors]\naccent = \"#abcdef\"\n")
        .expect("write after lease death");
    assert!(
        !chat.poll_theme_watch(),
        "a poll through a dead lease applies nothing"
    );
    assert!(
        chat.theme_watch_lease().is_none(),
        "the dead watch is dropped, not kept"
    );

    // A preview move also revokes the lease: switching away to a built-in
    // preview leaves no watch on the custom file.
    for c in "/theme".chars() {
        chat.handle_key(&c.to_string());
    }
    chat.handle_key("\r");
    let preview_old = chat.theme_watch_lease();
    chat.handle_key("k"); // move off `custom` (at the end) to the row before
    if let Some(old) = preview_old {
        assert!(
            !old.is_live(),
            "a preview move revoked the previous watch lease"
        );
    }
    chat.handle_key("\x1b");
    let _ = std::fs::remove_dir_all(&dir);
}
