//! Gh #718: strict tool-text redaction leaves code and paths intact, a mask
//! cannot overwrite the real credential, and a read blended with an edit
//! keeps the key.
//!
//! Verifies: gh #718.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code.

use std::sync::Arc;

use lca_protocol::{Record, ToolResultStatus};
use lca_sdk::Session;
use lca_testkit::{FakeProvider, fake_usage};

const SECRET: &str = "sk-proj-1234567890abcdef";

fn tool_results(root: &std::path::Path, session: &Session) -> Vec<(ToolResultStatus, String)> {
    let store = lca_session::SessionStore::new(root.join("data"));
    let stored = store
        .session(&root.join("project"), session.id())
        .expect("reattach");
    store
        .read(&stored)
        .expect("read")
        .records
        .iter()
        .filter_map(|record| match record {
            Record::ToolResult {
                status, content, ..
            } => Some((*status, content.clone().unwrap_or_default())),
            _ => None,
        })
        .collect()
}

fn scratch(name: &str) -> std::path::PathBuf {
    let root = lca_testkit::scratch_path(name);
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(root.join("project")).expect("mkdir");
    root
}

// Verifies: gh #718 case 1 - a read then a write with the masked text is
// refused, names the line and path, and leaves the real key on disk.
#[tokio::test]
async fn a_read_then_write_with_redacted_never_overwrites_a_real_value() {
    let root = scratch("reg718-masked-write");
    let file = root.join("project/settings.txt");
    let original = format!("PORT=3000\nOPENAI_API_KEY={SECRET}\n");
    std::fs::write(&file, &original).expect("seed");
    let provider = Arc::new(
        FakeProvider::builder()
            .turn(|t| {
                t.tool_call("read", r#"{"path":"settings.txt"}"#)
                    .usage(fake_usage(10, 5, 0, 10))
            })
            .turn(|t| {
                t.tool_call(
                    "write",
                    r#"{"path":"settings.txt","content":"PORT=4000\nOPENAI_API_KEY=<redacted>\n"}"#,
                )
                .usage(fake_usage(10, 5, 0, 10))
            })
            .turn(|t| t.text("done").usage(fake_usage(10, 5, 0, 10)))
            .build(),
    );
    let session = Session::create(root.join("project"), root.join("data"), provider, "faux-1")
        .expect("session");
    session.send("change the port").await;
    assert_eq!(
        std::fs::read_to_string(&file).expect("file"),
        original,
        "the file keeps the real key and its bytes"
    );
    let results = tool_results(&root, &session);
    let write = results
        .iter()
        .find(|(status, content)| {
            *status == ToolResultStatus::Error && content.contains("Nothing was written")
        })
        .expect("the write refusal landed");
    assert!(write.1.contains("Line 2"), "{}", write.1);
    assert!(write.1.contains("settings.txt"), "{}", write.1);
}

// Verifies: gh #718 case 1 - editing the port line beside a hidden key
// succeeds and keeps both the new port and the real credential.
#[tokio::test]
async fn an_edit_beside_a_masked_value_keeps_it() {
    let root = scratch("reg718-edit-port");
    let file = root.join("project/settings.txt");
    let original = format!("PORT=3000\nOPENAI_API_KEY={SECRET}\n");
    std::fs::write(&file, &original).expect("seed");
    let provider = Arc::new(
        FakeProvider::builder()
            .turn(|t| {
                t.tool_call("read", r#"{"path":"settings.txt"}"#)
                    .usage(fake_usage(10, 5, 0, 10))
            })
            .turn(|t| {
                t.tool_call(
                    "edit",
                    r#"{"path":"settings.txt","edits":[{"oldText":"PORT=3000","newText":"PORT=4000"}]}"#,
                )
                .usage(fake_usage(10, 5, 0, 10))
            })
            .turn(|t| t.text("done").usage(fake_usage(10, 5, 0, 10)))
            .build(),
    );
    let session = Session::create(root.join("project"), root.join("data"), provider, "faux-1")
        .expect("session");
    session.send("change the port").await;
    let after = std::fs::read_to_string(&file).expect("file");
    assert!(
        after.contains("PORT=4000") && after.contains(&format!("OPENAI_API_KEY={SECRET}")),
        "the port changed and the key stayed: {after}"
    );
}

// Verifies: gh #718 case 2 - source code and paths reach the model byte for
// byte, and a glob still lists the file it names.
#[tokio::test]
async fn source_code_and_paths_reach_the_model_unchanged() {
    let root = scratch("reg718-source-paths");
    let source = concat!(
        "from './task-scheduler-service'\n",
        "let password = prompt_for_password();\n",
        "status_code = response.status_code\n",
        "const errorCode = 'ERR_MODULE_NOT_FOUND';\n",
    );
    std::fs::write(root.join("project/task-scheduler-service.ts"), source).expect("seed");
    let provider = Arc::new(
        FakeProvider::builder()
            .turn(|t| {
                t.tool_call("read", r#"{"path":"task-scheduler-service.ts"}"#)
                    .usage(fake_usage(10, 5, 0, 10))
            })
            .turn(|t| {
                t.tool_call("glob", r#"{"pattern":"*.ts"}"#)
                    .usage(fake_usage(10, 5, 0, 10))
            })
            .turn(|t| t.text("done").usage(fake_usage(10, 5, 0, 10)))
            .build(),
    );
    let session = Session::create(
        root.join("project"),
        root.join("data"),
        provider.clone(),
        "faux-1",
    )
    .expect("session");
    session.send("inspect it").await;
    let requests = provider.requests();
    let read_reply = format!("{:?}", requests[1].messages);
    for line in source.lines() {
        assert!(
            read_reply.contains(line),
            "source reached the model unchanged: {line:?} missing from {read_reply}"
        );
    }
    assert!(
        !read_reply.contains("<redacted>"),
        "ordinary source was not masked: {read_reply}"
    );
    let glob_reply = format!("{:?}", requests[2].messages);
    assert!(
        glob_reply.contains("task-scheduler-service.ts"),
        "glob listed the path unchanged: {glob_reply}"
    );
}
