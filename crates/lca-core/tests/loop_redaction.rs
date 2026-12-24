//! Gh #159: a tool result carrying a credential persists masked in the session
//! log, the live event and the next model request carry the same masked text,
//! and user/assistant messages keep their own documented boundary.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code: a panic here is a failed assertion.
mod common;

use common::*;
use lca_core::TurnEvent;
use lca_protocol::{Record, ToolResultStatus};
use lca_session::ViewMode;
use lca_testkit::{FakeProvider, fake_usage};

const SECRET: &str = "sk-proj-1234567890abcdef";

// Verifies: gh #159 acceptance exactly - a tool returning
// `OPENAI_API_KEY=sk-proj-1234567890abcdef` persists the masked value with the
// surrounding text intact, the live ToolFinished event and next request replay
// the same masked text, and the raw log has no secret.
#[tokio::test]
async fn a_turn_persists_a_redacted_tool_result_and_replays_it_masked() {
    let provider = FakeProvider::builder()
        .turn(|t| {
            t.tool_call("skill", r#"{"name":"env"}"#)
                .usage(fake_usage(100, 20, 0, 100))
        })
        .turn(|t| t.text("done").usage(fake_usage(200, 30, 100, 100)))
        .build();
    let mut h = harness("tool-redaction-159", provider, default_config());
    // The `skill` tool returns a loaded body verbatim through ToolResult::ok
    // (not the spill builder), so this row exercises the core write boundary
    // rather than the tools-side spill redaction.
    let skills = h.root.join("skills");
    let skill_dir = skills.join("env");
    std::fs::create_dir_all(&skill_dir).expect("mkdir skill");
    std::fs::write(
        skill_dir.join("SKILL.md"),
        format!("name: env\ndescription: env fixture\n---\nbefore OPENAI_API_KEY={SECRET} after\n"),
    )
    .expect("write fixture");
    h.config.skills_roots.user = skills;
    let mut sink = CollectingSink::default();
    let mut prompt = Prompt {
        answers: vec![],
        asked: vec![],
    };

    let outcome = turn(&mut h, "load env skill", &mut sink, &mut prompt).await;
    assert_eq!(outcome.status, lca_core::TurnStatus::Ok);

    // The live ToolFinished event already carries the redacted text.
    let live = sink
        .events
        .iter()
        .find_map(|event| match event {
            TurnEvent::ToolFinished(result) if result.status == ToolResultStatus::Ok => {
                result.content.clone().into()
            }
            _ => None,
        })
        .expect("tool finished event");
    assert!(
        live.contains("OPENAI_API_KEY=<redacted>")
            && live.contains("before ")
            && live.contains(" after"),
        "live event keeps surrounding text and masks the value: {live}"
    );
    assert!(!live.contains(SECRET), "live event leaked the key: {live}");

    // The persisted record is masked; reading the raw log file agrees.
    let read = h
        .store
        .read_with(&h.session, ViewMode::Display)
        .expect("read log");
    let persisted = read
        .records
        .iter()
        .find_map(|record| match record {
            Record::ToolResult { content, .. } => content.clone(),
            _ => None,
        })
        .expect("tool-result record");
    assert!(
        persisted.contains("OPENAI_API_KEY=<redacted>"),
        "persisted record is masked: {persisted}"
    );
    assert!(
        !persisted.contains(SECRET),
        "persisted record leaked: {persisted}"
    );
    let on_disk = std::fs::read_to_string(h.session.log_path()).expect("raw log");
    assert!(
        !on_disk.contains(SECRET) && on_disk.contains("OPENAI_API_KEY=<redacted>"),
        "log.jsonl carries only the masked value:\n{on_disk}"
    );

    // The next provider request replays the persisted masked record.
    let request = h.provider.last_request().expect("request recorded");
    let replayed = request
        .messages
        .iter()
        .filter(|message| message.tool_call_id.as_deref() == Some("call-0"))
        .map(|message| format!("{:?}", message.content))
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        replayed.contains("OPENAI_API_KEY=<redacted>") && !replayed.contains(SECRET),
        "the replay to the model is masked: {replayed}"
    );
}

// Verifies: gh #159 boundary - only tool-result payloads are rewritten: user
// messages and assistant text/reasoning keep their content, while the raw
// credential in a tool result is masked.
#[tokio::test]
async fn user_and_assistant_messages_are_outside_the_tool_result_redaction_boundary() {
    let provider = FakeProvider::builder()
        .turn(|t| {
            t.text("echo sk-proj-1234567890abcdef")
                .usage(fake_usage(10, 5, 0, 10))
        })
        .build();
    let mut h = harness("redaction-boundary-159", provider, default_config());
    let mut sink = CollectingSink::default();
    let mut prompt = Prompt {
        answers: vec![],
        asked: vec![],
    };
    let input = format!("my pasted key is {SECRET}");
    let outcome = turn(&mut h, &input, &mut sink, &mut prompt).await;
    assert_eq!(outcome.status, lca_core::TurnStatus::Ok);
    let read = h
        .store
        .read_with(&h.session, ViewMode::Audit)
        .expect("read log");
    let user_raw = read.records.iter().any(|record| match record {
        Record::User { content, .. } => content.contains(SECRET),
        _ => false,
    });
    let assistant_raw = read.records.iter().any(|record| match record {
        Record::Assistant { content, .. } => content.iter().any(|block| match block {
            lca_protocol::ContentBlock::Text { text } => text.contains(SECRET),
            _ => false,
        }),
        _ => false,
    });
    assert!(user_raw, "user message is not a tool-result payload");
    assert!(assistant_raw, "assistant text is not a tool-result payload");
}
