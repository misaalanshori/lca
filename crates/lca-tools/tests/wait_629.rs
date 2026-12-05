//! A wait that is cancelled keeps its child (gh #629 §2).
//!
//! The defect: `process_wait` and `pty_wait` **removed the entry** from the handle
//! table and then blocked in `Child::wait()`. Two consequences on one seam:
//!
//! - after a cancelled wait, `process_kill` answered `NotFound` for a child that
//!   was still running, so a cancelled turn could leave a live process nobody
//!   could stop (the same class as slice 1's leaked capability handle);
//! - nothing polled the cancel flag, so `Ctrl+C` during a long child waited the
//!   child out.
//!
//! The child now stays in the table while the wait polls it non-blockingly, so a
//! cancelled wait is a named cancellation that leaves the handle killable and
//! waitable, and a completed wait still releases it (gh #318's rule, unchanged).
//!
//! Verifies: FR-CONC-3, NFR-21, gh #629 §2, gh #318.

#![cfg(unix)] // real child processes and `kill -0`: the same rows on Windows need a console
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code: a panic here is a failed assertion.

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use lca_permissions::{
    Decision, FsMode, GrantStore, PermissionPrompt, ProposalDiff, ScopeGrant, ScopeRoots,
};
use lca_protocol::CapabilityError;
use lca_tools::{Capabilities, CapabilityGrants};

struct Allow;

impl PermissionPrompt for Allow {
    fn ask(&mut self, _action: &lca_permissions::Action) -> Decision {
        Decision::Always
    }
    fn review_proposals(&mut self, _diff: &ProposalDiff) -> bool {
        true
    }
}

fn engine(name: &str) -> (Arc<Capabilities>, std::path::PathBuf) {
    let root = lca_testkit::scratch_path(name);
    std::fs::create_dir_all(root.join("project")).expect("mkdir");
    let grants = CapabilityGrants {
        process: true,
        pty: true,
        fs_declared: true,
        fs: vec![ScopeGrant {
            scope: "workspace",
            mode: FsMode::ReadWrite,
        }],
        ..CapabilityGrants::default()
    };
    let caps = Capabilities::new(
        name,
        grants,
        ScopeRoots {
            workspace: root.join("project"),
            private: root.join("private"),
            home_config: root.join("config"),
            temp: root.join("tmp"),
            state_dir: root.join("data"),
        },
        Arc::new(Mutex::new(Allow)),
        Arc::new(Mutex::new(
            GrantStore::open(&root.join("grants.json")).expect("store"),
        )),
        root.join("project"),
        None,
    );
    (Arc::new(caps), root)
}

