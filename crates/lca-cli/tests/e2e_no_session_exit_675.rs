//! Real-terminal rows for gh #675: a `--no-session` run prints no resume hint
//! on any exit path, keeps its volatile store out of the data home, and deletes
//! the temp root on the way out.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code: a panic here is a failed assertion.
mod common;

#[cfg(unix)]
use common::*;

#[cfg(unix)]
use std::path::Path;

/// Wait until the pane's child has exited but the tombstone (with scrollback)
/// is still there (`remain-on-exit`).
#[cfg(unix)]
fn wait_for_dead_pane(session: &Tmux, timeout: std::time::Duration) {
    let deadline = std::time::Instant::now() + timeout;
    loop {
        let out = std::process::Command::new("tmux")
            .args([
                "-L",
                common::tmux_socket_for_tests(),
                "list-panes",
                "-t",
                &session.name,
                "-F",
                "#{pane_dead}",
            ])
            .output()
            .expect("tmux list-panes");
        if String::from_utf8_lossy(&out.stdout).trim() == "1" {
            return;
        }
        assert!(
            std::time::Instant::now() <= deadline,
            "the interface never exited"
        );
        std::thread::sleep(std::time::Duration::from_millis(150));
    }
}

/// Find the volatile store directories under `tmp` for this run.
#[cfg(unix)]
fn volatile_dirs(tmp: &Path) -> Vec<std::path::PathBuf> {
    let mut found = Vec::new();
    let Ok(entries) = std::fs::read_dir(tmp) else {
        return found;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path
            .file_name()
            .and_then(|name| name.to_str())
            .is_some_and(|name| name.starts_with("lca-no-session-"))
        {
            found.push(path);
        }
    }
    found
}

/// One interactive `--no-session` run with a written turn, then the given exit
/// sequence. Asserts the transcript is really on screen, no resume hint is
/// printed, nothing landed in the data home, and the volatile temp root was
/// removed on exit.
#[cfg(unix)]
fn run_and_exit(tag: &str, exit_keys: &[&str], settle_before_exit: bool) {
    let runtime = rt();
    let mock = runtime.block_on(start_mock(vec![Reply::Sse(sse_text("no-session reply"))]));
    let sandbox = sandbox(tag);
    let tmp = sandbox.root.join("volatile-tmp");
    std::fs::create_dir_all(&tmp).expect("tmp dir");
    let tmp_str = tmp.display().to_string();
    let session = Tmux::new(tag);
    session.spawn(
        &sandbox,
        Some(&mock),
        true,
        &[("TMPDIR", &tmp_str)],
        &["--no-session", "--yolo"],
    );
    session.wait_for("[session in", std::time::Duration::from_secs(30));
    session.remain_on_exit();

    session.paste_text("hi there");
    session.send(&["Enter"]);
    session.wait_for("no-session reply", std::time::Duration::from_secs(45));
    if settle_before_exit {
        session.wait_settled_for("no-session reply", std::time::Duration::from_secs(45));
    }
    assert!(
        !volatile_dirs(&tmp).is_empty(),
        "--no-session really used the volatile temp store"
    );

    for key in exit_keys {
        session.send(&[key]);
        if settle_before_exit {
            std::thread::sleep(std::time::Duration::from_millis(400));
        }
    }
    wait_for_dead_pane(&session, std::time::Duration::from_secs(20));
    let frame = session.capture_with_history();
    assert!(
        frame.contains("no-session reply") || frame.contains("[session in"),
        "the run really painted before exiting:\n{frame}"
    );
    for forbidden in ["resume with:", "lca --resume", "lca --session"] {
        assert!(
            !frame.contains(forbidden),
            "a --no-session exit must print no resume hint (`{forbidden}`):\n{frame}"
        );
    }
    assert!(
        volatile_dirs(&tmp).is_empty(),
        "the volatile temp root is removed on exit: {:?}",
        volatile_dirs(&tmp)
    );
    let data_sessions = sandbox.state_dir().join("sessions");
    assert!(
        !data_sessions.exists(),
        "no session store was created under the data home: {}",
        data_sessions.display()
    );
}

