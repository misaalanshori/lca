//! Gh #740: a search stops on cancel, never waits on a pipe, and survives an
//! unreadable folder.
//!
//! Verifies: gh #740 - `grep`, `glob` and `list` run off the turn's task and
//! stop on the cancel flag; a named pipe in the tree is skipped and refused by
//! name; one unreadable folder is counted while the rest of the tree is still
//! searched; and `grep` skips files over 10 MB unless named directly.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
#[cfg(unix)]
use std::sync::mpsc;
use std::time::{Duration, Instant};

use lca_protocol::{ToolCall, ToolResult, ToolResultStatus};
use lca_tools::{CancelFlag, ExecFuture, NativeOps, SessionEnv, Stat, ToolExecutor, ToolOps};

fn scratch(name: &str) -> PathBuf {
    lca_testkit::scratch_path(&format!("reg740-{name}"))
}

fn executor(workspace: &Path) -> ToolExecutor {
    ToolExecutor::new(
        Arc::new(NativeOps::default()),
        workspace.to_path_buf(),
        workspace.to_path_buf(),
        65536,
        Some(Duration::from_secs(30)),
    )
}

fn call(name: &str, args: serde_json::Value) -> ToolCall {
    ToolCall {
        call_id: "c1".to_string(),
        name: name.to_string(),
        arguments: args.to_string(),
        parent_call_id: None,
    }
}

async fn run(exec: &mut ToolExecutor, call: &ToolCall) -> ToolResult {
    exec.execute(call, &mut |_| {}, &CancelFlag::new()).await
}

/// Run one call on its own thread with a 10 s bound, so a hang is a failure
/// instead of a stuck test.
#[cfg(unix)]
fn bounded_run(workspace: PathBuf, call: ToolCall) -> ToolResult {
    let (tx, rx) = mpsc::channel();
    let handle = std::thread::spawn(move || {
        let mut exec = executor(&workspace);
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("runtime");
        let result = runtime.block_on(async {
            let mut sink = |_: &[u8]| {};
            exec.execute(&call, &mut sink, &CancelFlag::new()).await
        });
        let _ = tx.send(result);
    });
    let result = rx
        .recv_timeout(Duration::from_secs(10))
        .expect("the call answered within 10 s instead of hanging");
    handle.join().expect("thread");
    result
}

struct SlowReadOps {
    inner: NativeOps,
    reads: Arc<AtomicUsize>,
    cancel: CancelFlag,
}

impl ToolOps for SlowReadOps {
    fn read(&self, path: &Path) -> std::io::Result<Vec<u8>> {
        self.reads.fetch_add(1, Ordering::SeqCst);
        let mut waited = Duration::ZERO;
        while !self.cancel.is_cancelled() && waited < Duration::from_secs(10) {
            std::thread::sleep(Duration::from_millis(5));
            waited += Duration::from_millis(5);
        }
        self.inner.read(path)
    }

    fn write(&self, path: &Path, bytes: &[u8]) -> std::io::Result<()> {
        self.inner.write(path, bytes)
    }

    fn stat(&self, path: &Path) -> std::io::Result<Stat> {
        self.inner.stat(path)
    }

    fn list(&self, dir: &Path) -> std::io::Result<Vec<lca_tools::Entry>> {
        self.inner.list(dir)
    }

    fn walk(
        &self,
        root: &Path,
        keep_going: &mut dyn FnMut() -> bool,
    ) -> std::io::Result<lca_tools::Walk> {
        self.inner.walk(root, keep_going)
    }

    fn exec<'a>(
        &'a self,
        command: &'a str,
        cwd: &'a Path,
        timeout: Option<Duration>,
        on_output: &'a mut (dyn FnMut(&[u8]) + Send),
        cancel: CancelFlag,
        env: Option<&'a SessionEnv>,
    ) -> ExecFuture<'a> {
        self.inner
            .exec(command, cwd, timeout, on_output, cancel, env)
    }
}

