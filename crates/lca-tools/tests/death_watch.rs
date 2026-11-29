//! Gh #617: a command must not outlive an LCA that was **killed**.
//!
//! # The defect
//!
//! Every spawn in this crate gives its command its own process group, and every
//! handle kills that group from `Drop` or an explicit teardown. None of that runs
//! when the process is killed: `SIGINT`, `SIGTERM`, `SIGHUP` and `SIGKILL` end the
//! process without unwinding, so the command survives with `ppid 1`, holding its
//! pty, its CPU and its place in the terminal. Measured before the fix, in real
//! panes, for the piped shell tool, the `pty` capability and the interactive `!`
//! handoff: every signal, and a plain `/exit` with a command running, left
//! `sh -c sleep 40` alive (`docs/platform-notes.md` has the panes).
//!
//! # Why the rows kill a helper and not themselves
//!
//! The thing being tested is what happens when the **owner dies**, so the owner has
//! to be a process the row can kill. The test binary re-executes itself as
//! [`holder`], which spawns the command through the real seam named by an
//! environment variable, records both pids, and then behaves as the row asked: idle
//! (to be killed), `Drop` its handle (the ordinary teardown), or `exit` **without**
//! dropping it (the `/exit` hole from the measurement).
//!
//! Nothing here inspects the watchdog's internals: each row asserts the thing the
//! issue is about - the command is gone and its heartbeat stopped - so a future
//! mechanism on another platform can satisfy the same rows.
//!
//! Verifies: FR-TOOL-5 (a cancelled or killed turn stops what is running), gh #617.

#![cfg(unix)] // SIGKILL, `/bin/kill` and process groups: the Windows floor is a Job Object
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code: a panic here is a failed assertion.

use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

/// The environment that turns this binary into a holder; see [`holder`].
const MODE: &str = "LCA617_HOLDER_MODE";
const SEAM: &str = "LCA617_HOLDER_SEAM";
const DIR: &str = "LCA617_HOLDER_DIR";
/// How long the holder waits for its command before calling the row broken.
const HOLD: Duration = Duration::from_secs(120);

fn scratch(name: &str) -> PathBuf {
    lca_testkit::scratch_path(name)
}