/// The pid a child wrote to `file`, once it has (bounded: the child starts asynchronously).
fn await_pid(file: &std::path::Path) -> u32 {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        if let Ok(text) = std::fs::read_to_string(file)
            && let Ok(pid) = text.trim().parse::<u32>()
        {
            return pid;
        }
        assert!(
            Instant::now() < deadline,
            "the child wrote {}",
            file.display()
        );
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// Whether the pid is still alive (`kill -0`). A reaped child is gone.
fn alive(pid: u32) -> bool {
    std::process::Command::new("kill")
        .arg("-0")
        .arg(pid.to_string())
        .status()
        .map(|status| status.success())
        .unwrap_or(false)
}

/// Wait for the wait thread to have claimed the entry, so the cancel lands *while
/// it waits* rather than before it starts (a cancel before it starts is, by gh
/// #627's rule, not this wait's).
///
/// Reads the claim, never takes it: probing `process_wait` for its refusal raced the
/// waiter and won the claim (the probe then blocked for the child's whole lifetime).
fn claim_is_held(cap: &Capabilities, handle: u32) -> bool {
    cap.wait_claim_held(handle)
}

/// The headline: a cancelled wait leaves the child in the table, still killable,
/// and the kill really ends the process.
#[test]
fn a_cancelled_process_wait_leaves_the_child_killable() {
    let (cap, root) = engine("629-cancel-wait");
    let pidfile = root.join("project/pid");
    let handle = cap
        .process_spawn(
            "sh",
            &[
                "-c".into(),
                format!("echo $$ > {}; sleep 30", pidfile.display()),
            ],
            "workspace",
        )
        .expect("spawn");
    let pid = await_pid(&pidfile);

    let waiter = {
        let cap = cap.clone();
        std::thread::spawn(move || cap.process_wait(handle))
    };
    let deadline = Instant::now() + Duration::from_secs(5);
    while !claim_is_held(&cap, handle) {
        assert!(Instant::now() < deadline, "the wait claimed the handle");
        std::thread::sleep(Duration::from_millis(5));
    }

    cap.cancel();
    let err = waiter
        .join()
        .expect("waiter")
        .expect_err("a cancelled wait reports a cancellation");
    assert!(
        err.to_string().contains("cancelled"),
        "the cancellation is named: {err}"
    );
    assert!(alive(pid), "the child is still running after the cancel");

    // The whole point: the handle is still the way to stop it.
    cap.process_kill(handle)
        .expect("a cancelled wait leaves the child killable");
    let deadline = Instant::now() + Duration::from_secs(5);
    while alive(pid) {
        assert!(
            Instant::now() < deadline,
            "the kill ended pid {pid} after the cancelled wait"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// The PTY half: the session stays addressable, and its kill ends the program.
#[test]
fn a_cancelled_pty_wait_leaves_the_pty_killable() {
    let (cap, root) = engine("629-cancel-pty-wait");
    let pidfile = root.join("project/pid");
    let handle = cap
        .pty_spawn(
            "sh",
            &[
                "-c".into(),
                format!("echo $$ > {}; sleep 30", pidfile.display()),
            ],
            "workspace",
            24,
            80,
        )
        .expect("pty spawn");
    let pid = await_pid(&pidfile);

    let waiter = {
        let cap = cap.clone();
        std::thread::spawn(move || cap.pty_wait(handle))
    };
    let deadline = Instant::now() + Duration::from_secs(5);
    while !claim_is_held(&cap, handle) {
        assert!(Instant::now() < deadline, "the pty wait claimed the handle");
        std::thread::sleep(Duration::from_millis(5));
    }

    cap.cancel();
    let err = waiter
        .join()
        .expect("waiter")
        .expect_err("a cancelled pty wait reports a cancellation");
    assert!(err.to_string().contains("cancelled"), "{err}");
    assert!(
        alive(pid),
        "the pty child is still running after the cancel"
    );

    cap.pty_kill(handle)
        .expect("a cancelled pty wait leaves the session killable");
    let deadline = Instant::now() + Duration::from_secs(5);
    while alive(pid) {
        assert!(
            Instant::now() < deadline,
            "the kill ended pty pid {pid} after the cancelled wait"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// A completed wait still reaps (no zombie) - the property gh #318 introduced must
/// not be lost by keeping the entry during the wait.
#[test]
fn a_wait_that_completes_still_reaps() {
    let (cap, root) = engine("629-wait-reaps");
    let pidfile = root.join("project/pid");
    let handle = cap
        .process_spawn(
            "sh",
            &[
                "-c".into(),
                format!("echo $$ > {}; exit 9", pidfile.display()),
            ],
            "workspace",
        )
        .expect("spawn");
    let pid = await_pid(&pidfile);
    assert_eq!(cap.process_wait(handle).expect("wait"), 9);
    assert!(!alive(pid), "the reaped child is gone, not a zombie");
    // And the handle is released, as gh #318 requires.
    assert!(matches!(
        cap.process_wait(handle),
        Err(CapabilityError::NotFound(_))
    ));
}

/// A second wait after a cancellation reports the exit: the handle was kept for
/// exactly this, and the second wait reaps and releases it.
#[test]
fn a_second_wait_after_a_cancel_reports_the_exit() {
    let (cap, _root) = engine("629-second-wait");
    let handle = cap
        .process_spawn("sh", &["-c".into(), "sleep 1; exit 7".into()], "workspace")
        .expect("spawn");
    let waiter = {
        let cap = cap.clone();
        std::thread::spawn(move || cap.process_wait(handle))
    };
    let deadline = Instant::now() + Duration::from_secs(5);
    while !claim_is_held(&cap, handle) {
        assert!(Instant::now() < deadline, "the wait claimed the handle");
        std::thread::sleep(Duration::from_millis(5));
    }
    cap.cancel();
    waiter
        .join()
        .expect("waiter")
        .expect_err("the first wait is cancelled");
    // The child is still running (it sleeps a second); a fresh wait sees it out.
    assert_eq!(cap.process_wait(handle).expect("the second wait reaps"), 7);
}
