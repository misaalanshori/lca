//! Plan mode's turn-level contract (gh #409 §4.1): the model is told, a
//! mutating call is refused with the way out, a read still runs, and a
//! resumed session's record still tells the next turn.
//!
//! The classification's own rows live in `registry/plan_mode_tests.rs`; these
//! drive the real `Agent`/`AgentConfig` path, so a guard wired into the
//! registry but not into the request (or the reverse) fails here.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code: a panic here is a failed assertion.
mod common;

use common::*;
use lca_protocol::{ContentBlock, Record, ToolResultStatus};
use lca_session::ViewMode;
use lca_testkit::{FakeProvider, fake_usage};

/// The first system message's text, from a request the provider saw.
fn request_system(request: &lca_protocol::CompletionRequest) -> String {
    request
        .messages
        .first()
        .into_iter()
        .flat_map(|message| message.content.iter())
        .filter_map(|block| match block {
            ContentBlock::Text { text } => Some(text.as_str()),
            _ => None,
        })
        .collect()
}

fn request_tools(request: &lca_protocol::CompletionRequest) -> Vec<String> {
    request.tools.iter().map(|tool| tool.name.clone()).collect()
}

/// The tool result record answering the first call.
fn first_tool_result(records: &[Record]) -> Option<(ToolResultStatus, String)> {
    records.iter().find_map(|record| match record {
        Record::ToolResult {
            status, content, ..
        } => Some((*status, content.clone().unwrap_or_default())),
        _ => None,
    })
}

// Verifies: gh #409 §4.1 - the assembled request carries plan mode's
// instruction, and a session resumed from a `plan-mode` record still does.
// The second turn is the resumed one: its config was built from the record,
// not from a live toggle.
#[tokio::test]
async fn plan_mode_tells_the_turn_what_it_is() {
    let provider = FakeProvider::builder()
        .turn(|t| t.text("first").usage(fake_usage(10, 5, 0, 0)))
        .turn(|t| t.text("second").usage(fake_usage(10, 5, 0, 0)))
        .build();
    let mut config = default_config();
    config.plan_mode = true;
    let mut h = harness("plan-mode-prompt", provider, config);
    let mut sink = CollectingSink::default();
    let mut prompt = Prompt {
        answers: Vec::new(),
        asked: Vec::new(),
    };

    turn(&mut h, "explore", &mut sink, &mut prompt).await;
    let system = request_system(&h.provider.last_request().expect("a request"));
    assert!(
        system.contains("Plan mode is ON"),
        "the model is told: {system:?}"
    );
    assert!(system.contains("/plan"), "and how to leave: {system:?}");
    assert!(
        system.contains("read only"),
        "and what it means: {system:?}"
    );

    // The record a resume reads: the latest plan-mode custom entry.
    let record = Record::Custom {
        v: lca_protocol::FORMAT_VERSION,
        ts: 1,
        id: "plan-1".to_string(),
        parent: None,
        custom_type: lca_protocol::plan::PLAN_MODE_RECORD.to_string(),
        data: serde_json::json!({ "enabled": true }),
    };
    let resumed = lca_protocol::plan::restored_enabled(&[record]);
    let mut resumed_config = default_config();
    resumed_config.plan_mode = resumed;

    // A second harness represents the resumed session: the same flag the
    // resume path would set, fed through the normal turn.
    let provider2 = FakeProvider::builder()
        .turn(|t| t.text("resumed").usage(fake_usage(10, 5, 0, 0)))
        .build();
    let mut h2 = harness("plan-mode-resumed", provider2, resumed_config);
    turn(&mut h2, "again", &mut sink, &mut prompt).await;
    let resumed_system = request_system(&h2.provider.last_request().expect("a request"));
    assert!(
        resumed_system.contains("Plan mode is ON"),
        "a resumed session still tells its turn: {resumed_system:?}"
    );
}

