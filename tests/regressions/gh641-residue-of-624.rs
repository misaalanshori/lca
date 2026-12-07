//! GitHub issue #641: the residue of gh #624.
//!
//! Five reachable defects on real providers, each with its own row here or in
//! the owning crate's suite:
//!
//! 1. a parameterless `tool_use` emitted `arguments: ""` and failed its own
//!    validation (`EOF while parsing a value`), so a tool with no parameters
//!    could not run on the Anthropic path;
//! 2. a 100%-cache-hit `message_start` reported no usage at all, dropping the
//!    cache read the turn paid for;
//! 3. a second thinking block overwrote the first signature, so a multi-block
//!    response resent only the last one;
//! 4. `response.failed` missed `response.error.message`, turning every rate
//!    limit into an opaque "vendor error";
//! 5. `build_responses_body` dropped tool-result images.
//!
//! This file carries the end-to-end rows: the parameterless tool runs through
//! the **real** accumulator and the **real** tool executor; the cache row asserts
//! the cost buckets on the turn's own record; the signature row asserts what the
//! **next request** carries, through the Anthropic body builder.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code: a panic here is a failed assertion.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use lca_core::{Agent, AgentConfig, TurnOutcome, TurnStatus};
use lca_permissions::{Action, Decision, GrantStore, PermissionPrompt, ProposalDiff};
use lca_protocol::{ContentBlock, MessageRole, Record, StreamEvent, ToolResultStatus};
use lca_session::{Session, SessionStore, ViewMode};
use lca_testkit::{FakeProvider, fake_usage};
use lca_tools::{CancelFlag, NativeOps, ToolExecutor};

/// Nothing in these rows needs an approval; `list` inside the workspace is
/// read-only and the rest is scripted.
struct QuietPrompt;

impl PermissionPrompt for QuietPrompt {
    fn ask(&mut self, _action: &Action) -> Decision {
        Decision::Once
    }

    fn review_proposals(&mut self, _diff: &ProposalDiff) -> bool {
        true
    }
}

struct Sink;

impl lca_core::TurnSink for Sink {
    fn on_event(&mut self, _event: lca_core::TurnEvent) {}
}

/// One session, the real tool executor, and a scripted provider.
struct Fixture {
    project: PathBuf,
    store: SessionStore,
    session: Session,
    provider: FakeProvider,
    tools: ToolExecutor,
    grants: Arc<Mutex<GrantStore>>,
    config: AgentConfig,
}

impl Fixture {
    fn new(name: &str, provider: FakeProvider, provider_name: &str, model: &str) -> Fixture {
        let root = lca_testkit::scratch_path(&format!("regression-gh641-{name}"));
        let _ = std::fs::remove_dir_all(&root);
        let project = root.join("project");
        std::fs::create_dir_all(&project).expect("mkdir");
        let store = SessionStore::new(root.join("data"));
        let session = store.create_session(&project, "test").expect("session");
        let grants = Arc::new(Mutex::new(
            GrantStore::open(&root.join("grants.json")).expect("grants"),
        ));
        let tools = ToolExecutor::new(
            Arc::new(NativeOps::default()),
            project.clone(),
            project.clone(),
            65536,
            Some(Duration::from_secs(30)),
        );
        let config = AgentConfig {
            provider: provider_name.to_string(),
            model: model.to_string(),
            retry_limit: 1,
            retry_base_delay: Duration::ZERO,
            max_iterations: 10,
            // The embedded catalog only: a row never reads this machine's
            // `~/.lca/catalogs/models.json`.
            data_dir: PathBuf::new(),
            ..AgentConfig::default()
        };
        Fixture {
            project,
            store,
            session,
            provider,
            tools,
            grants,
            config,
        }
    }

    fn turn(&mut self, prompt: &str) -> TurnOutcome {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("runtime");
        runtime.block_on(async {
            let mut permission = QuietPrompt;
            let mut agent = Agent::new(
                &self.store,
                &self.session,
                &self.provider,
                &mut self.tools,
                self.grants.clone(),
                &mut permission,
                None,
                self.config.clone(),
            );
            agent.run_turn(prompt, &mut Sink, &CancelFlag::new()).await
        })
    }

