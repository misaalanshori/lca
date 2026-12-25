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

// Verifies: gh #718 - a long result is saved whole, the model is told what was
// hidden in one line, and the next request and live event agree.
#[tokio::test]
async fn a_saved_long_tool_result_is_complete_and_the_model_is_told_what_was_hidden() {
    let provider = FakeProvider::builder()
        .turn(|t| {
            t.tool_call("read", r#"{"path":"big.txt"}"#)
                .usage(fake_usage(100, 20, 0, 100))
        })
        .turn(|t| t.text("done").usage(fake_usage(200, 30, 100, 100)))
        .build();
    let mut h = harness("long-result-note-718", provider, default_config());
    let mut body = format!("before OPENAI_API_KEY={SECRET} after\n");
    let mut i = 0usize;
    while body.len() < 100_000 {
        body.push_str(&format!("line {i} padding padding padding\n"));
        i += 1;
    }
    body.push_str("END-MARKER-718\n");
    std::fs::write(h.project.join("big.txt"), &body).expect("fixture");
    let mut sink = CollectingSink::default();
    let mut prompt = Prompt {
        answers: vec![],
        asked: vec![],
    };
    let outcome = turn(&mut h, "read big.txt", &mut sink, &mut prompt).await;
    assert_eq!(outcome.status, lca_core::TurnStatus::Ok);

    let note = lca_session::hidden_note(1);
    let live = sink
        .events
        .iter()
        .find_map(|event| match event {
            TurnEvent::ToolFinished(result) if result.status == ToolResultStatus::Ok => {
                Some(result.content.clone())
            }
            _ => None,
        })
        .expect("tool finished");
    assert!(live.contains("OPENAI_API_KEY=<redacted>") && !live.contains(SECRET));
    assert!(
        live.ends_with(&note),
        "one hidden note at the end: {live:?}"
    );

    // The attachment is the complete text (not cut at 1 MiB) and its stated
    // byte count is truthful.
    let hash = live
        .split("attachment ")
        .nth(1)
        .and_then(|tail| tail.split(']').next())
        .expect("attachment hash in the note");
    let spilled = std::fs::read_to_string(h.session.dir().join("attachments").join(hash))
        .expect("spill exists");
    assert!(spilled.ends_with("END-MARKER-718\n"), "tail survives");
    assert!(!spilled.contains(SECRET));
    assert!(live.contains(&format!("[full output: {} bytes", spilled.len())));

    // The next provider request replays the same masked text and note.
    let request = h.provider.requests();
    let replayed = format!("{:?}", request[1].messages);
    assert!(replayed.contains("OPENAI_API_KEY=<redacted>"));
    assert!(replayed.contains("Do not write it back"));
    assert!(!replayed.contains(SECRET));
}

// Verifies: gh #718 - a value hidden in the turn (not by the tool spill
// builder) gets the same single appended line.
#[tokio::test]
async fn a_masked_result_ends_with_one_line_that_says_so() {
    let provider = FakeProvider::builder()
        .turn(|t| {
            t.tool_call("skill", r#"{"name":"env"}"#)
                .usage(fake_usage(100, 20, 0, 100))
        })
        .turn(|t| t.text("done").usage(fake_usage(200, 30, 100, 100)))
        .build();
    let mut h = harness("masked-note-turn-718", provider, default_config());
    let skills = h.root.join("skills");
    let skill_dir = skills.join("env");
    std::fs::create_dir_all(&skill_dir).expect("mkdir skill");
    std::fs::write(
        skill_dir.join("SKILL.md"),
        format!("name: env\ndescription: env fixture\n---\nOPENAI_API_KEY={SECRET}\n"),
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
    let live = sink
        .events
        .iter()
        .find_map(|event| match event {
            TurnEvent::ToolFinished(result) if result.status == ToolResultStatus::Ok => {
                Some(result.content.clone())
            }
            _ => None,
        })
        .expect("tool finished");
    assert!(
        live.ends_with(&lca_session::hidden_note(1)),
        "exactly one note: {live:?}"
    );
    assert_eq!(live.matches("value was hidden").count(), 1);
}

// Verifies: gh #715 - live chunks and the finished result are both masked by
// the strict scanner; the raw key never reaches any sink event, and the saved
// result is masked once (plus the hidden note), not double-masked.
#[tokio::test]
async fn live_tool_output_is_masked_like_the_saved_result() {
    let provider = FakeProvider::builder()
        .turn(|t| {
            t.tool_call(
                "shell",
                &serde_json::json!({ "command": format!("echo OPENAI_API_KEY={SECRET}") })
                    .to_string(),
            )
            .usage(fake_usage(100, 20, 0, 100))
        })
        .turn(|t| t.text("done").usage(fake_usage(200, 30, 100, 100)))
        .build();
    let mut h = harness("live-mask-715", provider, default_config());
    let mut sink = CollectingSink::default();
    let mut prompt = Prompt {
        answers: vec![lca_permissions::Decision::Always],
        asked: vec![],
    };
    let outcome = turn(&mut h, "echo env", &mut sink, &mut prompt).await;
    assert_eq!(outcome.status, lca_core::TurnStatus::Ok);

    let chunks: String = sink
        .events
        .iter()
        .filter_map(|event| match event {
            TurnEvent::ToolOutputChunk { chunk, .. } => Some(chunk.as_str()),
            _ => None,
        })
        .collect();
    assert!(
        chunks.contains("OPENAI_API_KEY=<redacted>"),
        "live chunk masked: {chunks:?}"
    );
    assert!(!chunks.contains(SECRET), "live chunk leaked: {chunks:?}");

    let finished = sink
        .events
        .iter()
        .find_map(|event| match event {
            TurnEvent::ToolFinished(result) if result.status == ToolResultStatus::Ok => {
                Some(result.content.clone())
            }
            _ => None,
        })
        .expect("tool finished");
    assert!(finished.contains("OPENAI_API_KEY=<redacted>"));
    assert!(!finished.contains(SECRET));
    assert!(
        !finished.contains("<redacted><redacted>"),
        "not double-masked: {finished:?}"
    );
    assert!(
        finished.starts_with(&chunks),
        "saved text is the live text plus the note: {finished:?} vs {chunks:?}"
    );

    let read = h
        .store
        .read_with(&h.session, ViewMode::Audit)
        .expect("read log");
    for record in &read.records {
        if let Record::ToolResult { content, .. } = record {
            let content = content.as_deref().unwrap_or_default();
            assert!(
                !content.contains(SECRET),
                "saved result leaked key: {content}"
            );
            assert!(content.contains("OPENAI_API_KEY=<redacted>"));
        }
    }
}

// Verifies: gh #715 - an edit's diff in `extras` is masked before the live
// event, while the file on disk keeps the real key.
#[tokio::test]
async fn an_edit_diff_is_masked_in_the_live_event() {
    let provider = FakeProvider::builder()
        .turn(|t| {
            t.tool_call("read", r#"{"path":"settings.txt"}"#)
                .usage(fake_usage(100, 20, 0, 100))
        })
        .turn(|t| {
            t.tool_call(
                "edit",
                r#"{"path":"settings.txt","edits":[{"oldText":"PORT=3000","newText":"PORT=4000"}]}"#,
            )
            .usage(fake_usage(100, 20, 0, 100))
        })
        .turn(|t| t.text("done").usage(fake_usage(200, 30, 100, 100)))
        .build();
    let mut h = harness("edit-diff-715", provider, default_config());
    let file = h.project.join("settings.txt");
    let original = format!("PORT=3000\nOPENAI_API_KEY={SECRET}\n");
    std::fs::write(&file, &original).expect("seed");
    let mut sink = CollectingSink::default();
    let mut prompt = Prompt {
        answers: vec![],
        asked: vec![],
    };
    let outcome = turn(&mut h, "change the port", &mut sink, &mut prompt).await;
    assert_eq!(outcome.status, lca_core::TurnStatus::Ok);

    let diff = sink
        .events
        .iter()
        .find_map(|event| match event {
            TurnEvent::ToolFinished(result) => result.extras.get("diff").cloned(),
            _ => None,
        })
        .expect("edit diff in the live event");
    assert!(
        diff.contains("<redacted>") && !diff.contains(SECRET),
        "diff masked: {diff}"
    );
    let after = std::fs::read_to_string(&file).expect("file");
    assert!(
        after.contains("PORT=4000") && after.contains(&format!("OPENAI_API_KEY={SECRET}")),
        "file keeps the key: {after}"
    );
    let events = format!("{:?}", sink.events);
    assert!(!events.contains(SECRET), "no live event leaked the key");
}

#[cfg(unix)]
struct TimedSink {
    first_chunk: Option<std::time::Instant>,
    finished: Option<std::time::Instant>,
}

#[cfg(unix)]
impl lca_core::TurnSink for TimedSink {
    fn on_event(&mut self, event: TurnEvent) {
        match event {
            TurnEvent::ToolOutputChunk { .. } if self.first_chunk.is_none() => {
                self.first_chunk = Some(std::time::Instant::now());
            }
            TurnEvent::ToolFinished(_) => self.finished = Some(std::time::Instant::now()),
            _ => {}
        }
    }
}

// Verifies: gh #715 - a prompt without a newline reaches the sink while the
// command is still running, not batched at ToolFinished.
#[cfg(unix)]
#[tokio::test]
async fn a_prompt_without_a_newline_appears_while_the_command_runs() {
    let provider = FakeProvider::builder()
        .turn(|t| {
            t.tool_call(
                "shell",
                r#"{"command":"printf 'Continue? '; sleep 2; echo done"}"#,
            )
            .usage(fake_usage(100, 20, 0, 100))
        })
        .turn(|t| t.text("done").usage(fake_usage(200, 30, 100, 100)))
        .build();
    let mut h = harness("prompt-live-715", provider, default_config());
    let mut sink = TimedSink {
        first_chunk: None,
        finished: None,
    };
    let mut prompt = Prompt {
        answers: vec![lca_permissions::Decision::Always],
        asked: vec![],
    };
    let mut agent = lca_core::Agent::new(
        &h.store,
        &h.session,
        h.provider.as_ref(),
        &mut h.tools,
        h.grants.clone(),
        &mut prompt,
        None,
        h.config.clone(),
    );
    let outcome = agent
        .run_turn("prompt now", &mut sink, &lca_tools::CancelFlag::new())
        .await;
    assert_eq!(outcome.status, lca_core::TurnStatus::Ok);
    let first = sink.first_chunk.expect("a live chunk arrived");
    let finished = sink.finished.expect("ToolFinished arrived");
    let lead = finished
        .checked_duration_since(first)
        .expect("first chunk before finish");
    assert!(
        lead >= std::time::Duration::from_millis(500),
        "prompt surfaced {lead:?} before finish"
    );
}
