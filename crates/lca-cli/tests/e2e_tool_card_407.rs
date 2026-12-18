//! Gh #407 §4.4 on a real terminal: the conformance guest's `tool-renderer`
//! export draws its tool's card in the transcript, `/export html` carries the
//! overridden card, and a broken renderer falls back to the generic card with
//! one notice naming the tool.
//!
//! The chain is the shipped one: mock provider → turn → WASM guest tool →
//! host pull of `render(card)` → the session's `ToolCardRenderer` → the TUI
//! pane and the HTML export. The unit rows beside the seam pin the row shapes;
//! this row is the real-pane receipt.
//!
//! Verifies: gh #407 §4.4, FR-UI-2, FR-EXT-3, FR-EXT-9.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code: a panic here is a failed assertion.
mod common;

#[cfg(unix)]
use common::*;

// Verifies: gh #407 §4.4 - a guest renders its tool's card on a real pane,
// the export carries the override rows, and a refusing renderer degrades only
// its own card to the generic one (notice names the tool once).
#[cfg(unix)]
#[test]
fn a_guest_tool_card_renders_then_its_broken_renderer_falls_back_on_a_real_terminal() {
    if !tmux_available() {
        eprintln!("skip: tmux is not installed (real-terminal tests are Unix-only)");
        return;
    }
    let runtime = rt();
    let mock = runtime.block_on(start_mock(vec![
        // Turn 1: the override renders normally.
        Reply::Sse(sse_tool_call("conformance", r#"{"mode":"ok"}"#)),
        Reply::Sse(sse_text("first reply")),
        // Turn 2: the same tool, but the renderer refuses this card.
        Reply::Sse(sse_tool_call(
            "conformance",
            r#"{"mode":"ok","card":"refuse"}"#,
        )),
        Reply::Sse(sse_text("second reply")),
    ]));
    let sandbox = sandbox("tui-tool-card-407");
    sandbox.approve_loopback_net(serde_json::json!({}));
    sandbox.install_component(
        "conformance",
        include_str!("../../../extensions/conformance/extension.toml"),
        include_bytes!("../../../extensions/conformance/fixtures/tool-world.wasm"),
    );

    let session = Tmux::new("tool-card-407");
    session.spawn(&sandbox, Some(&mock), true, &[], &[]);
    session.wait_for(
        "openai-compatible/test-model",
        std::time::Duration::from_secs(60),
    );
    session.wait_for_input_ready(std::time::Duration::from_secs(30));

    // Turn 1: the guest's rows reach the pane through the real renderer.
    session.send(&["run the probe", "Enter"]);
    // Wait for the settled card, not the first `[partial, collapsed]` frame:
    // the streaming card paints before the result arrives, and on a slow runner
    // the partial frame is the one `wait_for("conformance card")` catches.
    let pane = session.wait_for(
        "conformance card [settled, collapsed]",
        std::time::Duration::from_secs(60),
    );
    assert!(
        pane.contains("conformance card [settled, collapsed]"),
        "the guest's card is drawn in the transcript:\n{pane}"
    );
    assert!(
        pane.contains("tool: conformance"),
        "the key/value row is laid out by the host:\n{pane}"
    );
    let pane = session.wait_settled_for("done • conformance", std::time::Duration::from_secs(60));
    assert!(
        !pane.contains("> conformance"),
        "the override replaced the generic header:\n{pane}"
    );

    // `/export html` snapshots and writes the overridden card, not just the
    // generic one.
    session.send(&["/export html", "Enter"]);
    let html = wait_for_export_html(&sandbox.state_dir(), std::time::Duration::from_secs(60));
    assert!(
        html.contains("conformance card [settled, collapsed]"),
        "the exported page carries the override rows the reader saw"
    );
    let pane = session.wait_until_painted(std::time::Duration::from_secs(30));
    assert!(
        pane.contains("exported"),
        "the export notice landed:\n{pane}"
    );

    // Turn 2: the renderer refuses; the generic card is back and the notice
    // names the tool once.
    session.send(&["break the card", "Enter"]);
    let pane = session.wait_for(
        "showing the generic card",
        std::time::Duration::from_secs(60),
    );
    assert!(
        pane.contains("renderer for `conformance` failed"),
        "the notice names the extension and the tool:\n{pane}"
    );
    assert!(
        pane.contains("> conformance"),
        "the generic card is back for the broken renderer:\n{pane}"
    );
    assert_eq!(
        pane.matches("renderer for `conformance` failed").count(),
        1,
        "the notice appears once on the pane:\n{pane}"
    );
    session.wait_for("second reply", std::time::Duration::from_secs(60));

    session.send(&["/exit", "Enter"]);
    wait_for_session_end(&sandbox.state_dir(), std::time::Duration::from_secs(30));
}

/// Wait for the interface's `/export html` to write `export.html` beside the
/// session log and read it.
#[cfg(unix)]
fn wait_for_export_html(state: &std::path::Path, timeout: std::time::Duration) -> String {
    let deadline = std::time::Instant::now() + timeout;
    loop {
        if let Some(log) = find_session_log(state) {
            let html = log.parent().map(|dir| dir.join("export.html"));
            if let Some(html) = html
                && let Ok(text) = std::fs::read_to_string(&html)
            {
                return text;
            }
        }
        assert!(
            std::time::Instant::now() < deadline,
            "no export.html under {}",
            state.display()
        );
        std::thread::sleep(std::time::Duration::from_millis(150));
    }
}