    fn records(&self) -> Vec<Record> {
        self.store
            .read_with(&self.session, ViewMode::Display)
            .expect("records")
            .records
    }

    fn assistant(&self) -> Record {
        self.records()
            .into_iter()
            .find(|record| matches!(record, Record::Assistant { .. }))
            .expect("an assistant record")
    }
}

fn scratch_file(project: &Path, name: &str) -> PathBuf {
    let path = project.join(name);
    std::fs::write(&path, "hello\n").expect("write fixture file");
    path
}

// Verifies: gh #641 item 1 - a parameterless `tool_use`, through the **real**
// accumulator and the **real** `list` tool, closes with `{}`, validates against
// the tool's own spec, executes, and its output reaches the next request.
//
// Before the fix the accumulator closed the call with `""`; `list` then failed
// with `EOF while parsing a value` and never ran.
#[test]
fn a_parameterless_tool_call_runs_through_the_real_accumulator() {
    let provider = FakeProvider::builder()
        .turn(|t| {
            t.event(StreamEvent::ToolCallStart {
                call_id: "call-list".to_string(),
                name: "list".to_string(),
            })
            .event(StreamEvent::ToolCallEnd {
                call_id: "call-list".to_string(),
            })
            .usage(fake_usage(1, 1, 0, 0))
        })
        .turn(|t| t.text("done").usage(fake_usage(1, 1, 0, 0)))
        .build();
    let mut fixture = Fixture::new("parameterless", provider, "fake", "faux-1");
    scratch_file(&fixture.project, "hello.txt");

    let outcome = fixture.turn("list the folder");
    assert_eq!(outcome.status, TurnStatus::Ok, "the turn completed");

    // The wire's own spelling reached the record, not an empty string.
    let assistant = fixture.assistant();
    let call = match assistant {
        Record::Assistant { content, .. } => content
            .into_iter()
            .find_map(|block| match block {
                ContentBlock::ToolCall { arguments, .. } => Some(arguments),
                _ => None,
            })
            .expect("the assistant record carries the call"),
        _ => unreachable!(),
    };
    assert_eq!(
        call, "{}",
        "an empty argument string becomes the empty object"
    );

    // The real tool ran, in the real workspace.
    let result = fixture
        .records()
        .into_iter()
        .find_map(|record| match record {
            Record::ToolResult {
                call_id,
                status,
                content,
                ..
            } if call_id == "call-list" => Some((status, content)),
            _ => None,
        })
        .expect("the call has a result record");
    assert_eq!(result.0, ToolResultStatus::Ok, "list succeeded: {result:?}");
    assert!(
        result
            .1
            .as_deref()
            .is_some_and(|content| content.contains("hello.txt")),
        "the directory listing is the result: {result:?}"
    );

    // And the tool result reached the model on the next provider call.
    let requests = fixture.provider.requests();
    let follow_up = requests.get(1).expect("the turn made a second call");
    assert!(
        follow_up.messages.iter().any(|message| {
            message.role == MessageRole::Tool
                && message
                    .content
                    .iter()
                    .any(|block| matches!(block, ContentBlock::Text { text } if text.contains("hello.txt")))
        }),
        "the model saw the listing: {:?}",
        follow_up.messages
    );
}

