//! Gh #628: **one** read-freshness tracker, session-scoped, and the gate every
//! writer asks (FR-TOOL-2, gh #117, gh #436).
//!
//! The gate used to live in two unsynchronized tables - a per-executor
//! `ReadTracker` and a process-global `READ_REGISTRY` - plus a process-wide
//! `EDIT_REQUIRES_READ` atomic. A read through one path was invisible to a write
//! through the other (the bypass), and a session's reads leaked into the next
//! session's (the false allowance). Every row here is one of the shapes the
//! issue's matrix lists, and the last one is a source walk: the class is gone
//! when no global static is left to record freshness.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code: a panic here is a failed assertion.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use lca_protocol::ToolResultStatus;
use lca_tools::{FileFreshnessTracker, NativeOps, ToolExecutor};

fn scratch(name: &str) -> PathBuf {
    lca_testkit::scratch_path(name)
}

fn executor(workspace: &Path, tracker: &Arc<FileFreshnessTracker>) -> ToolExecutor {
    let mut exec = ToolExecutor::new(
        Arc::new(NativeOps::default()),
        workspace.to_path_buf(),
        workspace.to_path_buf(),
        65536,
        Some(Duration::from_secs(120)),
    );
    exec.set_freshness(tracker.clone());
    exec
}

/// A capability engine over `workspace` sharing `tracker` - the extension side
/// of the same session (the shape `lca-ext-host` builds).
fn capabilities(ws: &Path, tracker: Arc<FileFreshnessTracker>) -> lca_tools::Capabilities {
    struct Allow;
    impl lca_permissions::PermissionPrompt for Allow {
        fn ask(&mut self, _a: &lca_permissions::Action) -> lca_permissions::Decision {
            lca_permissions::Decision::Always
        }
        fn review_proposals(&mut self, _d: &lca_permissions::ProposalDiff) -> bool {
            true
        }
    }
    let root = ws.parent().unwrap_or(ws).to_path_buf();
    let prompt: Arc<std::sync::Mutex<dyn lca_permissions::PermissionPrompt>> =
        Arc::new(std::sync::Mutex::new(Allow));
    let store = Arc::new(std::sync::Mutex::new(
        lca_permissions::GrantStore::open(&root.join("grants.json")).unwrap(),
    ));
    let mut cap = lca_tools::Capabilities::new(
        "test-extension",
        lca_tools::CapabilityGrants {
            fs: vec![
                lca_permissions::ScopeGrant::parse("workspace", lca_permissions::FsMode::ReadWrite)
                    .expect("workspace read-write is a valid grant"),
            ],
            fs_declared: true,
            ..Default::default()
        },
        lca_permissions::ScopeRoots {
            workspace: ws.to_path_buf(),
            private: root.join("private"),
            home_config: root.join("config"),
            temp: root.join("tmp"),
            state_dir: root.join("data"),
        },
        prompt,
        store,
        ws.to_path_buf(),
        None,
    );
    cap.set_freshness(tracker);
    cap
}

fn call(name: &str, args: serde_json::Value) -> lca_protocol::ToolCall {
    lca_protocol::ToolCall {
        call_id: "c1".to_string(),
        name: name.to_string(),
        arguments: args.to_string(),
        parent_call_id: None,
    }
}

async fn run(exec: &mut ToolExecutor, call: &lca_protocol::ToolCall) -> lca_protocol::ToolResult {
    exec.execute(call, &mut |_| {}, &lca_tools::CancelFlag::new())
        .await
}

fn edit_call(path: &str) -> lca_protocol::ToolCall {
    call(
        "edit",
        serde_json::json!({
            "path": path,
            "edits": [{"oldText": "alpha", "newText": "beta"}]
        }),
    )
}

// Verifies: FR-TOOL-2 (a read then an edit is allowed)
#[tokio::test]
async fn reading_then_editing_is_allowed() {
    let ws = scratch("fresh-628-read-edit");
    std::fs::write(ws.join("a.txt"), "alpha\n").unwrap();
    let tracker = Arc::new(FileFreshnessTracker::new(true));
    let mut exec = executor(&ws, &tracker);

    let read = run(
        &mut exec,
        &call("read", serde_json::json!({"path": "a.txt"})),
    )
    .await;
    assert_eq!(read.status, ToolResultStatus::Ok, "{read:?}");
    let edited = run(&mut exec, &edit_call("a.txt")).await;
    assert_eq!(edited.status, ToolResultStatus::Ok, "{edited:?}");
    assert_eq!(std::fs::read_to_string(ws.join("a.txt")).unwrap(), "beta\n");
}

