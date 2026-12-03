//! Gh #635: **`SIGHUP` (or `/exit`) with a permission modal open must exit.**
//!
//! The shipped teardown cancelled the turn and joined the worker *before*
//! answering the modal. The worker was blocked in `UiPrompt::ask`'s `recv()`,
//! whose only sender lived on the main stack - inside the join. So a terminal
//! that went away while a prompt was up wedged the process forever: no exit code,
//! no `session-end` record, a pane that never closes.
//!
//! This row drives it on a real pty: a scripted tool call that needs approval,
//! the modal on screen, then `SIGHUP` to the process. It must exit within the
//! budget, write its `session-end`, and leave a `permission` record whose
//! decision is `denied` - the refusal is evidence, not a silent drop.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code: a panic here is a failed assertion.
mod common;

#[cfg(unix)]
use common::*;

/// How long the process gets to exit after the hangup. The failure this row
/// exists for never exits at all, so a slow exit still passes and this only
/// bounds the hang.
#[cfg(unix)]
const EXIT_WITHIN: std::time::Duration = std::time::Duration::from_secs(20);

// Verifies: gh #635 - a `SIGHUP` with a permission modal open exits, and the
// refusal the teardown answered is in the session log.
#[cfg(unix)]
#[test]
fn a_sighup_with_a_permission_modal_open_exits() {
    if !tmux_available() {
        eprintln!("skip: tmux is not installed (real-terminal tests are Unix-only)");
        return;
    }
    let runtime = rt();
    // Review-class: outside the workspace, so `ask` mode raises the modal.
    let mock = runtime.block_on(start_mock(vec![Reply::Sse(sse_tool_call(
        "shell",
        r#"{"command":"cat /etc/hostname"}"#,
    ))]));
    let sandbox = sandbox("sighup-modal");
    sandbox.approve_loopback_net(serde_json::json!({}));
    // The modal only exists in `ask` mode (FR-PERM-4's knob), written the way a
    // user writes it.
    std::fs::write(
        sandbox.state_dir().join("config.toml"),
        "[permissions]\nmode = \"ask\"\n",
    )
    .expect("write the user config that opens the modal");

    let session = Tmux::new("sighup-modal");
    session.spawn(&sandbox, Some(&mock), true, &[], &[]);
    session.wait_for(
        "openai-compatible/test-model",
        std::time::Duration::from_secs(45),
    );
    session.wait_for_input_ready(std::time::Duration::from_secs(20));

    session.send(&["run the tool", "Enter"]);
    // The modal is up: the deadlock window is open.
    session.wait_for("Allow this action?", std::time::Duration::from_secs(30));

    // The terminal goes away, the kernel's way.
    let pid = session.pane_pid();
    unsafe {
        libc::kill(pid as i32, libc::SIGHUP);
    }

    // The process exits. A hang shows up here as the full budget elapsing.
    let deadline = std::time::Instant::now() + EXIT_WITHIN;
    let mut alive = true;
    while std::time::Instant::now() < deadline {
        if unsafe { libc::kill(pid as i32, 0) } != 0 {
            alive = false;
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    assert!(
        !alive,
        "a SIGHUP with a permission modal open must exit the process, not hang it"
    );

    // And the teardown's `Denied` reached the log, so the refusal is on record.
    let log = wait_for_session_end(&sandbox.state_dir(), std::time::Duration::from_secs(10));
    assert!(
        log.contains("\"t\":\"permission\""),
        "the answered modal is recorded:\n{log}"
    );
    assert!(
        log.contains("\"decision\":\"denied\""),
        "and its decision is the teardown's refusal:\n{log}"
    );
}
