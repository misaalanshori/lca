//! Gh #718: a write can never replace a hidden credential with `<redacted>`,
//! through the built-in `write`, the extension `fs_write`, or a masked `edit`.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use lca_protocol::{CapabilityError, ToolCall, ToolResultStatus};
use lca_tools::{CancelFlag, NativeOps, ToolExecutor};

const SECRET: &str = "sk-proj-1234567890abcdef";

fn executor(root: &std::path::Path) -> ToolExecutor {
    let mut exec = ToolExecutor::new(
        Arc::new(NativeOps::default()),
        root.to_path_buf(),
        root.to_path_buf(),
        65536,
        Some(Duration::from_secs(10)),
    );
    exec.set_edit_requires_read(false);
    exec
}

fn call(name: &str, args: serde_json::Value) -> ToolCall {
    ToolCall {
        call_id: "c1".to_string(),
        name: name.to_string(),
        arguments: args.to_string(),
        parent_call_id: None,
    }
}

async fn run(exec: &mut ToolExecutor, call: &ToolCall) -> lca_protocol::ToolResult {
    exec.execute(call, &mut |_| {}, &CancelFlag::new()).await
}

// Verifies: gh #718 - each row of the write-guard table: a lost hidden value
// with a mask is refused (file byte-identical, message names line/path); a
// literal `<redacted>` file, a key line deleted without a mask, a restored key,
// and a new file with a mask are all written; and deletion plus a mask
// elsewhere refuses because it looks the same as case 1.
#[tokio::test]
async fn a_write_that_would_lose_a_hidden_value_is_refused() {
    let root = lca_testkit::scratch_path("lca-masked-write-718");
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).expect("mkdir");
    let mut exec = executor(&root);

    // Case 1: the key is gone, a mask is there.
    let old = format!("PORT=3000\nOPENAI_API_KEY={SECRET}\n");
    std::fs::write(root.join("case1.txt"), &old).expect("seed");
    let masked = "PORT=4000\nOPENAI_API_KEY=<redacted>\n";
    let result = run(
        &mut exec,
        &call(
            "write",
            serde_json::json!({"path": "case1.txt", "content": masked}),
        ),
    )
    .await;
    assert_eq!(result.status, ToolResultStatus::Error);
    assert!(result.content.contains("Line 2"), "{}", result.content);
    assert!(result.content.contains("case1.txt"), "{}", result.content);
    assert_eq!(
        std::fs::read_to_string(root.join("case1.txt")).expect("file"),
        old,
        "a refusal leaves the file byte-identical"
    );

    // A file with literal `<redacted>` and no credential is written.
    let literal = "config = <redacted>\n";
    std::fs::write(root.join("literal.txt"), literal).expect("seed");
    let result = run(
        &mut exec,
        &call(
            "write",
            serde_json::json!({"path": "literal.txt", "content": "config = <redacted>\nchanged = true\n"}),
        ),
    )
    .await;
    assert_eq!(result.status, ToolResultStatus::Ok, "{}", result.content);
    assert_eq!(
        std::fs::read_to_string(root.join("literal.txt")).expect("file"),
        "config = <redacted>\nchanged = true\n"
    );

    // The key line deleted on purpose, no mask in the new text, is written.
    let old = format!("PORT=3000\nOPENAI_API_KEY={SECRET}\n");
    std::fs::write(root.join("deleted.txt"), &old).expect("seed");
    let result = run(
        &mut exec,
        &call(
            "write",
            serde_json::json!({"path": "deleted.txt", "content": "PORT=4000\n"}),
        ),
    )
    .await;
    assert_eq!(result.status, ToolResultStatus::Ok, "{}", result.content);
    assert_eq!(
        std::fs::read_to_string(root.join("deleted.txt")).expect("file"),
        "PORT=4000\n"
    );

    // The real key restored from the user's message, masks elsewhere.
    let old = format!("PORT=3000\nOPENAI_API_KEY={SECRET}\n");
    std::fs::write(root.join("restored.txt"), &old).expect("seed");
    let restored = format!("PORT=4000\nOPENAI_API_KEY={SECRET}\nother=<redacted>\n");
    let result = run(
        &mut exec,
        &call(
            "write",
            serde_json::json!({"path": "restored.txt", "content": restored}),
        ),
    )
    .await;
    assert_eq!(result.status, ToolResultStatus::Ok, "{}", result.content);
    assert_eq!(
        std::fs::read_to_string(root.join("restored.txt")).expect("file"),
        restored
    );

    // A new file that contains `<redacted>` is written.
    let result = run(
        &mut exec,
        &call(
            "write",
            serde_json::json!({"path": "new.txt", "content": "x=<redacted>\n"}),
        ),
    )
    .await;
    assert_eq!(result.status, ToolResultStatus::Ok, "{}", result.content);
    assert_eq!(
        std::fs::read_to_string(root.join("new.txt")).expect("file"),
        "x=<redacted>\n"
    );

    // Key line deleted and `<redacted>` elsewhere: refused too.
    let old = format!("PORT=3000\nOPENAI_API_KEY={SECRET}\n");
    std::fs::write(root.join("elsewhere.txt"), &old).expect("seed");
    let result = run(
        &mut exec,
        &call(
            "write",
            serde_json::json!({"path": "elsewhere.txt", "content": "PORT=4000\nnote=<redacted>\n"}),
        ),
    )
    .await;
    assert_eq!(result.status, ToolResultStatus::Error);
    assert!(result.content.contains("Line 2"), "{}", result.content);
    assert_eq!(
        std::fs::read_to_string(root.join("elsewhere.txt")).expect("file"),
        old
    );
}