// Verifies: gh #641 item 2 - a `message_start` whose fresh buckets are zero but
// whose cache read is not still reports usage, and the turn's own record carries
// the cache cost (gh #621's `cost_cache_read`), not just a `Usage`.
#[test]
fn a_fully_cached_turn_persists_its_cache_cost() {
    let cached = lca_wire_anthropic::message_usage(&serde_json::json!({
        "usage": {
            "input_tokens": 0,
            "output_tokens": 0,
            "cache_read_input_tokens": 5000,
            "cache_creation_input_tokens": 0,
        },
    }))
    .expect("a fully cached prompt is still usage");
    assert_eq!(
        cached.cache_read, 5000,
        "the cache read survived the mapping"
    );

    let provider = FakeProvider::builder()
        .turn(move |t| t.text("ok").usage(cached.clone()))
        .build();
    // `claude-sonnet-4-5` is in the embedded catalog at $0.30/M cache-read.
    let mut fixture = Fixture::new("cached-cost", provider, "anthropic", "claude-sonnet-4-5");

    let outcome = fixture.turn("hi");
    assert_eq!(outcome.status, TurnStatus::Ok);
    assert_eq!(
        outcome.usage.cache_read, 5000,
        "the footer sees the read too"
    );

    let usage = match fixture.assistant() {
        Record::Assistant { usage, .. } => usage.expect("the assistant record carries usage"),
        _ => unreachable!(),
    };
    assert_eq!(usage.input, 0, "no fresh input tokens");
    assert_eq!(usage.output, 0, "no output tokens");
    assert_eq!(usage.cache_read, 5000, "the cache bucket is persisted");
    assert!(
        (usage.cost_cache_read - 0.0015).abs() < 1e-9,
        "5,000 tokens at $0.30/M is $0.0015, got {}",
        usage.cost_cache_read
    );
    assert!(
        (usage.cost - 0.0015).abs() < 1e-9,
        "the total is the cache read alone, got {}",
        usage.cost
    );
    assert_eq!(usage.cost_input, 0.0, "no fresh input cost");
}

/// The two-block script: two thinking blocks, each with its own signature.
fn two_thinking_blocks() -> FakeProvider {
    let start = |index: u64| StreamEvent::VendorEvent {
        kind: lca_protocol::THINKING_START_KIND.to_string(),
        payload: serde_json::json!({"index": index}),
    };
    let signature = |index: u64, signature: &str| StreamEvent::VendorEvent {
        kind: lca_protocol::THINKING_SIGNATURE_KIND.to_string(),
        payload: serde_json::json!({"index": index, "signature": signature}),
    };
    FakeProvider::builder()
        .turn(move |t| {
            t.event(start(0))
                .reasoning("first thought")
                .event(signature(0, "sig-one"))
                .event(start(1))
                .reasoning("second thought")
                .event(signature(1, "sig-two"))
                .text("answer")
                .usage(fake_usage(1, 1, 0, 0))
        })
        .turn(|t| t.text("again").usage(fake_usage(1, 1, 0, 0)))
        .build()
}

// Verifies: gh #641 item 3 - a response with two thinking blocks keeps both
// signatures, in order, and the **next request** resends both with their own
// text. Before the fix `note_signature` kept one `Option<String>`, so the second
// block overwrote the first and only `sig-two` was ever resent.
#[test]
fn two_thinking_blocks_resend_their_own_signatures() {
    let mut fixture = Fixture::new("two-signatures", two_thinking_blocks(), "anthropic", "m");

    let first = fixture.turn("hi");
    assert_eq!(first.status, TurnStatus::Ok);

    // The record keeps one Reasoning block per wire block, in order; the single
    // legacy signature field keeps the last for an older reader.
    match fixture.assistant() {
        Record::Assistant {
            content,
            reasoning,
            reasoning_signature,
            ..
        } => {
            let blocks: Vec<(String, Option<String>)> = content
                .iter()
                .filter_map(|block| match block {
                    ContentBlock::Reasoning {
                        reasoning,
                        signature,
                    } => Some((reasoning.clone(), signature.clone())),
                    _ => None,
                })
                .collect();
            assert_eq!(
                blocks,
                vec![
                    ("first thought".to_string(), Some("sig-one".to_string())),
                    ("second thought".to_string(), Some("sig-two".to_string())),
                ],
                "one block per thinking block, each with its own signature"
            );
            assert_eq!(
                reasoning.as_deref(),
                Some("first thought\n\nsecond thought"),
                "the display text is the blocks joined"
            );
            assert_eq!(reasoning_signature.as_deref(), Some("sig-two"));
        }
        _ => unreachable!(),
    }

    // The resend path: the request the provider received on turn two.
    fixture.turn("continue");
    let requests = fixture.provider.requests();
    let second = requests.get(1).expect("the second turn's request");
    let assistant = second
        .messages
        .iter()
        .find(|message| message.role == MessageRole::Assistant)
        .expect("the previous turn's assistant message");
    let resent: Vec<(String, Option<String>)> = assistant
        .content
        .iter()
        .filter_map(|block| match block {
            ContentBlock::Reasoning {
                reasoning,
                signature,
            } => Some((reasoning.clone(), signature.clone())),
            _ => None,
        })
        .collect();
    assert_eq!(
        resent,
        vec![
            ("first thought".to_string(), Some("sig-one".to_string())),
            ("second thought".to_string(), Some("sig-two".to_string())),
        ],
        "both signatures ride the next request, in order"
    );

    // And the Anthropic wire carries two `thinking` blocks with those pairs.
    let body = lca_wire_anthropic::build_messages_body(second, "sys", "m", 16384, false);
    let assistant = body["messages"]
        .as_array()
        .expect("messages")
        .iter()
        .find(|message| message["role"] == "assistant")
        .expect("the assistant turn on the wire");
    let thinking: Vec<(String, String)> = assistant["content"]
        .as_array()
        .expect("blocks")
        .iter()
        .filter(|block| block["type"] == "thinking")
        .map(|block| {
            (
                block["thinking"].as_str().unwrap_or_default().to_string(),
                block["signature"].as_str().unwrap_or_default().to_string(),
            )
        })
        .collect();
    assert_eq!(
        thinking,
        vec![
            ("first thought".to_string(), "sig-one".to_string()),
            ("second thought".to_string(), "sig-two".to_string()),
        ],
        "the wire carries both, paired: {assistant:?}"
    );
}

