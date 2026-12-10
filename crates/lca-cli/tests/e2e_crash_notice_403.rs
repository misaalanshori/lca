//! Gh #403 gap 5, in a real pane: **what a crash says on the next launch.**
//!
//! The write half is rowed elsewhere (`lca-tui`'s matcher/store rows and
//! `tests/regressions/gh81-crash-log-writes-a-file.rs`'s induced panic). This file
//! drives the read half through the real binary: a `crashes.json` fixture in a
//! sandbox's data dir, launched twice, so the assertions are about where the notice
//! lands, that it is said **once**, and that the changed-build case refuses the
//! `/*bug*/` invitation rather than packaging a stale backtrace.
//!
//! The fixture is the format contract (`crashes.json`, pi's shape): a record whose
//! fields stop being understood turns these red, which is the point.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code: a panic here is a failed assertion.
mod common;

#[cfg(unix)]
use common::*;

/// Write one crash record under `sandbox`'s data dir.
#[cfg(unix)]
fn crash_fixture(sandbox: &Sandbox, version: &str, suspects: &[&str]) {
    let data = sandbox.state_dir();
    std::fs::create_dir_all(&data).expect("data dir");
    let record = serde_json::json!([{
        "ts_ms": lca_session::now_ms(),
        "version": version,
        "message": "index out of bounds",
        "location": "src/x.rs:12:5",
        "suspects": suspects,
        "session": serde_json::Value::Null,
        "notified": false,
    }]);
    std::fs::write(
        data.join("crashes.json"),
        serde_json::to_string_pretty(&record).expect("json"),
    )
    .expect("write the fixture");
}

/// Whether the pane mentions a crash notice at all.
#[cfg(unix)]
fn crashed(frame: &str) -> bool {
    frame.contains("lca crashed") || frame.contains("exited abnormally")
}

// Verifies: gh #403 gap 5 item 1 - **the next launch names the suspect and the
// command that tests it, once.** A recorded crash from *this* build is announced at
// the top of the startup head, and a second launch is silent because the first
// marked it announced.
#[cfg(unix)]
#[test]
fn a_recorded_crash_is_announced_once_with_its_suspect() {
    if !tmux_available() {
        eprintln!("skip: tmux is not installed (real-terminal rows are Unix-only)");
        return;
    }
    let sandbox = sandbox("crash-notice-suspect");
    crash_fixture(&sandbox, lca_cli::version_static(), &["hooks-example"]);

    let session = Tmux::new("crash-notice-suspect");
    session.spawn(&sandbox, None, false, &[], &[]);
    let frame = session.wait_for("lca crashed", std::time::Duration::from_secs(30));
    assert!(
        frame.contains("`hooks-example`") && frame.contains("suspect, not a verdict"),
        "the notice names the suspect and says it is one:\n{frame}"
    );
    assert!(
        frame.contains("lca ext disable hooks-example"),
        "with the one command that tests the hypothesis:\n{frame}"
    );
    assert!(
        frame.contains("run /bug"),
        "and the same-build invitation:\n{frame}"
    );
    session.send(&["/exit", "Enter"]);
    wait_for_pane_end(&session, std::time::Duration::from_secs(15));

    // A second launch: the same record is already announced.
    let second = Tmux::new("crash-notice-suspect-2");
    second.spawn(&sandbox, None, false, &[], &[]);
    second.wait_for("[session in", std::time::Duration::from_secs(30));
    let frame = second.wait_until_painted(std::time::Duration::from_secs(10));
    assert!(
        !crashed(&frame),
        "the notice is said once, not on every launch:\n{frame}"
    );
    second.send(&["/exit", "Enter"]);
    wait_for_pane_end(&second, std::time::Duration::from_secs(15));
}

// Verifies: gh #403 gap 5 item 2 - **a crash from another build refuses the `/bug`
// invitation**: the backtrace describes code that is gone, so the notice says the
// build changed and asks for a reproduction instead. The suspect is withheld with
// it - a stale backtrace's suspect is not worth a command either.
#[cfg(unix)]
#[test]
fn a_crash_from_another_build_is_not_invited_to_a_bug() {
    if !tmux_available() {
        eprintln!("skip: tmux is not installed (real-terminal rows are Unix-only)");
        return;
    }
    let sandbox = sandbox("crash-notice-changed");
    crash_fixture(
        &sandbox,
        "0.0.1-old\nabi 0.7\ncrate 0.0.1\ntarget x",
        &["hooks-example"],
    );

    let session = Tmux::new("crash-notice-changed");
    session.spawn(&sandbox, None, false, &[], &[]);
    let frame = session.wait_for("build has changed", std::time::Duration::from_secs(30));
    assert!(
        frame.contains("0.0.1-old"),
        "the notice names the build that crashed:\n{frame}"
    );
    assert!(
        !frame.contains("run /bug to report it"),
        "and does not invite a bundle about a build that is gone:\n{frame}"
    );
    assert!(
        !frame.contains("ext disable"),
        "nor a command based on its stale suspect:\n{frame}"
    );
    assert!(
        frame.contains("then run /bug"),
        "it asks for a reproduction first:\n{frame}"
    );
    session.send(&["/exit", "Enter"]);
    wait_for_pane_end(&session, std::time::Duration::from_secs(15));
}