struct Allow;
impl lca_permissions::PermissionPrompt for Allow {
    fn ask(&mut self, _a: &lca_permissions::Action) -> lca_permissions::Decision {
        lca_permissions::Decision::Always
    }
    fn review_proposals(&mut self, _d: &lca_permissions::ProposalDiff) -> bool {
        true
    }
}

fn capabilities(
    tag: &str,
) -> (
    std::path::PathBuf,
    Arc<lca_tools::Capabilities>,
    Arc<lca_tools::FileFreshnessTracker>,
) {
    let root = std::env::temp_dir().join(format!("lca-718-fs-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    for dir in ["workspace", "private", "config", "data", "tmp"] {
        std::fs::create_dir_all(root.join(dir)).unwrap();
    }
    let prompt: Arc<Mutex<dyn lca_permissions::PermissionPrompt>> = Arc::new(Mutex::new(Allow));
    let store = Arc::new(Mutex::new(
        lca_permissions::GrantStore::open(&root.join("grants.json")).unwrap(),
    ));
    let tracker = Arc::new(lca_tools::FileFreshnessTracker::new(true));
    let mut cap = lca_tools::Capabilities::new(
        "hash-edit",
        lca_tools::CapabilityGrants {
            fs: vec![
                lca_permissions::ScopeGrant::parse("workspace", lca_permissions::FsMode::ReadWrite)
                    .expect("valid grant"),
            ],
            fs_declared: true,
            ..Default::default()
        },
        lca_permissions::ScopeRoots {
            workspace: root.join("workspace"),
            private: root.join("private"),
            home_config: root.join("config"),
            temp: root.join("tmp"),
            state_dir: root.join("data"),
        },
        prompt,
        store,
        root.join("workspace"),
        None,
    );
    cap.set_freshness(tracker.clone());
    (root, Arc::new(cap), tracker)
}

// Verifies: gh #718 - the extension `fs_write` refuses the same masked
// overwrite with `CapabilityError::Permission`, leaves the file untouched,
// and still allows a literal `<redacted>` file.
#[test]
fn an_extension_write_is_guarded_too() {
    let (root, cap, _tracker) = capabilities("guard");
    let path = root.join("workspace/target.txt");
    let old = format!("PORT=3000\nOPENAI_API_KEY={SECRET}\n");
    std::fs::write(&path, &old).unwrap();
    cap.fs_read("workspace", "target.txt").expect("read");
    let err = cap
        .fs_write(
            "workspace",
            "target.txt",
            b"PORT=4000\nOPENAI_API_KEY=<redacted>\n",
        )
        .expect_err("masked overwrite refused");
    assert!(
        matches!(&err, CapabilityError::Permission(detail) if detail.contains("Line 2") && detail.contains("target.txt")),
        "wrong variant or message: {err:?}"
    );
    assert_eq!(std::fs::read_to_string(&path).unwrap(), old);

    // A new file whose text contains `<redacted>` has no prior value to lose.
    cap.fs_write("workspace", "literal.txt", b"x=<redacted>\n")
        .expect("literal mask in a new file lands");
    let _ = std::fs::remove_dir_all(&root);
}

// Verifies: gh #718 - an edit whose oldText carries a mask and matches nothing
// says why and how to proceed, while an exact match on a real `<redacted>`
// file still edits.
#[tokio::test]
async fn edit_with_redacted_in_old_text_says_it_matches_nothing_and_names_the_reason() {
    let root = lca_testkit::scratch_path("lca-masked-edit-718");
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).expect("mkdir");
    let file = root.join("settings.txt");
    let old = format!("PORT=3000\nOPENAI_API_KEY={SECRET}\n");
    std::fs::write(&file, &old).expect("seed");
    let mut exec = executor(&root);

    let result = run(
        &mut exec,
        &call(
            "edit",
            serde_json::json!({
                "path": "settings.txt",
                "oldText": "OPENAI_API_KEY=<redacted>",
                "newText": "OPENAI_API_KEY=<redacted>"
            }),
        ),
    )
    .await;
    assert_eq!(result.status, ToolResultStatus::Error);
    assert!(
        result.content.contains("<redacted>")
            && result.content.contains("matches nothing in settings.txt")
            && result.content.contains("Leave that line out"),
        "{}",
        result.content
    );
    assert_eq!(std::fs::read_to_string(&file).expect("file"), old);

    // Exact match editing of a real `<redacted>` file still works.
    std::fs::write(&file, "x=<redacted>\ny=1\n").expect("seed literal");
    let result = run(
        &mut exec,
        &call(
            "edit",
            serde_json::json!({
                "path": "settings.txt",
                "oldText": "y=1",
                "newText": "y=2"
            }),
        ),
    )
    .await;
    assert_eq!(result.status, ToolResultStatus::Ok, "{}", result.content);
    assert_eq!(
        std::fs::read_to_string(&file).expect("file"),
        "x=<redacted>\ny=2\n"
    );
}