// Verifies: gh #409 §4.1 - in plan mode a mutating call is refused **before**
// it runs or asks: the write is not declared to the model, a stale call that
// arrives anyway is answered with a named refusal that says how to leave, no
// permission question is raised, and the file is untouched.
#[tokio::test]
async fn a_mutating_tool_call_is_refused_in_plan_mode() {
    let provider = FakeProvider::builder()
        .turn(|t| {
            t.tool_call("write", r#"{"path":"a.txt","content":"A"}"#)
                .usage(fake_usage(10, 5, 0, 0))
        })
        .turn(|t| t.text("done").usage(fake_usage(10, 5, 0, 0)))
        .build();
    let mut config = default_config();
    config.plan_mode = true;
    let mut h = harness("plan-mode-write", provider, config);
    let mut sink = CollectingSink::default();
    let mut prompt = Prompt {
        answers: Vec::new(),
        asked: Vec::new(),
    };

    turn(&mut h, "write it", &mut sink, &mut prompt).await;

    let first = &h.provider.requests()[0];
    assert!(
        !request_tools(first).iter().any(|name| name == "write"),
        "a mutating tool is not declared in plan mode: {:?}",
        request_tools(first)
    );
    assert!(
        prompt.asked.is_empty(),
        "the refusal precedes permission: {:?}",
        prompt.asked
    );
    assert!(
        !h.project.join("a.txt").exists(),
        "nothing ran; the file was not created"
    );

    let records = h
        .store
        .read_with(&h.session, ViewMode::Display)
        .expect("read")
        .records;
    let (status, content) = first_tool_result(&records).expect("a tool result record");
    assert_eq!(
        status,
        ToolResultStatus::Error,
        "an error result: {content:?}"
    );
    assert!(
        content.contains("plan mode is on"),
        "names the mode: {content:?}"
    );
    assert!(content.contains("/plan"), "and the way out: {content:?}");
}

// Verifies: gh #409 §4.1's inverse - the guard is not a blanket refusal.
// `read` is declared and runs in plan mode, and its result carries the file.
#[tokio::test]
async fn a_read_only_tool_call_still_runs() {
    let provider = FakeProvider::builder()
        .turn(|t| {
            t.tool_call("read", r#"{"path":"notes.txt"}"#)
                .usage(fake_usage(10, 5, 0, 0))
        })
        .turn(|t| t.text("read it").usage(fake_usage(10, 5, 0, 0)))
        .build();
    let mut config = default_config();
    config.plan_mode = true;
    let mut h = harness("plan-mode-read", provider, config);
    std::fs::write(h.project.join("notes.txt"), "hello from plan mode").expect("seed");
    let mut sink = CollectingSink::default();
    let mut prompt = Prompt {
        answers: Vec::new(),
        asked: Vec::new(),
    };

    turn(&mut h, "read it", &mut sink, &mut prompt).await;

    let first = &h.provider.requests()[0];
    assert!(
        request_tools(first).iter().any(|name| name == "read"),
        "a read-only tool is still declared: {:?}",
        request_tools(first)
    );
    let records = h
        .store
        .read_with(&h.session, ViewMode::Display)
        .expect("read")
        .records;
    let (status, content) = first_tool_result(&records).expect("a tool result record");
    assert_eq!(status, ToolResultStatus::Ok, "the read ran: {content:?}");
    assert!(
        content.contains("hello from plan mode"),
        "and returned the file: {content:?}"
    );
}

// Verifies: gh #409 §4.1 - the config's Debug view names the mode. It is the
// line a developer reads when a turn behaved read-only and they need to see
// whether the host agreed; a missing field hides the answer.
#[test]
fn the_debug_view_names_plan_mode() {
    let mut config = default_config();
    config.plan_mode = true;
    let text = format!("{config:?}");
    assert!(
        text.contains("plan_mode: true"),
        "the mode is visible in the config's debug view: {text:?}"
    );
}

// Verifies: gh #409 slice 3 - the execute-choice's phase is what the guard
// reads, **by effect**. The turn flag is derived exactly as the host derives it
// (`PlanMode::snapshot().enabled()`), then the same mutating call is driven
// twice: after `track progress` it runs and creates the file; after `stay` it
// is refused and the file is untouched.
#[tokio::test]
async fn the_choice_s_phase_is_what_the_guard_reads() {
    use lca_protocol::plan::{PlanChoice, PlanMode};

    // `track progress`: executing is not read-only, so the write runs.
    let mode = PlanMode::default();
    mode.set_enabled(true);
    assert!(mode.observe("Plan:\n1. write a.txt").is_none());
    mode.choose(PlanChoice::Track);
    let provider = FakeProvider::builder()
        .turn(|t| {
            t.tool_call("write", r#"{"path":"a.txt","content":"A"}"#)
                .usage(fake_usage(10, 5, 0, 0))
        })
        .turn(|t| t.text("done").usage(fake_usage(10, 5, 0, 0)))
        .build();
    let mut config = default_config();
    config.plan_mode = mode.snapshot().enabled();
    let mut h = harness("plan-choice-track", provider, config);
    let mut sink = CollectingSink::default();
    let mut prompt = Prompt {
        answers: Vec::new(),
        asked: Vec::new(),
    };
    turn(&mut h, "execute the plan", &mut sink, &mut prompt).await;
    assert!(
        request_tools(&h.provider.requests()[0])
            .iter()
            .any(|name| name == "write"),
        "executing declares the mutating tool again"
    );
    assert_eq!(
        std::fs::read_to_string(h.project.join("a.txt"))
            .ok()
            .as_deref(),
        Some("A"),
        "and the write ran"
    );

    // `stay`: still planning, so the same call is refused and nothing lands.
    let mode = PlanMode::default();
    mode.set_enabled(true);
    assert!(mode.observe("Plan:\n1. write a.txt").is_none());
    mode.choose(PlanChoice::Stay);
    let provider = FakeProvider::builder()
        .turn(|t| {
            t.tool_call("write", r#"{"path":"b.txt","content":"B"}"#)
                .usage(fake_usage(10, 5, 0, 0))
        })
        .turn(|t| t.text("done").usage(fake_usage(10, 5, 0, 0)))
        .build();
    let mut config = default_config();
    config.plan_mode = mode.snapshot().enabled();
    let mut h = harness("plan-choice-stay", provider, config);
    let mut sink = CollectingSink::default();
    let mut prompt = Prompt {
        answers: Vec::new(),
        asked: Vec::new(),
    };
    turn(&mut h, "stay", &mut sink, &mut prompt).await;
    assert!(
        !request_tools(&h.provider.requests()[0])
            .iter()
            .any(|name| name == "write"),
        "staying still withholds the mutating tool"
    );
    assert!(
        !h.project.join("b.txt").exists(),
        "and nothing wrote the file"
    );
}