fn wait_for_file(path: &Path, what: &str) -> String {
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        if let Ok(text) = std::fs::read_to_string(path) {
            let text = text.trim().to_string();
            if !text.is_empty() {
                return text;
            }
        }
        assert!(
            Instant::now() < deadline,
            "the {what} never appeared in {} within 20 s",
            path.display()
        );
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// The command every row runs: it records its own pid, then beats a heartbeat
/// file forever. `$$` is the shell's pid, which is also its process-group id
/// (`process_group(0)`), so one number covers "the process" and "the tree".
fn victim_command(dir: &Path) -> String {
    let pid_file = dir.join("child.pid");
    let beat = dir.join("heartbeat");
    format!(
        "echo $$ > {}; while :; do echo x >> {}; sleep 0.05; done",
        pid_file.display(),
        beat.display()
    )
}

/// **The helper process:** spawn the row's command through the seam named by
/// `LCA617_HOLDER_SEAM`, record both pids, then idle, drop, or exit.
///
/// `#[ignore]`: it is machinery, not a row - the harness runs it only when a row
/// re-executes this binary with `--exact holder --ignored`.
#[test]
#[ignore = "machinery for the #617 rows: re-executed as the process they kill"]
fn holder() {
    let dir = PathBuf::from(std::env::var(DIR).expect("the row sets the scratch dir"));
    let seam = std::env::var(SEAM).expect("the row names the seam");
    let mode = std::env::var(MODE).unwrap_or_else(|_| "idle".to_string());
    let command = victim_command(&dir);
    std::fs::write(dir.join("holder.pid"), std::process::id().to_string()).expect("record our pid");

    // A seam is held in a box so `drop` below is the seam's own `Drop`, the same
    // path an LCA that exits normally takes.
    let held: Box<dyn std::any::Any> = match seam.as_str() {
        "tree" => Box::new(
            lca_tools::spawn_direct("sh", &["-c".into(), command.clone()], &dir)
                .expect("spawn through the tree seam"),
        ),
        "pty" => Box::new(
            lca_tools::PtyChild::spawn("sh", &["-c".into(), command.clone()], &dir, 24, 80, &[])
                .expect("spawn through the pty seam"),
        ),
        "interactive" => {
            // `spawn_inherited` waits for the command, so it blocks here for as long
            // as the command lives - there is no handle to hold or drop.
            let code = lca_tools::spawn_inherited("sh", &["-c".into(), command], &dir)
                .expect("spawn through the interactive seam");
            std::process::exit(code);
        }
        other => panic!("unknown seam {other}"),
    };
    wait_for_file(&dir.join("child.pid"), "command pid");
    match mode.as_str() {
        // The ordinary exit: the seam's `Drop` is what should reap the tree.
        "drop" => {
            drop(held);
            return;
        }
        // The `/exit` hole: a process that ends without unwinding. Nothing in the
        // seam runs here, so only something outside this process can reap.
        "hard" => std::process::exit(0),
        _ => {}
    }
    // Idle with the seam **still held**: dropping it here would reap the command in
    // this process, which is the path the row is not testing.
    std::thread::sleep(HOLD);
    drop(held);
}

/// The holder, running as a child of this row.
struct Holder {
    dir: PathBuf,
    process: std::process::Child,
}

impl Holder {
    fn start(name: &str, seam: &str, mode: &str) -> Holder {
        let dir = scratch(name);
        let exe = std::env::current_exe().expect("this test binary's path");
        let process = Command::new(exe)
            .args(["--exact", "holder", "--ignored", "--test-threads=1"])
            .env(MODE, mode)
            .env(SEAM, seam)
            .env(DIR, &dir)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .expect("re-exec this binary as the holder");
        let holder = Holder { dir, process };
        // The command records its own pid *and* beats its heartbeat before any row
        // looks at it, so "the tree was up" is a fact rather than a sleep.
        wait_for_file(&holder.dir.join("child.pid"), "command pid");
        wait_for_file(&holder.dir.join("heartbeat"), "heartbeat");
        holder
    }

    fn child_pid(&self) -> u32 {
        std::fs::read_to_string(self.dir.join("child.pid"))
            .expect("the holder recorded the pid")
            .trim()
            .parse()
            .expect("the recorded pid is a number")
    }

    fn heartbeat_len(&self) -> u64 {
        std::fs::metadata(self.dir.join("heartbeat"))
            .map(|meta| meta.len())
            .unwrap_or(0)
    }

    /// `SIGKILL` the holder: no `Drop`, no handler, nothing the seam can do.
    fn kill(&mut self) {
        let pid = self.process.id().to_string();
        let status = Command::new("/bin/kill")
            .args(["-9", &pid])
            .status()
            .expect("run /bin/kill");
        assert!(status.success(), "SIGKILL to the holder failed: {status}");
        let _ = self.process.wait();
    }
}

/// A process is gone when `ps` has no state for it - a `Z`ombie counts as gone,
/// because the process itself has exited and only its parent's `wait` is missing.
fn alive(pid: u32) -> bool {
    let out = Command::new("ps")
        .args(["-o", "stat=", "-p", &pid.to_string()])
        .output()
        .expect("run ps");
    let stat = String::from_utf8_lossy(&out.stdout).trim().to_string();
    !(stat.is_empty() || stat.starts_with('Z'))
}

fn wait_for_death(pid: u32, budget: Duration) -> bool {
    let deadline = Instant::now() + budget;
    while Instant::now() < deadline {
        if !alive(pid) {
            return true;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    false
}

/// Kills the command if a row fails, so a red row does not leave a sleeper behind.
struct Cleanup(u32);

impl Drop for Cleanup {
    fn drop(&mut self) {
        if alive(self.0) {
            let _ = Command::new("/bin/kill")
                .args(["-9", &self.0.to_string()])
                .status();
        }
    }
}

/// The row the issue is for: **`SIGKILL` the owner and the command dies anyway.**
///
/// `SIGKILL` is chosen on purpose - it is the one death no handler and no `Drop`
/// can see, so a row that passes here passes for every signal. The heartbeat is
/// the second half of the claim: a process that is a zombie or that has been
/// re-parented but keeps writing would still be a live command, and only the file
/// says which happened.
#[test]
fn a_sigkilled_owner_does_not_leave_its_command_running() {
    let mut holder = Holder::start("617-kill-tree", "tree", "idle");
    let child = holder.child_pid();
    let _cleanup = Cleanup(child);
    let before = holder.heartbeat_len();
    assert!(
        alive(child),
        "pid {child} is not running before the row starts: the command must be alive \
         when its owner is killed, or this row proves nothing"
    );
    holder.kill();
    assert!(
        wait_for_death(child, Duration::from_secs(5)),
        "the command (pid {child}) was still alive 5 s after its owner was SIGKILLed: \
         that is gh #617 - an orphaned command holding its pty and its place in the \
         process table"
    );
    let stopped = holder.heartbeat_len();
    std::thread::sleep(Duration::from_millis(700));
    assert_eq!(
        holder.heartbeat_len(),
        stopped,
        "the command's pid is gone but its heartbeat kept growing ({before} -> {stopped} -> \
         {}): something it started is still running",
        holder.heartbeat_len()
    );
}

/// The same claim for the other two POSIX seams: the `pty` capability's session and
/// the interactive handoff that inherits the terminal.
#[test]
fn a_sigkilled_owner_reaps_the_pty_session_and_the_interactive_handoff_too() {
    for seam in ["pty", "interactive"] {
        let mut holder = Holder::start(&format!("617-kill-{seam}"), seam, "idle");
        let child = holder.child_pid();
        let _cleanup = Cleanup(child);
        assert!(
            alive(child),
            "pid {child} is not running before the row starts ({seam} seam)"
        );
        holder.kill();
        assert!(
            wait_for_death(child, Duration::from_secs(5)),
            "the {seam} seam's command (pid {child}) outlived its owner: gh #617 covers every \
             spawn that creates a process group, not only the piped one"
        );
    }
}

/// **A process that exits without unwinding still reaps its command.**
///
/// This is the `/exit` half of the measurement: `/exit` with a command running left
/// `sh -c sleep 40` with `ppid 1`, because the runtime ends without dropping the
/// futures that own the spawn (and `Drop` on an already-exited process is not a
/// thing). Whatever reaps this must therefore live outside the process.
#[test]
fn an_exit_that_skips_every_drop_still_reaps_the_group() {
    let holder = Holder::start("617-hard-exit", "tree", "hard");
    let child = holder.child_pid();
    let _cleanup = Cleanup(child);
    assert!(
        wait_for_death(child, Duration::from_secs(5)),
        "the command (pid {child}) survived its owner's exit-without-drop: this is the `/exit` \
         half of gh #617, and no teardown in the seam can fix it - only something outside the \
         process can"
    );
}

/// The ordinary path must keep working: `Drop`ing the handle reaps the tree, and
/// does so *before* anything outside the process could - so this row fails if the
/// seam's own teardown is replaced by the watchdog rather than complemented by it.
#[test]
fn an_ordinary_drop_still_reaps_the_group() {
    for seam in ["tree", "pty"] {
        let holder = Holder::start(&format!("617-drop-{seam}"), seam, "drop");
        let child = holder.child_pid();
        let _cleanup = Cleanup(child);
        assert!(
            wait_for_death(child, Duration::from_secs(5)),
            "the {seam} seam's `Drop` no longer reaps its tree (pid {child}): the ordinary exit \
             is the case that must never depend on the death-of-owner floor"
        );
    }
}

/// The watchdog must be **invisible** to the command: same argv, same process
/// group, same exit status, same pipes.
///
/// A wrapper that changed any of these would be a behaviour change dressed as a
/// lifetime fix - `ps` would show a command the user did not type, a pipeline
/// would break at a group boundary the user did not create, and `$?` would lie.
#[test]
fn the_watchdog_does_not_change_the_childs_argv_group_pipes_or_exit_status() {
    let ws = scratch("617-argv");

    // The script waits for a file this row creates, so "the child is alive" is a
    // fact rather than a race against `ps` (the first version of this row read
    // `[sh] <defunct>` under load and failed for the wrong reason).
    let go = ws.join("go");
    let script = format!(
        "echo hi; while [ ! -f {} ]; do sleep 0.02; done; exit 7",
        go.display()
    );
    let mut child =
        lca_tools::spawn_direct("sh", &["-c".into(), script.clone()], &ws).expect("spawn");
    let pid = child.id();
    let args = ps_field("args", pid);
    assert_eq!(
        args,
        format!("sh -c {script}"),
        "the command's argv in `ps` is exactly what the caller asked for, with no wrapper in \
         its place"
    );
    assert_eq!(
        ps_field("pgid", pid),
        pid.to_string(),
        "the command still leads its own process group (`process_group(0)`), so group signals \
         and the `pid == pgid` identity every teardown relies on are unchanged"
    );
    std::fs::write(&go, b"go").expect("let the child finish");
    let mut out = String::new();
    child
        .stdout()
        .expect("stdout is piped")
        .read_to_string(&mut out)
        .expect("read stdout");
    assert_eq!(out, "hi\n", "the command's stdout still reaches the caller");
    assert_eq!(
        child.wait().expect("wait"),
        7,
        "the exit status is the command's own"
    );

    // A signal death keeps the shell convention the tree documents.
    let mut signalled =
        lca_tools::spawn_direct("sh", &["-c".into(), "kill -TERM $$".into()], &ws).expect("spawn");
    assert_eq!(
        signalled.wait().expect("wait"),
        143,
        "a command that died of SIGTERM reports 128 + 15, not the watchdog's status"
    );

    // The interactive seam forwards the status too, and returns only when the
    // command is finished.
    let code = lca_tools::spawn_inherited("sh", &["-c".into(), "exit 3".into()], &ws)
        .expect("spawn_inherited");
    assert_eq!(code, 3, "the interactive seam returns the command's status");
}

/// The helper is a **sibling of the command**, not its parent or its child: the
/// command's `ppid` is the owner, exactly as before, and the helper disappears with
/// the tree.
///
/// This is the shape claim that keeps the mechanism honest: a helper *inside* the
/// command's tree would be killed by the tree's own teardown, and a helper wrapped
/// around it would change what the user sees. It is also the row that fails if a
/// future change forgets to reap the helper on the ordinary path.
#[test]
fn the_helper_is_a_sibling_that_outlives_nothing() {
    let ws = scratch("617-sibling");
    let mut child =
        lca_tools::spawn_direct("sh", &["-c".into(), "sleep 30".into()], &ws).expect("spawn");
    let pid = child.id();
    assert_eq!(
        ps_field("ppid", pid),
        std::process::id().to_string(),
        "the command's parent is still this process: no wrapper took its place"
    );
    let helpers = helpers_of(std::process::id());
    assert_eq!(
        helpers.len(),
        1,
        "one helper per live tree (found {helpers:?}): it watches the group, it is not the \
         command"
    );
    let helper = helpers[0];
    assert_eq!(
        ps_field("pgid", helper),
        helper.to_string(),
        "the helper leads its own group, so a signal aimed at the owner's group (`kill -INT \
         -PGID`, gh #403) cannot kill the watcher before it fires"
    );
    child.kill_tree();
    drop(child);
    let deadline = Instant::now() + Duration::from_secs(5);
    while !helpers_of(std::process::id()).is_empty() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(
        helpers_of(std::process::id()).is_empty(),
        "the helper is reaped when the tree is torn down: {:?}",
        helpers_of(std::process::id())
    );
}

fn ps_field(field: &str, pid: u32) -> String {
    let out = Command::new("ps")
        .args(["-o", &format!("{field}="), "-p", &pid.to_string()])
        .output()
        .expect("run ps");
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

/// Every helper this process owns, by pid. Found by the script it runs, because
/// matching on a process the kernel named would be a second thing to keep in sync.
fn helpers_of(owner: u32) -> Vec<u32> {
    let out = Command::new("ps")
        .args(["-eo", "pid=,ppid=,args="])
        .output()
        .expect("run ps");
    String::from_utf8_lossy(&out.stdout)
        .lines()
        .filter_map(|line| {
            let mut cols = line.split_whitespace();
            let pid = cols.next()?.parse::<u32>().ok()?;
            let ppid = cols.next()?.parse::<u32>().ok()?;
            let rest: Vec<&str> = cols.collect();
            let is_helper = rest.len() >= 2
                && rest[0].ends_with("/sh")
                && rest[1] == "-c"
                && rest.join(" ").contains("kill -9 --");
            (ppid == owner && is_helper).then_some(pid)
        })
        .collect()
}