// Verifies: FR-TOOL-2 (an edit with no read is refused, and the copy says what
// to do about it)
#[tokio::test]
async fn editing_without_a_read_is_refused() {
    let ws = scratch("fresh-628-no-read");
    std::fs::write(ws.join("a.txt"), "alpha\n").unwrap();
    let tracker = Arc::new(FileFreshnessTracker::new(true));
    let mut exec = executor(&ws, &tracker);

    let edited = run(&mut exec, &edit_call("a.txt")).await;
    assert_eq!(edited.status, ToolResultStatus::Error);
    assert!(
        edited.content.contains("Read it again before editing"),
        "the pinned sentence names the remedy: {}",
        edited.content
    );
    assert_eq!(
        std::fs::read_to_string(ws.join("a.txt")).unwrap(),
        "alpha\n",
        "a refusal writes nothing"
    );
}

// Verifies: gh #628 (**the bypass this issue is about**) - a read through a
// capability path authorises the built-in `edit`, because both ask the same
// tracker. Before this, `fs_read` recorded in neither table and the edit was
// refused as "never read".
#[tokio::test]
async fn a_read_through_a_capability_path_authorises_the_built_in_edit() {
    let ws = scratch("fresh-628-capability");
    std::fs::write(ws.join("a.txt"), "alpha\n").unwrap();
    let tracker = Arc::new(FileFreshnessTracker::new(true));
    let mut exec = executor(&ws, &tracker);
    let cap = capabilities(&ws, tracker.clone());

    let bytes = cap.fs_read("workspace", "a.txt").expect("fs_read");
    assert_eq!(bytes, b"alpha\n");
    assert!(
        tracker.is_fresh(&ws.join("a.txt"), &bytes),
        "the capability read is an observation the tracker holds"
    );

    let edited = run(&mut exec, &edit_call("a.txt")).await;
    assert_eq!(
        edited.status,
        ToolResultStatus::Ok,
        "the capability read unlocks the built-in edit: {edited:?}"
    );
    assert_eq!(std::fs::read_to_string(ws.join("a.txt")).unwrap(), "beta\n");
}

// Verifies: gh #628 - and the other direction: a built-in `read` then an
// extension `fs_write` is allowed, which the old global table failed because the
// built-in path never wrote it in production sessions (gh #436's shape).
#[tokio::test]
async fn a_built_in_read_authorises_a_capability_write() {
    let ws = scratch("fresh-628-reverse");
    std::fs::write(ws.join("a.txt"), "alpha\n").unwrap();
    let tracker = Arc::new(FileFreshnessTracker::new(true));
    let mut exec = executor(&ws, &tracker);
    let cap = capabilities(&ws, tracker.clone());

    let read = run(
        &mut exec,
        &call("read", serde_json::json!({"path": "a.txt"})),
    )
    .await;
    assert_eq!(read.status, ToolResultStatus::Ok);
    cap.fs_write("workspace", "a.txt", b"gamma\n")
        .expect("the built-in read unlocks the extension write");
    assert_eq!(
        std::fs::read_to_string(ws.join("a.txt")).unwrap(),
        "gamma\n"
    );
}

// Verifies: gh #628 - a `write` is an observation: the model wrote the bytes, so
// its next `edit` is allowed.
#[tokio::test]
async fn writing_then_editing_is_allowed() {
    let ws = scratch("fresh-628-write-edit");
    let tracker = Arc::new(FileFreshnessTracker::new(true));
    let mut exec = executor(&ws, &tracker);

    let wrote = run(
        &mut exec,
        &call(
            "write",
            serde_json::json!({"path": "a.txt", "content": "alpha\n"}),
        ),
    )
    .await;
    assert_eq!(wrote.status, ToolResultStatus::Ok, "{wrote:?}");
    let edited = run(&mut exec, &edit_call("a.txt")).await;
    assert_eq!(edited.status, ToolResultStatus::Ok, "{edited:?}");
}

