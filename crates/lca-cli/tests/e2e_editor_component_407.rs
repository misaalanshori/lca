//! Gh #407 §4.4 on a real terminal: the conformance guest's
//! `editor-component` export draws the composer, the host's autocomplete and
//! paste tiers still work under it, and a broken renderer falls back to the
//! app editor on the next frame (then recovers per call).
//!
//! The chain is the shipped one: installed WASM guest → the interface's live
//! `EditorComponentRenderer` → `Chat::composer_rows` → the real tmux pane.
//!
//! Verifies: gh #407 §4.4, FR-UI-2, FR-EXT-3.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code: a panic here is a failed assertion.
mod common;

#[cfg(unix)]
use common::*;

// Verifies: gh #407 §4.4 - a declared editor override draws the composer on a
// real pane, the host keeps autocomplete (Tab inserts) and the paste tier (a
// 12-line paste chips and expands on submit), and a refusing/invalid guest
// falls back to the app editor without disabling the override.
#[cfg(unix)]
#[test]
fn an_editor_override_draws_the_composer_and_a_broken_one_falls_back_on_a_real_terminal() {
    if !tmux_available() {
        eprintln!("skip: tmux is not installed (real-terminal tests are Unix-only)");
        return;
    }
    let runtime = rt();
    let mock = runtime.block_on(start_mock(vec![Reply::Sse(sse_text("override reply"))]));
    let sandbox = sandbox("tui-editor-component-407");
    sandbox.approve_loopback_net(serde_json::json!({}));
    sandbox.install_component(
        "conformance",
        include_str!("../../../extensions/conformance/extension.toml"),
        include_bytes!("../../../extensions/conformance/fixtures/tool-world.wasm"),
    );

    let session = Tmux::new("editor-component-407");
    session.spawn(&sandbox, Some(&mock), true, &[], &[]);
    session.wait_for(
        "openai-compatible/test-model",
        std::time::Duration::from_secs(60),
    );
    session.wait_for_input_ready(std::time::Duration::from_secs(30));

    // 1. The declared override draws the composer rows in the host's frame.
    session.paste_text("hello editor");
    let pane = session.wait_for("draft: hello editor", std::time::Duration::from_secs(60));
    assert!(
        pane.contains("override composer [focused]"),
        "the override drew the composer rows:\n{pane}"
    );

    // 2. The host's autocomplete still opens above the override rows and Tab
    //    inserts the completion into the host editor (which the override then
    //    displays on the next pull).
    session.send(&["C-u"]);
    session.paste_text("/mo");
    let pane = session.wait_for("draft: /mo", std::time::Duration::from_secs(30));
    assert!(
        pane.contains("/model"),
        "the host's autocomplete popup is still above the override:\n{pane}"
    );
    session.send(&["Tab"]);
    let pane = session.wait_for("draft: /model", std::time::Duration::from_secs(30));
    assert!(
        !pane.contains("Composer unavailable"),
        "the override did not interfere with the popup:\n{pane}"
    );

    // 3. The paste tier still chips a large bracketed paste, and Enter still
    //    submits its expanded bytes (the transcript carries the last line).
    session.send(&["C-u"]);
    let big: String = (0..12)
        .map(|i| format!("paste-line-{i}"))
        .collect::<Vec<_>>()
        .join("\n");
    session.paste_text(&big);
    let pane = session.wait_for(
        "draft: [paste #1 +12 lines]",
        std::time::Duration::from_secs(30),
    );
    assert!(
        !pane.contains("paste-line-0"),
        "the chip hides the payload until submit:\n{pane}"
    );
    assert_eq!(
        pane.matches("draft:").count(),
        1,
        "exactly one draft row, no stale row left by a shrink repaint:\n{pane}"
    );
    session.send(&["Enter"]);
    session.wait_for("override reply", std::time::Duration::from_secs(60));
    let history = session.capture_with_history();
    assert!(
        history.contains("paste-line-11"),
        "the expanded paste reached the transcript after submit:\n{history}"
    );

    // 4. A refusing guest falls back to the app editor for that frame; the
    //    app editor's own rows carry the draft and the guest row is gone.
    session.paste_text("editor-refuse");
    let pane = session.wait_for("editor-refuse", std::time::Duration::from_secs(30));
    assert!(
        !pane.contains("override composer"),
        "the refusal fell back to the app editor:\n{pane}"
    );
    session.send(&["C-u"]);

    // 5. An invalid arena takes the same fallback.
    session.paste_text("editor-bad-tree");
    let pane = session.wait_for("editor-bad-tree", std::time::Duration::from_secs(30));
    assert!(
        !pane.contains("override composer"),
        "the invalid arena fell back to the app editor:\n{pane}"
    );
    session.send(&["C-u"]);

    // 6. Per-call fallback: the next good frame overrides again.
    session.paste_text("hello again");
    let pane = session.wait_for("draft: hello again", std::time::Duration::from_secs(30));
    assert!(
        pane.contains("override composer [focused]"),
        "the override recovered after the broken frames:\n{pane}"
    );
    assert_eq!(
        pane.matches("draft:").count(),
        1,
        "the recovered frame has one draft row, not a stale row above it:\n{pane}"
    );

    session.send(&["C-u"]);
    session.send(&["/exit", "Enter"]);
    wait_for_pane_end(&session, std::time::Duration::from_secs(15));
}
