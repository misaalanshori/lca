//! Gh #159: an oversized tool output's spill sidecar and displayed text both
//! carry the redacted value, so a secret cannot bypass the record via the
//! full-output attachment.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code: a panic here is a failed assertion.

use std::sync::Arc;
use std::time::Duration;

use lca_protocol::{ToolCall, ToolResultStatus};
use lca_tools::{CancelFlag, NativeOps, ToolExecutor};

// Verifies: gh #159 - the spilled attachment is redacted by the same engine
// and the result's content/attachment hash agree with the masked bytes.
#[tokio::test]
async fn spilled_full_output_is_redacted_before_it_is_written() {
    let root = lca_testkit::scratch_path("lca-spill-redaction-159");
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).expect("mkdir");
    let secret = "sk-proj-1234567890abcdef";
    let mut body = format!("before OPENAI_API_KEY={secret} after\n");
    for i in 0..200 {
        body.push_str(&format!("line {i} padding padding padding\n"));
    }
    std::fs::write(root.join("big.txt"), &body).expect("fixture");
    let spill = root.join("attachments");
    let mut exec = ToolExecutor::new(
        Arc::new(NativeOps::default()),
        root.clone(),
        root.clone(),
        128,
        Some(Duration::from_secs(10)),
    );
    exec.set_spill_dir(Some(spill.clone()));
    let call = ToolCall {
        call_id: "c1".to_string(),
        name: "read".to_string(),
        arguments: r#"{"path":"big.txt"}"#.to_string(),
        parent_call_id: None,
    };
    let result = exec.execute(&call, &mut |_| {}, &CancelFlag::new()).await;
    assert_eq!(result.status, ToolResultStatus::Ok);
    assert!(result.truncated, "fixture must spill");
    assert!(
        !result.content.contains(secret),
        "displayed text must not carry the secret: {}",
        result.content
    );
    let hash = result
        .extras
        .get("attachment")
        .expect("spill hash in extras");
    let spilled = std::fs::read_to_string(spill.join(hash)).expect("spill file");
    assert!(
        !spilled.contains(secret) && spilled.contains("OPENAI_API_KEY=<redacted>"),
        "spill file is masked"
    );
    assert!(
        spilled.contains("line 199"),
        "the rest of the output survives"
    );
}

// Verifies: gh #718 - a spill over the old 1 MiB redaction budget is saved
// whole, its stated size matches the attachment, and the hidden count rides
// the structured extras for the core to tell the model about.
#[tokio::test]
async fn a_spill_over_one_mebibyte_is_saved_whole() {
    let root = lca_testkit::scratch_path("lca-spill-complete-718");
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).expect("mkdir");
    let secret = "sk-proj-1234567890abcdef";
    let mut body = format!("before OPENAI_API_KEY={secret} after\n");
    let mut i = 0usize;
    while body.len() < 1_200_000 {
        body.push_str(&format!("line {i} padding padding padding\n"));
        i += 1;
    }
    body.push_str("END-MARKER-718\n");
    std::fs::write(root.join("big.txt"), &body).expect("fixture");
    let spill = root.join("attachments");
    let mut exec = ToolExecutor::new(
        Arc::new(NativeOps::default()),
        root.clone(),
        root.clone(),
        1024,
        Some(Duration::from_secs(10)),
    );
    exec.set_spill_dir(Some(spill.clone()));
    let call = ToolCall {
        call_id: "c1".to_string(),
        name: "read".to_string(),
        arguments: r#"{"path":"big.txt"}"#.to_string(),
        parent_call_id: None,
    };
    let result = exec.execute(&call, &mut |_| {}, &CancelFlag::new()).await;
    assert_eq!(result.status, ToolResultStatus::Ok);
    assert!(result.truncated, "the display is truncated and spilled");
    assert_eq!(
        result.extras.get("redacted").map(String::as_str),
        Some("1"),
        "the hidden count rides extras"
    );
    assert!(!result.content.contains(secret));
    let hash = result
        .extras
        .get("attachment")
        .expect("spill hash in extras");
    let spilled = std::fs::read_to_string(spill.join(hash)).expect("spill file");
    assert!(spilled.len() > 1024 * 1024, "the spill keeps >1 MiB");
    assert!(spilled.contains("before OPENAI_API_KEY=<redacted> after"));
    assert!(spilled.ends_with("END-MARKER-718\n"));
    assert!(!spilled.contains(secret));
    assert!(
        result
            .content
            .contains(&format!("[full output: {} bytes", spilled.len())),
        "the stated size matches the saved attachment: {}",
        result.content
    );
}

// Verifies: gh #718 - a secret crossing the 500-character grep line cut is
// masked before the line is shortened, so its start never reaches the model.
#[tokio::test]
async fn a_grep_line_cut_masks_a_secret_that_crosses_the_cut() {
    let root = lca_testkit::scratch_path("lca-spill-grep-cut-718");
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).expect("mkdir");
    let value = format!("a1{}", "b2".repeat(300));
    let first_twelve = &value[..12];
    std::fs::write(
        root.join("secret.json"),
        format!("{{\"client_secret\":\"{value}\",\"model\":\"m\"}}\n"),
    )
    .expect("fixture");
    let mut exec = ToolExecutor::new(
        Arc::new(NativeOps::default()),
        root.clone(),
        root.clone(),
        4096,
        Some(Duration::from_secs(10)),
    );
    exec.set_spill_dir(Some(root.join("attachments")));
    let call = ToolCall {
        call_id: "c1".to_string(),
        name: "grep".to_string(),
        arguments: r#"{"pattern":"client_secret","path":"secret.json"}"#.to_string(),
        parent_call_id: None,
    };
    let result = exec.execute(&call, &mut |_| {}, &CancelFlag::new()).await;
    assert_eq!(result.status, ToolResultStatus::Ok);
    assert!(result.content.contains("<redacted>"), "{}", result.content);
    assert!(
        !result.content.contains(first_twelve),
        "the first 12 characters of the value must not leak: {}",
        result.content
    );
}