// Verifies: gh #628 - **`write` asks the gate too.** It used to clobber whatever
// was on disk with no check at all, so a model could destroy a file it had never
// read.
#[tokio::test]
async fn writing_over_an_unread_file_is_refused() {
    let ws = scratch("fresh-628-write-gate");
    std::fs::write(ws.join("a.txt"), "someone else's work\n").unwrap();
    let tracker = Arc::new(FileFreshnessTracker::new(true));
    let mut exec = executor(&ws, &tracker);

    let wrote = run(
        &mut exec,
        &call(
            "write",
            serde_json::json!({"path": "a.txt", "content": "clobbered\n"}),
        ),
    )
    .await;
    assert_eq!(wrote.status, ToolResultStatus::Error, "{wrote:?}");
    assert!(
        wrote.content.contains("Read it again before editing"),
        "{}",
        wrote.content
    );
    assert_eq!(
        std::fs::read_to_string(ws.join("a.txt")).unwrap(),
        "someone else's work\n",
        "nothing was overwritten"
    );
}

// Verifies: gh #628 - creating a file is never gated: there is nothing to be
// stale against, and refusing would break every writer that creates files.
#[tokio::test]
async fn writing_a_new_file_is_allowed() {
    let ws = scratch("fresh-628-write-new");
    let tracker = Arc::new(FileFreshnessTracker::new(true));
    let mut exec = executor(&ws, &tracker);
    let wrote = run(
        &mut exec,
        &call(
            "write",
            serde_json::json!({"path": "new.txt", "content": "fresh\n"}),
        ),
    )
    .await;
    assert_eq!(wrote.status, ToolResultStatus::Ok, "{wrote:?}");
}

// Verifies: gh #628 - a file changed on disk after the read is refused, and the
// copy names the staleness rather than a bare protocol reason.
#[tokio::test]
async fn a_file_changed_after_the_read_is_refused() {
    let ws = scratch("fresh-628-changed");
    std::fs::write(ws.join("a.txt"), "alpha\n").unwrap();
    let tracker = Arc::new(FileFreshnessTracker::new(true));
    let mut exec = executor(&ws, &tracker);
    run(
        &mut exec,
        &call("read", serde_json::json!({"path": "a.txt"})),
    )
    .await;

    std::fs::write(ws.join("a.txt"), "alpha changed by someone else\n").unwrap();
    let edited = run(&mut exec, &edit_call("a.txt")).await;
    assert_eq!(edited.status, ToolResultStatus::Error);
    assert!(
        edited.content.contains("changed since it was last read"),
        "{}",
        edited.content
    );
    assert_eq!(
        std::fs::read_to_string(ws.join("a.txt")).unwrap(),
        "alpha changed by someone else\n"
    );
}

// Verifies: gh #628 - **session scoping**: one session's read does not authorise
// another session's edit. Two executors are the two sessions of an SDK embedding;
// the second has its own tracker here rather than the leaked global.
#[tokio::test]
async fn two_sessions_do_not_share_reads() {
    let ws = scratch("fresh-628-two-sessions");
    std::fs::write(ws.join("a.txt"), "alpha\n").unwrap();
    let first = Arc::new(FileFreshnessTracker::new(true));
    let second = Arc::new(FileFreshnessTracker::new(true));
    let mut one = executor(&ws, &first);
    let mut two = executor(&ws, &second);

    run(
        &mut one,
        &call("read", serde_json::json!({"path": "a.txt"})),
    )
    .await;
    let edited = run(&mut two, &edit_call("a.txt")).await;
    assert_eq!(
        edited.status,
        ToolResultStatus::Error,
        "the read belongs to the session that made it: {edited:?}"
    );
    assert!(edited.content.contains("never read this session"));
}

// Verifies: gh #628 - and the gate **value** is per session too: turning it off
// for one session must not turn it off for the process.
#[tokio::test]
async fn the_gate_value_is_per_session() {
    let ws = scratch("fresh-628-gate-scope");
    std::fs::write(ws.join("a.txt"), "alpha\n").unwrap();
    let lenient = Arc::new(FileFreshnessTracker::new(false));
    let strict = Arc::new(FileFreshnessTracker::new(true));
    let mut off = executor(&ws, &lenient);
    let mut on = executor(&ws, &strict);

    let blind = run(&mut off, &edit_call("a.txt")).await;
    assert_eq!(
        blind.status,
        ToolResultStatus::Ok,
        "gate off for this session only: {blind:?}"
    );
    // The strict session still refuses a file it has not read.
    std::fs::write(ws.join("b.txt"), "alpha\n").unwrap();
    let refused = run(
        &mut on,
        &call(
            "edit",
            serde_json::json!({"path": "b.txt", "edits": [{"oldText": "alpha", "newText": "beta"}]}),
        ),
    )
    .await;
    assert_eq!(refused.status, ToolResultStatus::Error);
    assert!(
        strict.require_read(),
        "the other session's setting is untouched"
    );
    assert!(!lenient.require_read());
}

