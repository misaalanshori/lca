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
