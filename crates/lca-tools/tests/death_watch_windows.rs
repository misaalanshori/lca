//! Gh #617's Windows half: **the Job Object is the floor, and the interactive
//! handoff now joins one.**
//!
//! Windows has no pipe to watch: `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE` makes the
//! kernel kill every process in the job when the handle closes, and process death
//! closes handles. That is why the three piped/tree seams needed no new code here
//! (`the_job_object_reaps_a_grandchild_on_windows` in `tools.rs` pins the floor),
//! and why the one seam that had **no** job - the interactive `!`/`!i` handoff in
//! `lca-cli` - was the one Windows hole this cycle had to close.
//!
//! The row kills the owner with `taskkill /F` (the equivalent of `SIGKILL`: no
//! unwinding, no `Drop`) and asserts the grandchild `ping` goes away, which is the
//! same claim the POSIX rows make with `SIGKILL` and `/bin/kill`.
//!
//! Verifies: FR-TOOL-5 (a cancelled or killed turn stops what is running), gh #617.

#![cfg(windows)]
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code: a panic here is a failed assertion.

use std::process::Command;
use std::time::{Duration, Instant};

/// The environment that turns this binary into the holder the row kills.
const SEAM: &str = "LCA617_WIN_SEAM";

/// How many `ping.exe` processes are running, per `tasklist`. A baseline-relative
/// count keeps the row independent of every other `ping` on the machine.
fn ping_count() -> usize {
    match Command::new("tasklist")
        .args(["/FI", "IMAGENAME eq ping.exe", "/NH", "/FO", "CSV"])
        .output()
    {
        Ok(out) => String::from_utf8_lossy(&out.stdout)
            .lines()
            .filter(|line| line.to_ascii_lowercase().contains("ping.exe"))
            .count(),
        Err(_) => 0,
    }
}

/// **The helper process:** run a command through `spawn_inherited` and block until
/// it ends. Killed by the row, which is the point.
#[test]
#[ignore = "machinery for the #617 Windows row: re-executed as the process it kills"]
fn holder() {
    assert_eq!(
        std::env::var(SEAM).as_deref(),
        Ok("interactive"),
        "the row names the seam it is exercising"
    );
    // `spawn_inherited` inherits this process's terminal, which is exactly the
    // interactive handoff's shape, and waits - so the holder blocks here.
    let code = lca_tools::spawn_inherited(
        "cmd",
        &[
            "/C".into(),
            // `cmd` waits on the ping, so the command is a tree with a grandchild.
            "ping -n 120 127.0.0.1 >nul".into(),
        ],
        &std::env::temp_dir(),
    )
    .expect("spawn through the interactive seam");
    std::process::exit(code);
}

/// Verifies: gh #617 on Windows - a killed owner must not leave the interactive
/// handoff's command (or its grandchild) running.
#[test]
fn a_killed_windows_owner_reaps_the_interactive_handoffs_tree() {
    let before = ping_count();
    let exe = std::env::current_exe().expect("this test binary's path");
    let mut holder = Command::new(exe)
        .args(["--exact", "holder", "--ignored", "--test-threads=1"])
        .env(SEAM, "interactive")
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .expect("re-exec this binary as the holder");

    // The tree is up: the grandchild `ping` appeared.
    let deadline = Instant::now() + Duration::from_secs(30);
    while ping_count() <= before {
        assert!(
            Instant::now() < deadline,
            "the grandchild ping never started, so there is no tree to outlive anything"
        );
        std::thread::sleep(Duration::from_millis(100));
    }

    // The kill a `SIGKILL` would be: no unwinding, no `Drop`, nothing to run.
    let status = Command::new("taskkill")
        .args(["/F", "/PID", &holder.id().to_string()])
        .output()
        .expect("run taskkill");
    assert!(
        status.status.success(),
        "taskkill refused to end the holder: {}",
        String::from_utf8_lossy(&status.stdout)
    );
    let _ = holder.wait();

    let deadline = Instant::now() + Duration::from_secs(30);
    while ping_count() > before {
        assert!(
            Instant::now() < deadline,
            "the interactive handoff's tree survived its owner: the Job Object closed with the \
             process (KILL_ON_JOB_CLOSE) and should have taken the grandchild ping with it - \
             gh #617 on Windows"
        );
        std::thread::sleep(Duration::from_millis(100));
    }
}
