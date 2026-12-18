//! Gh #135 slice 1 on a real terminal: the committed `session-control-probe`
//! component is installed in the sandbox, the host's real session-control
//! source is wired to the interface loop, and the probe's slash command drives
//! the live session: `info` reads the real session record, `submit-prompt`
//! starts a turn and its prompt arrives in the transcript, `switch-session`
//! switches sessions through the same path `/resume` uses, and `abort-turn`
//! cancels an in-flight turn.
//!
//! The unit rows pin the host source and the drain (`crates/lca-ui`'s
//! `session_control` rows, `crates/lca-cli`'s source row, and
//! `crates/lca-ext-host/tests/session_control_135.rs`); this is the shipped
//! chain in one pane.
//!
//! Verifies: gh #135 acceptance 1-3, FR-EXT-1.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code: a panic here is a failed assertion.
mod common;

#[cfg(unix)]
use common::*;

#[cfg(unix)]
const PROBE: &str = "/session-control-probe.probe";

#[cfg(unix)]
fn install(sandbox: &Sandbox) {
    sandbox.install_component(
        "session-control-probe",
        include_str!("../../../extensions/session-control-probe/extension.toml"),
        include_bytes!("../../../extensions/session-control-probe/fixtures/component.wasm"),
    );
}

/// The session id on the last `session-info:` line in the pane.
#[cfg(unix)]
fn info_session_id(pane: &str) -> Option<String> {
    let line = pane
        .lines()
        .rev()
        .find(|line| line.contains("session-info:"))?;
    let start = line.find("session-id=")? + "session-id=".len();
    let rest = &line[start..];
    let end = rest
        .find(|ch: char| ch.is_whitespace())
        .unwrap_or(rest.len());
    let id = &rest[..end];
    (!id.is_empty() && id != "none").then(|| id.to_string())
}

// Verifies: gh #135 - on a real pane the granted probe reads the live session
// info, submits a prompt that reaches the transcript and the mock provider,
// switches to a cloned session and back, and aborts an in-flight turn.
#[cfg(unix)]
#[test]
fn the_session_control_probe_drives_the_live_session_in_a_real_pane() {
    if !tmux_available() {
        eprintln!("skip: tmux is not installed (real-terminal rows are Unix-only)");
        return;
    }
    let runtime = rt();
    let mock = runtime.block_on(start_mock(vec![
        // 1. the turn `submit-prompt` starts.
        Reply::Sse(sse_text("session control reply")),
        // 2. the slow turn `abort-turn` cancels before it answers.
        Reply::SseAfter(5_000, sse_text("slow reply should not land")),
    ]));
    let sandbox = sandbox("tui-session-control-135");
    sandbox.approve_loopback_net(serde_json::json!({}));
    install(&sandbox);

    let session = Tmux::new("session-control-135");
    session.spawn(&sandbox, Some(&mock), true, &[], &[]);
    session.wait_for(
        "openai-compatible/test-model",
        std::time::Duration::from_secs(30),
    );
    session.wait_for_input_ready(std::time::Duration::from_secs(20));

    // 1. info: the host's live session record, not an invented one.
    session.send(&[PROBE, " info", "Enter"]);
    let info = session.wait_for("session-info:", std::time::Duration::from_secs(30));
    assert!(
        info.contains("provider=openai-compatible"),
        "info names the active provider: {info:.1200}"
    );
    assert!(
        info.contains("model=test-model"),
        "and the active model: {info:.1200}"
    );
    assert!(
        info.contains("turn-running=false"),
        "no turn is running at rest: {info:.1200}"
    );
    let original = info_session_id(&info).expect("info carries the active session id");

    // 2. submit-prompt: the prompt reaches the turn and the mock answers.
    session.send(&[PROBE, " submit hello from session control", "Enter"]);
    let submitted = session.wait_for("submit-prompt: ok", std::time::Duration::from_secs(20));
    assert!(submitted.contains("submit-prompt: ok"));
    let answered = session.wait_for("session control reply", std::time::Duration::from_secs(45));
    assert!(
        answered.contains("hello from session control"),
        "the submitted prompt arrived in the transcript:\n{answered:.1500}"
    );
    // Let the turn settle (the reply paints before `reap` clears turn_running,
    // and `/clone` refuses to switch while a turn is still marked running).
    std::thread::sleep(std::time::Duration::from_millis(500));

    // 3. switch-session: clone a second session, read its id, switch back to
    // the original through the capability.
    session.send(&["/clone probe-clone", "Enter"]);
    session.wait_for("cloned session as", std::time::Duration::from_secs(20));
    session.send(&[PROBE, " info", "Enter"]);
    let cloned_info = session.wait_for("session-info:", std::time::Duration::from_secs(20));
    let cloned = info_session_id(&cloned_info).expect("the cloned session has an id");
    assert_ne!(cloned, original, "the clone is a different session");

    session.send(&[PROBE, &format!(" switch {original}"), "Enter"]);
    let switched = session.wait_for(
        &format!("switched to session {original}"),
        std::time::Duration::from_secs(20),
    );
    assert!(
        switched.contains(&format!("switched to session {original}")),
        "the switch names the new session:\n{switched:.1500}"
    );
    session.send(&[PROBE, " info", "Enter"]);
    let back = session.wait_for("session-info:", std::time::Duration::from_secs(20));
    assert_eq!(
        info_session_id(&back).as_deref(),
        Some(original.as_str()),
        "info now reports the original session"
    );

    // 4. abort-turn: start a slow turn, wait until its request reached the
    // mock (so the turn is genuinely in flight), then abort it through the
    // capability and see the cancelled turn end.
    session.send(&[PROBE, " submit trigger slow turn", "Enter"]);
    session.wait_for("submit-prompt: ok", std::time::Duration::from_secs(20));
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
    while !mock
        .bodies()
        .iter()
        .any(|body| body.contains("trigger slow turn"))
    {
        assert!(
            std::time::Instant::now() < deadline,
            "the slow turn's request never reached the provider:\n{}",
            session.capture()
        );
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    session.send(&[PROBE, " abort", "Enter"]);
    let aborted = session.wait_for("abort-turn: ok", std::time::Duration::from_secs(20));
    assert!(aborted.contains("abort-turn: ok"));
    let cancelled = session.wait_for("cancelled", std::time::Duration::from_secs(10));
    assert!(
        !cancelled.contains("slow reply should not land"),
        "the aborted turn never delivered its slow reply:\n{cancelled:.1500}"
    );

    session.send(&["/exit", "Enter"]);
    wait_for_pane_end(&session, std::time::Duration::from_secs(15));
}