// Verifies: gh #740 - a cancel during grep ends the call at once, on a
// current-thread runtime whose select! could not see the cancel inline.
#[test]
fn cancelling_a_turn_stops_a_running_grep() {
    let ws = scratch("cancel-grep");
    for name in ["a.txt", "b.txt", "c.txt"] {
        std::fs::write(ws.join(name), "needle\n").expect("write");
    }
    let cancel = CancelFlag::new();
    let reads = Arc::new(AtomicUsize::new(0));
    let ops = SlowReadOps {
        inner: NativeOps::default(),
        reads: Arc::clone(&reads),
        cancel: cancel.clone(),
    };
    let mut exec = ToolExecutor::new(
        Arc::new(ops),
        ws.clone(),
        ws.clone(),
        65536,
        Some(Duration::from_secs(30)),
    );
    let started = Instant::now();
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("runtime");
    let (result, ()) = runtime.block_on(async {
        tokio::time::timeout(Duration::from_secs(5), async {
            tokio::join!(
                async {
                    let mut sink = |_: &[u8]| {};
                    let c = call("grep", serde_json::json!({"pattern": "needle"}));
                    exec.execute(&c, &mut sink, &cancel).await
                },
                async {
                    tokio::time::sleep(Duration::from_millis(50)).await;
                    cancel.cancel();
                }
            )
        })
        .await
        .expect("the cancelled grep ended within 5 s")
    });
    assert!(
        result.content.contains("Search cancelled"),
        "the cancelled search says so: {}",
        result.content
    );
    assert!(started.elapsed() < Duration::from_secs(5));
    assert_eq!(
        reads.load(Ordering::SeqCst),
        1,
        "only the file already being read was touched"
    );
}

// Verifies: gh #740 - the walker asks keep_going before every 64th entry.
#[test]
fn cancelling_a_walk_stops_it_at_the_next_check() {
    let ws = scratch("cancel-walk");
    for index in 0..200 {
        std::fs::write(ws.join(format!("f{index}.txt")), "x").expect("write");
    }
    let ops = NativeOps::default();
    let mut calls = 0usize;
    let err = ops
        .walk(&ws, &mut || {
            calls += 1;
            calls <= 2
        })
        .expect_err("the walk stopped");
    assert_eq!(err.kind(), std::io::ErrorKind::Interrupted);
    assert_eq!(calls, 3, "checks at entries 0, 64 and 128");
}

// Verifies: gh #740 - a pipe in the tree is skipped and never opened; the
// tools named on it refuse by its kind instead of blocking.
#[cfg(unix)]
#[test]
fn grep_skips_a_named_pipe_instead_of_blocking() {
    let ws = scratch("named-pipe");
    std::fs::write(ws.join("a.txt"), "needle\n").expect("write");
    let status = std::process::Command::new("mkfifo")
        .arg(ws.join("queue"))
        .status()
        .expect("run mkfifo");
    assert!(status.success(), "mkfifo created the pipe");

    let grep = bounded_run(
        ws.clone(),
        call("grep", serde_json::json!({"pattern": "needle"})),
    );
    assert_eq!(grep.status, ToolResultStatus::Ok, "{}", grep.content);
    assert!(grep.content.contains("a.txt:1: needle"), "{}", grep.content);
    assert!(!grep.content.contains("queue"), "{}", grep.content);

    let glob = bounded_run(
        ws.clone(),
        call("glob", serde_json::json!({"pattern": "**"})),
    );
    assert_eq!(glob.status, ToolResultStatus::Ok, "{}", glob.content);
    assert!(glob.content.contains("a.txt"), "{}", glob.content);
    assert!(!glob.content.contains("queue"), "{}", glob.content);

    let read = bounded_run(
        ws.clone(),
        call("read", serde_json::json!({"path": "queue"})),
    );
    assert_eq!(read.status, ToolResultStatus::Error);
    assert_eq!(
        read.content,
        "cannot read queue: it is a named pipe, not a regular file"
    );

    let write = bounded_run(
        ws.clone(),
        call(
            "write",
            serde_json::json!({"path": "queue", "content": "x"}),
        ),
    );
    assert_eq!(write.status, ToolResultStatus::Error);
    assert_eq!(
        write.content,
        "cannot write queue: it is a named pipe, not a regular file"
    );

    let edit = bounded_run(
        ws.clone(),
        call(
            "edit",
            serde_json::json!({"path": "queue", "oldText": "a", "newText": "b"}),
        ),
    );
    assert_eq!(edit.status, ToolResultStatus::Error);
    assert_eq!(
        edit.content,
        "Could not edit file: queue. it is a named pipe, not a regular file."
    );

    let grep_pipe = bounded_run(
        ws.clone(),
        call(
            "grep",
            serde_json::json!({"pattern": "needle", "path": "queue"}),
        ),
    );
    assert_eq!(grep_pipe.status, ToolResultStatus::Error);
    assert_eq!(
        grep_pipe.content,
        "cannot search queue: it is a named pipe, not a regular file"
    );
}

