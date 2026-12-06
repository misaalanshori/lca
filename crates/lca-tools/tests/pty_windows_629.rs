//! ConPTY's close waits on its own reader (gh #629 §4).
//!
//! `ClosePseudoConsole` flushes whatever conhost still holds into the host's output
//! pipe and returns only when that write has been taken. The pipe holds 64 KiB. A
//! child that writes more than that and exits **before anyone reads** leaves the
//! pipe full, so the close blocks forever inside a synchronous Win32 call - on
//! `pty_wait`, on `pty_kill`, and on `pty.read`'s end-of-stream branch, which are
//! exactly the calls a caller makes when a session ends.
//!
//! This row is **Windows-only and CI-only**: it cannot run on the Linux box this
//! was written on. The `windows-latest` leg is its evidence, and the close's new
//! order (drain on a scoped thread **while** closing) is what it pins.
//!
//! Verifies: gh #629 §4, FR-CONC-3 (a session that ends must end).

#![cfg(windows)]
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code: a panic here is a failed assertion.

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use lca_permissions::{
    Decision, FsMode, GrantStore, PermissionPrompt, ProposalDiff, ScopeGrant, ScopeRoots,
};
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

fn engine(name: &str) -> Arc<Capabilities> {
    let root = lca_testkit::scratch_path(name);
    std::fs::create_dir_all(root.join("project")).expect("mkdir");
    let grants = CapabilityGrants {
        pty: true,
        fs_declared: true,
        fs: vec![ScopeGrant {
            scope: "workspace",
            mode: FsMode::ReadWrite,
        }],
        ..CapabilityGrants::default()
    };
    Arc::new(Capabilities::new(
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
    ))
}

/// ~480 KiB of output, then exit: far more than the console pipe's 64 KiB, written
/// before the reader or the wait has had a chance to drain anything.
const CHATTY: &str = "for /L %i in (1,1,12000) do @echo 0123456789012345678901234567890123456789";

/// The close must not block on the output the child left behind.
#[test]
fn a_child_that_writes_past_the_pipe_capacity_does_not_deadlock_the_close() {
    let cap = engine("629-conpty-drain");
    let handle = cap
        .pty_spawn(
            "cmd.exe",
            &["/C".to_string(), CHATTY.to_string()],
            "workspace",
            24,
            120,
        )
        .expect("pty spawn");

    // Bounded receive, and on another thread: a regression here is an **infinite**
    // block inside a Win32 call, and waiting for it on the test thread would burn
    // the job rather than report a failure.
    let (tx, rx) = std::sync::mpsc::channel();
    let waiting = cap.clone();
    std::thread::spawn(move || {
        let started = Instant::now();
        let outcome = waiting.pty_wait(handle);
        let _ = tx.send((outcome, started.elapsed()));
    });
    // Under nextest's own 120 s terminate, so a regression reports an assertion here
    // rather than the harness killing the binary.
    let (outcome, elapsed) = rx
        .recv_timeout(Duration::from_secs(60))
        .expect("the wait drained the console while polling and the close returned");
    let code = outcome.expect("the wait reports the exit");
    assert!(
        elapsed < Duration::from_secs(30),
        "the session ends in bounded time, took {elapsed:?} (exit {code})"
    );
}