// Verifies: gh #641 item 3 (the redacted twin) - a `redacted_thinking` block's
// marker is display-only; its opaque bytes replay as `redacted_thinking`, not as
// a signed `thinking` block carrying the marker text.
#[test]
fn a_redacted_thinking_block_replays_its_opaque_bytes() {
    let provider = FakeProvider::builder()
        .turn(|t| {
            t.event(StreamEvent::VendorEvent {
                kind: lca_protocol::THINKING_START_KIND.to_string(),
                payload: serde_json::json!({"index": 0, "redacted": true}),
            })
            .reasoning("[Reasoning redacted]")
            .event(StreamEvent::VendorEvent {
                kind: lca_protocol::THINKING_SIGNATURE_KIND.to_string(),
                payload: serde_json::json!({
                    "index": 0,
                    "signature": "opaque-data",
                    "redacted": true,
                }),
            })
            .text("ok")
            .usage(fake_usage(1, 1, 0, 0))
        })
        .turn(|t| t.text("again").usage(fake_usage(1, 1, 0, 0)))
        .build();
    let mut fixture = Fixture::new("redacted", provider, "anthropic", "m");
    assert_eq!(fixture.turn("hi").status, TurnStatus::Ok);
    fixture.turn("continue");

    let requests = fixture.provider.requests();
    let second = requests.get(1).expect("the second request");
    let body = lca_wire_anthropic::build_messages_body(second, "sys", "m", 16384, false);
    let assistant = body["messages"]
        .as_array()
        .expect("messages")
        .iter()
        .find(|message| message["role"] == "assistant")
        .expect("the assistant turn");
    let kinds: Vec<&str> = assistant["content"]
        .as_array()
        .expect("blocks")
        .iter()
        .filter_map(|block| block["type"].as_str())
        .collect();
    assert!(
        kinds.contains(&"redacted_thinking"),
        "the redaction replays as redacted_thinking: {assistant:?}"
    );
    assert!(
        !kinds.contains(&"thinking"),
        "its marker text is not resent as thinking: {assistant:?}"
    );
    assert_eq!(
        assistant["content"]
            .as_array()
            .expect("blocks")
            .iter()
            .find(|block| block["type"] == "redacted_thinking")
            .and_then(|block| block["data"].as_str()),
        Some("opaque-data"),
        "the opaque bytes ride back verbatim"
    );
}