#[cfg(unix)]
struct RestoreMode(PathBuf, std::fs::Permissions);

#[cfg(unix)]
impl Drop for RestoreMode {
    fn drop(&mut self) {
        let _ = std::fs::set_permissions(&self.0, self.1.clone());
    }
}

// Verifies: gh #740 - one unreadable folder is counted under the result while
// the rest of the tree is searched; an unreadable starting folder still fails.
#[cfg(unix)]
#[test]
fn an_unreadable_directory_does_not_hide_matches_elsewhere() {
    use std::os::unix::fs::PermissionsExt as _;
    let ws = scratch("unreadable");
    std::fs::write(ws.join("a.txt"), "needle\n").expect("write");
    let locked = ws.join("locked");
    std::fs::create_dir_all(&locked).expect("mkdir");
    std::fs::write(locked.join("hidden.txt"), "needle\n").expect("write");
    let original = std::fs::metadata(&locked).expect("meta").permissions();
    std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o000)).expect("chmod");
    let _restore = RestoreMode(locked.clone(), original);
    if std::fs::read_dir(&locked).is_ok() {
        return; // running as root: mode 000 does not block reads
    }

    let grep = bounded_run(
        ws.clone(),
        call("grep", serde_json::json!({"pattern": "needle"})),
    );
    assert_eq!(grep.status, ToolResultStatus::Ok, "{}", grep.content);
    assert!(grep.content.contains("a.txt:1: needle"), "{}", grep.content);
    assert!(
        grep.content
            .trim_end()
            .ends_with("[1 folder could not be read]"),
        "{}",
        grep.content
    );

    let glob = bounded_run(
        ws.clone(),
        call("glob", serde_json::json!({"pattern": "**"})),
    );
    assert_eq!(glob.status, ToolResultStatus::Ok, "{}", glob.content);
    assert!(glob.content.contains("a.txt"), "{}", glob.content);
    assert!(
        glob.content
            .trim_end()
            .ends_with("[1 folder could not be read]"),
        "{}",
        glob.content
    );

    for (tool, args) in [
        (
            "grep",
            serde_json::json!({"pattern": "needle", "path": "locked"}),
        ),
        (
            "glob",
            serde_json::json!({"pattern": "**", "path": "locked"}),
        ),
    ] {
        let result = bounded_run(ws.clone(), call(tool, args));
        assert_eq!(result.status, ToolResultStatus::Error, "{}", result.content);
        assert!(
            result.content.starts_with("walk failed:"),
            "{tool}: {}",
            result.content
        );
    }
}

// Verifies: gh #740 - grep skips a walked file over 10 MB and counts it, but
// searches one named directly; glob still lists it.
#[test]
fn grep_skips_a_huge_file_unless_it_is_named() {
    let ws = scratch("huge");
    let big = format!("needle big\n{}", "x".repeat(10 * 1024 * 1024));
    std::fs::write(ws.join("big.txt"), big).expect("write big");
    std::fs::write(ws.join("small.txt"), "needle small\n").expect("write small");

    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("runtime");
    runtime.block_on(async {
        let mut exec = executor(&ws);
        let grep = run(
            &mut exec,
            &call("grep", serde_json::json!({"pattern": "needle"})),
        )
        .await;
        assert_eq!(grep.status, ToolResultStatus::Ok, "{}", grep.content);
        assert!(grep.content.contains("small.txt"), "{}", grep.content);
        assert!(!grep.content.contains("big.txt"), "{}", grep.content);
        assert!(
            grep.content.contains("[1 file over 10 MB was skipped]"),
            "{}",
            grep.content
        );

        let named = run(
            &mut exec,
            &call(
                "grep",
                serde_json::json!({"pattern": "needle", "path": "big.txt"}),
            ),
        )
        .await;
        assert_eq!(named.status, ToolResultStatus::Ok, "{}", named.content);
        assert!(
            named.content.contains("big.txt:1: needle big"),
            "{}",
            named.content
        );
        assert!(
            !named.content.contains("over 10 MB"),
            "a named file is searched whatever its size: {}",
            named.content
        );

        let glob = run(
            &mut exec,
            &call("glob", serde_json::json!({"pattern": "*.txt"})),
        )
        .await;
        assert_eq!(glob.status, ToolResultStatus::Ok, "{}", glob.content);
        assert!(glob.content.contains("big.txt"), "{}", glob.content);
    });
}
