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