// Verifies: gh #628 - a read that shows the model **nothing** is not an
// observation: `read(offset: 99999)` answers "beyond end of file" and leaves the
// file unread.
#[tokio::test]
async fn reading_past_the_end_does_not_mark_the_file_fresh() {
    let ws = scratch("fresh-628-offset");
    std::fs::write(ws.join("a.txt"), "alpha\n").unwrap();
    let tracker = Arc::new(FileFreshnessTracker::new(true));
    let mut exec = executor(&ws, &tracker);

    let read = run(
        &mut exec,
        &call(
            "read",
            serde_json::json!({"path": "a.txt", "offset": 99999}),
        ),
    )
    .await;
    assert_eq!(read.status, ToolResultStatus::Error);
    let edited = run(&mut exec, &edit_call("a.txt")).await;
    assert_eq!(
        edited.status,
        ToolResultStatus::Error,
        "nothing was shown, so nothing may be edited: {edited:?}"
    );
}

// Verifies: gh #628 - a first line too long to show is a placeholder, not an
// observation.
#[tokio::test]
async fn an_unshowable_first_line_does_not_mark_the_file_fresh() {
    let ws = scratch("fresh-628-huge-line");
    let huge = "x".repeat(80_000);
    std::fs::write(ws.join("a.txt"), format!("{huge}\n")).unwrap();
    let tracker = Arc::new(FileFreshnessTracker::new(true));
    let mut exec = executor(&ws, &tracker);

    let read = run(
        &mut exec,
        &call("read", serde_json::json!({"path": "a.txt"})),
    )
    .await;
    assert!(
        read.content.contains("exceeds"),
        "the placeholder path: {}",
        read.content
    );
    let edited = run(&mut exec, &edit_call("a.txt")).await;
    assert_eq!(edited.status, ToolResultStatus::Error);
}

// Verifies: gh #628 (the structural half) - **no global static records
// freshness**. The defect class is "two tables", so the guard is a source walk
// over the crate: the old names and the global shapes they were built from must
// be gone, not merely unused in one path.
#[test]
fn no_global_static_records_freshness() {
    fn rust_files(dir: &Path, out: &mut Vec<PathBuf>) {
        let Ok(entries) = std::fs::read_dir(dir) else {
            return;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                rust_files(&path, out);
            } else if path.extension().is_some_and(|ext| ext == "rs") {
                out.push(path);
            }
        }
    }
    let src = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut files = Vec::new();
    rust_files(&src, &mut files);
    assert!(!files.is_empty(), "the crate's sources are where expected");
    for file in files {
        let text = std::fs::read_to_string(&file).unwrap();
        // Code, not prose: the doc comment beside the tracker *names* the old
        // globals to explain what replaced them, and a guard that cannot tell a
        // description from a declaration is a guard people delete.
        let code: String = text
            .lines()
            .filter(|line| !line.trim_start().starts_with("//"))
            .collect::<Vec<_>>()
            .join("\n");
        for banned in [
            "READ_REGISTRY",
            "EDIT_REQUIRES_READ",
            "reset_read_registry",
            "fn note_read",
            "fn has_fresh_read",
            "OnceLock<Mutex<HashMap",
        ] {
            assert!(
                !code.contains(banned),
                "{} still names `{banned}`: freshness belongs to the session's \
                 tracker, not to a process-global table (gh #628)",
                file.display()
            );
        }
    }
}

// Verifies: gh #628 - the executor's tracker is what the extension host is
// handed, so a caller cannot accidentally give the two sides different objects.
#[test]
fn the_executor_hands_out_its_own_tracker() {
    let ws = scratch("fresh-628-handout");
    let exec = executor(&ws, &Arc::new(FileFreshnessTracker::new(true)));
    let handed = exec.freshness();
    handed.observe(&ws.join("a.txt"), b"alpha\n");
    assert!(
        exec.freshness().is_fresh(&ws.join("a.txt"), b"alpha\n"),
        "the same instance, not a copy"
    );
}
