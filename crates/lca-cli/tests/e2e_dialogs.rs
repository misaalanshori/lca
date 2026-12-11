//! Host-rendered dialog flows on a real terminal (gh #124, gh #172):
//! a tool's `ui.confirm` opens the host's own modal mid-turn and the
//! answer reaches the turn.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code: a panic here is a failed assertion.
mod common;

#[cfg(unix)]
use common::*;

// Verifies: gh #124 on a real pane - a tool's `ui.confirm` opens the
// host's own modal mid-turn, `y` answers yes, and the verdict reaches
// the transcript as the tool result.
#[cfg(unix)]
#[test]
fn a_tool_dialog_confirms_on_a_real_terminal() {
    if !tmux_available() {
        eprintln!("skip: tmux is not installed (real-terminal tests are Unix-only)");
        return;
    }
    let runtime = rt();
    let mock = runtime.block_on(start_mock(vec![
        Reply::Sse(sse_tool_call("conformance", r#"{"mode":"ask-confirm"}"#)),
        Reply::Sse(sse_text_with_usage("all done", 20, 0)),
    ]));
    let sandbox = sandbox("tui-dialog");
    sandbox.approve_loopback_net(serde_json::json!({}));
    sandbox.install_component(
        "conformance",
        include_str!("../../../extensions/conformance/extension.toml"),
        include_bytes!("../../../extensions/conformance/fixtures/tool-world.wasm"),
    );

    let session = Tmux::new("dialog");
    session.spawn(&sandbox, Some(&mock), true, &[], &[]);
    // Wall-clock margin (gh #172 cycle: debug WASM compiles stack up
    // when heavy tmux tests share few cores).
    session.wait_for(
        "openai-compatible/test-model",
        std::time::Duration::from_secs(30),
    );

    // The turn asks its question through the host's chrome.
    session.send(&["ask the question", "Enter"]);
    session.wait_for("proceed?", std::time::Duration::from_secs(25));

    // Answering yes lets the turn run past the question to its reply
    // (the verdict travels to the model, not the screen: `all done`
    // only renders when the tool answered).
    session.send(&["y"]);
    session.wait_for("all done", std::time::Duration::from_secs(25));

    session.send(&["/exit", "Enter"]);
    wait_for_session_end(&sandbox.state_dir(), std::time::Duration::from_secs(15));
}

// Verifies: gh #407 §4.4 on a real pane - **the cancel chord aborts a host
// dialog.** The extension asked a `select` mid-turn; `Ctrl+C` is the chord whose
// whole meaning is "stop", so the guest is answered its dismissed value (the same
// one `Escape` gives, never a hang), the question leaves the screen, and the turn
// it belonged to is cancelled. Every other key would have stayed the dialog's.
#[cfg(unix)]
#[test]
fn the_cancel_chord_aborts_a_tool_dialog_on_a_real_terminal() {
    if !tmux_available() {
        eprintln!("skip: tmux is not installed (real-terminal tests are Unix-only)");
        return;
    }
    let runtime = rt();
    let mock = runtime.block_on(start_mock(vec![
        Reply::Sse(sse_tool_call("conformance", r#"{"mode":"ask-select"}"#)),
        Reply::Sse(sse_text_with_usage("all done", 20, 0)),
    ]));
    let sandbox = sandbox("tui-dialog-abort");
    sandbox.approve_loopback_net(serde_json::json!({}));
    sandbox.install_component(
        "conformance",
        include_str!("../../../extensions/conformance/extension.toml"),
        include_bytes!("../../../extensions/conformance/fixtures/tool-world.wasm"),
    );

    let session = Tmux::new("dialog-abort");
    session.spawn(&sandbox, Some(&mock), true, &[], &[]);
    session.wait_for(
        "openai-compatible/test-model",
        std::time::Duration::from_secs(30),
    );

    session.send(&["ask the question", "Enter"]);
    session.wait_for("Pick one", std::time::Duration::from_secs(25));

    session.send(&["C-c"]);
    // The question leaves the screen and the turn it belonged to stops. The
    // *guest* half - that the worker received `Select(None)` rather than a
    // dropped channel - is the unit row's (`a_cancelled_turn_aborts_a_host_dialog_too`);
    // an aborted turn discards the tool result before it lands on a card, so the
    // pane cannot carry it and asserting it here would pin the harness instead.
    let pane = session.wait_for("cancelled", std::time::Duration::from_secs(20));
    assert!(
        !pane.contains("Pick one"),
        "the question is gone with the abort:\n{pane}"
    );

    session.send(&["/exit", "Enter"]);
    wait_for_session_end(&sandbox.state_dir(), std::time::Duration::from_secs(15));
}
