//! Gh #171 slice 6 on a real terminal: the TUI slash path splits one argument
//! string into argv by the documented shell-word rule for an argv-exporting
//! guest, while a pre-change guest still receives the raw argument string.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code: a panic here is a failed assertion.
mod common;

#[cfg(unix)]
use common::*;

#[cfg(unix)]
const PROBE: &str = "/conformance.probe";

#[cfg(unix)]
fn spawn_with_fixture(
    sandbox_name: &str,
    tmux_name: &str,
    fixture: &[u8],
    mock: &Mock,
) -> (Sandbox, Tmux) {
    let sandbox = sandbox(sandbox_name);
    sandbox.approve_loopback_net(serde_json::json!({}));
    sandbox.install_component(
        "conformance",
        include_str!("../../../extensions/conformance/extension.toml"),
        fixture,
    );
    let session = Tmux::new(tmux_name);
    session.spawn(&sandbox, Some(mock), true, &[], &[]);
    session.wait_for(
        "openai-compatible/test-model",
        std::time::Duration::from_secs(30),
    );
    session.wait_for_input_ready(std::time::Duration::from_secs(15));
    (sandbox, session)
}

// Verifies: gh #171 slice 6 - the TUI slash argument string splits with the
// documented POSIX shell-word rule (`shell_words`, the prompt-template
// splitter): quotes group, `""` yields an empty word, whitespace separates;
// a guest without `command-argv` still receives the raw single string with
// its spaces and quotes untouched.
#[cfg(unix)]
#[test]
fn the_tui_slash_path_builds_argv_by_the_documented_rule() {
    if !tmux_available() {
        eprintln!("skip: tmux is not installed (real-terminal rows are Unix-only)");
        return;
    }
    let runtime = rt();
    let mock = runtime.block_on(start_mock(Vec::new()));

    // New guest: the slash line carries quotes and an empty quoted word; the
    // argv export sees four words with the grouping applied.
    let (_sandbox, session) = spawn_with_fixture(
        "tui-command-argv-171f",
        "command-argv-171f",
        include_bytes!("../../../extensions/conformance/fixtures/tool-world.wasm"),
        &mock,
    );
    session.send_literal(&format!("{PROBE} argv \"hello world\" \"\" tail"));
    session.send(&["Enter"]);
    let pane = session.wait_for("argc=4", std::time::Duration::from_secs(30));
    assert!(
        pane.contains("[1]=hello world"),
        "quoted words keep their embedded space:\n{pane}"
    );
    assert!(
        pane.contains("[2]="),
        "an empty quoted word survives:\n{pane}"
    );
    assert!(pane.contains("[3]=tail"), "the order is preserved:\n{pane}");
    drop(session);

    // Old guest (frozen pre-change witness): the same slash path hands `invoke`
    // the raw argument string, so multiple spaces and literal quotes survive.
    let (_old_sandbox, old_session) = spawn_with_fixture(
        "tui-command-argv-old-171f",
        "command-argv-old-171f",
        include_bytes!("../../../tests/data/pre-command-argv/conformance-tool-world.wasm"),
        &mock,
    );
    old_session.send_literal(&format!("{PROBE} echo:hello   \"raw\" world"));
    old_session.send(&["Enter"]);
    let old_pane = old_session.wait_for(
        "echo:hello   \"raw\" world",
        std::time::Duration::from_secs(30),
    );
    assert!(
        old_pane.contains("echo:hello   \"raw\" world"),
        "a non-argv guest gets the raw argument string:\n{old_pane}"
    );
}
