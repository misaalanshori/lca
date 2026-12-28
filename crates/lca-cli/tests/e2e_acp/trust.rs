//! Gh #716: `--approve` and `--no-approve` reach an editor session's one grant
//! store, so the project's rules load and its actions trust accordingly.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use super::*;

fn write_project_fixture(box_: &Sandbox) {
    let project = box_.project();
    std::fs::write(project.join("AGENTS.md"), "RULE-716\n").expect("AGENTS.md");
    let skill = project.join(".lca/skills/skill716/SKILL.md");
    std::fs::create_dir_all(skill.parent().expect("skill dir")).expect("mkdir skill");
    std::fs::write(
        &skill,
        "---\nname: skill716\ndescription: skill716-marker\n---\nSkill body.\n",
    )
    .expect("skill");
}

// Verifies: gh #716 - `lca acp --approve` loads the project's rules and skill
// and a workspace command runs without a permission request.
#[test]
fn approve_loads_project_rules_in_an_editor_session() {
    let runtime = rt();
    let mock = runtime.block_on(start_mock(vec![
        Reply::Sse(sse_tool_call("shell", r#"{"command":"echo approved-716"}"#)),
        Reply::Sse(sse_text("done")),
    ]));
    let box_ = sandbox("716-acp-approve");
    write_project_fixture(&box_);
    let mut client = AcpClient::spawn(&box_, &mock, &["--approve", "--allow-host", "127.0.0.1"]);
    client.initialize();
    let session_id = client.new_session(&box_);
    let prompt = client.request(
        "session/prompt",
        json!({
            "sessionId": session_id,
            "prompt": [{"type": "text", "text": "run it"}]
        }),
    );
    let done = client.response(prompt);
    assert_eq!(
        done["result"]["stopReason"], "end_turn",
        "the approved workspace command completed: {done}"
    );
    assert!(
        !client
            .seen
            .iter()
            .any(|record| record.get("method") == Some(&json!("session/request_permission"))),
        "no permission question under --approve: {:?}",
        client.seen
    );
    let body = mock.bodies().join("\n");
    assert!(
        body.contains("RULE-716"),
        "AGENTS.md reached the model: {body}"
    );
    assert!(
        body.contains("skill716"),
        "project skill reached the model: {body}"
    );
    let (status, _) = client.finish();
    assert!(status.success());
}

// Verifies: gh #716 - `lca acp --no-approve` withholds stored trust: no
// project rules or skills, and a workspace command asks.
#[test]
fn no_approve_withholds_stored_trust_in_an_editor_session() {
    let runtime = rt();
    let mock = runtime.block_on(start_mock(vec![
        Reply::Sse(sse_tool_call("shell", r#"{"command":"echo should-ask"}"#)),
        Reply::Sse(sse_text("done")),
    ]));
    let box_ = sandbox("716-acp-no-approve");
    write_project_fixture(&box_);
    box_.approve_loopback_net(json!({}));
    let mut client = AcpClient::spawn(&box_, &mock, &["--no-approve"]);
    client.initialize();
    let session_id = client.new_session(&box_);
    let prompt = client.request(
        "session/prompt",
        json!({
            "sessionId": session_id,
            "prompt": [{"type": "text", "text": "run it"}]
        }),
    );
    let permission = client
        .wait_for(|record| record.get("method") == Some(&json!("session/request_permission")));
    client.write(&json!({
        "jsonrpc": "2.0",
        "id": permission["id"],
        "result": {"outcome": {"outcome": "selected", "optionId": "reject-once"}}
    }));
    let _ = client.response(prompt);
    let body = mock.bodies().join("\n");
    assert!(!body.contains("RULE-716"), "no AGENTS.md: {body}");
    assert!(!body.contains("skill716"), "no project skill: {body}");
    let (status, _) = client.finish();
    assert!(status.success());
}
