//! Gh #763: a search shows paths below the project, however it was opened.
//!
//! Verifies: gh #763 - `grep` and `glob` show workspace-relative paths (and a
//! plain full path for a folder outside) even when the workspace is a Windows
//! verbatim path or opened through a link, and the shown outside path reads back.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use lca_protocol::{ToolCall, ToolResult, ToolResultStatus};
use lca_tools::{CancelFlag, NativeOps, ToolExecutor};

fn scratch(name: &str) -> PathBuf {
    lca_testkit::scratch_path(&format!("reg763-{name}"))
}

fn executor(workspace: &Path) -> ToolExecutor {
    ToolExecutor::new(
        Arc::new(NativeOps::default()),
        workspace.to_path_buf(),
        workspace.to_path_buf(),
        100_000,
        None,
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

struct Fixture {
    root: PathBuf,
    project: PathBuf,
    outside: PathBuf,
}

fn fixture(name: &str) -> Fixture {
    let root = scratch(name);
    let project = root.join("project");
    let outside = root.join("outside");
    std::fs::create_dir_all(project.join("src")).expect("mkdir src");
    std::fs::create_dir_all(&outside).expect("mkdir outside");
    std::fs::write(project.join("src/a.txt"), "needle\n").expect("write a");
    std::fs::write(outside.join("o.txt"), "needle\n").expect("write o");
    Fixture {
        root,
        project,
        outside,
    }
}

fn row(content: &str) -> &str {
    content.lines().next().unwrap_or("")
}

// Verifies: gh #763 - every row of the table shows a relative path inside the
// project and a plain (no `?`) full path outside it.
#[tokio::test]
async fn a_search_shows_paths_below_the_project() {
    let f = fixture("paths");
    assert!(f.project.starts_with(&f.root));
    // The workspace is the path as built, never resolved.
    let mut exec = executor(&f.project);

    let grep = run(
        &mut exec,
        &call("grep", serde_json::json!({"pattern": "needle"})),
    )
    .await;
    assert_eq!(grep.status, ToolResultStatus::Ok, "{}", grep.content);
    assert_eq!(
        row(&grep.content),
        "src/a.txt:1: needle",
        "{}",
        grep.content
    );

    for path in ["src", "src/a.txt"] {
        let scoped = run(
            &mut exec,
            &call(
                "grep",
                serde_json::json!({"pattern": "needle", "path": path}),
            ),
        )
        .await;
        assert_eq!(scoped.status, ToolResultStatus::Ok, "{}", scoped.content);
        assert_eq!(
            row(&scoped.content),
            "src/a.txt:1: needle",
            "path {path}: {}",
            scoped.content
        );
    }

    let outside = run(
        &mut exec,
        &call(
            "grep",
            serde_json::json!({"pattern": "needle", "path": "../outside"}),
        ),
    )
    .await;
    assert_eq!(outside.status, ToolResultStatus::Ok, "{}", outside.content);
    let shown = row(&outside.content);
    assert!(
        shown.ends_with("/outside/o.txt:1: needle"),
        "the outside row keeps its full path: {shown:?}"
    );
    assert!(!shown.contains('?'), "and no verbatim prefix: {shown:?}");

    let glob = run(
        &mut exec,
        &call("glob", serde_json::json!({"pattern": "**/*.txt"})),
    )
    .await;
    assert_eq!(glob.status, ToolResultStatus::Ok, "{}", glob.content);
    assert_eq!(row(&glob.content), "src/a.txt", "{}", glob.content);

    let glob_scoped = run(
        &mut exec,
        &call(
            "glob",
            serde_json::json!({"pattern": "*.txt", "path": "src"}),
        ),
    )
    .await;
    assert_eq!(
        glob_scoped.status,
        ToolResultStatus::Ok,
        "{}",
        glob_scoped.content
    );
    assert_eq!(
        row(&glob_scoped.content),
        "src/a.txt",
        "{}",
        glob_scoped.content
    );

    // Gh #763: the outside path grep showed reads back unchanged.
    let shown_path = shown.strip_suffix(":1: needle").expect("path:line prefix");
    let read = run(
        &mut exec,
        &call("read", serde_json::json!({"path": shown_path})),
    )
    .await;
    assert_eq!(read.status, ToolResultStatus::Ok, "{}", read.content);
    assert!(read.content.contains("needle"), "{}", read.content);
    let _ = &f.outside;
}

// Verifies: gh #763 - a project opened through a symbolic link still shows
// workspace-relative paths.
#[cfg(unix)]
#[tokio::test]
async fn a_project_opened_through_a_link_shows_the_same_paths() {
    let f = fixture("link");
    let link = f.root.join("link");
    std::os::unix::fs::symlink(&f.project, &link).expect("symlink");
    let mut exec = executor(&link);

    let grep = run(
        &mut exec,
        &call("grep", serde_json::json!({"pattern": "needle"})),
    )
    .await;
    assert_eq!(grep.status, ToolResultStatus::Ok, "{}", grep.content);
    assert_eq!(
        row(&grep.content),
        "src/a.txt:1: needle",
        "{}",
        grep.content
    );

    let scoped = run(
        &mut exec,
        &call(
            "grep",
            serde_json::json!({"pattern": "needle", "path": "src/a.txt"}),
        ),
    )
    .await;
    assert_eq!(
        row(&scoped.content),
        "src/a.txt:1: needle",
        "{}",
        scoped.content
    );

    let glob = run(
        &mut exec,
        &call("glob", serde_json::json!({"pattern": "**/*.txt"})),
    )
    .await;
    assert_eq!(row(&glob.content), "src/a.txt", "{}", glob.content);
}