// Verifies: gh #675 - the `/exit` path of a written `--no-session` run is
// silent (no resume hint) and the temp store is gone after exit.
#[cfg(unix)]
#[test]
fn a_no_session_exit_prints_no_resume_hint() {
    if !tmux_available() {
        eprintln!("skip: tmux is not installed (real-terminal tests are Unix-only)");
        return;
    }
    run_and_exit("no-session-exit-675", &["/exit", "Enter"], false);
}

// Verifies: gh #675 - the Ctrl+C chord path of a written `--no-session` run is
// silent and the temp store is gone after exit.
#[cfg(unix)]
#[test]
fn a_no_session_ctrl_c_exit_prints_no_resume_hint() {
    if !tmux_available() {
        eprintln!("skip: tmux is not installed (real-terminal tests are Unix-only)");
        return;
    }
    run_and_exit("no-session-ctrlc-675", &["C-c", "C-c"], true);
}

// Verifies: gh #675 - the Ctrl+D (EOF-key) path of a written `--no-session`
// run is silent and the temp store is gone after exit.
#[cfg(unix)]
#[test]
fn a_no_session_ctrl_d_exit_prints_no_resume_hint() {
    if !tmux_available() {
        eprintln!("skip: tmux is not installed (real-terminal tests are Unix-only)");
        return;
    }
    run_and_exit("no-session-ctrld-675", &["C-d"], false);
}

// Verifies: gh #675 - leaving fullscreen in a `--no-session` run prints no
// resume hint either, even when `ui.fullscreen_exit_output = "resume-hint"`.
#[cfg(unix)]
#[test]
fn a_no_session_fullscreen_exit_prints_no_resume_hint() {
    if !tmux_available() {
        eprintln!("skip: tmux is not installed (real-terminal tests are Unix-only)");
        return;
    }
    let runtime = rt();
    let mock = runtime.block_on(start_mock(vec![Reply::Sse(sse_text("fullscreen reply"))]));
    let sandbox = sandbox("no-session-fullscreen-675");
    let config = sandbox.state_dir().join("config.toml");
    std::fs::create_dir_all(config.parent().expect("parent")).expect("mkdir");
    std::fs::write(
        &config,
        "ui.fullscreen = true\nui.fullscreen_exit_output = \"resume-hint\"\n",
    )
    .expect("write config");
    let tmp = sandbox.root.join("volatile-tmp");
    std::fs::create_dir_all(&tmp).expect("tmp dir");
    let tmp_str = tmp.display().to_string();
    let session = Tmux::new("no-session-fullscreen-675");
    session.spawn(
        &sandbox,
        Some(&mock),
        true,
        &[("TMPDIR", &tmp_str)],
        &["--no-session", "--yolo"],
    );
    session.wait_for("[session in", std::time::Duration::from_secs(30));
    session.wait_for_input_ready(std::time::Duration::from_secs(15));
    session.paste_text("hi there");
    session.send(&["Enter"]);
    session.wait_for("fullscreen reply", std::time::Duration::from_secs(45));

    session.send(&["/fullscreen", "Enter"]);
    let frame = session.wait_for(
        "screen mode: terminal scrollback",
        std::time::Duration::from_secs(20),
    );
    assert!(
        !frame.contains("resume with:") && !frame.contains("lca --resume"),
        "a volatile run prints no fullscreen resume hint:\n{frame}"
    );

    session.remain_on_exit();
    session.send(&["/exit", "Enter"]);
    wait_for_dead_pane(&session, std::time::Duration::from_secs(20));
    let out = session.capture_with_history();
    assert!(
        !out.contains("resume with:"),
        "and the exit stays silent too:\n{out}"
    );
}
