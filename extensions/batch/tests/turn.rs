//! gh #54 acceptance criterion 1: a model-visible tool runs two or more tool
//! calls in one model round and returns only the filtered, budgeted text, not
//! the raw nested outputs.
//!
//! This drives the committed `batch` component through the real agent loop and
//! the tree's scripted fake provider: one `batch` call from the model performs
//! three underlying built-in calls (`read`, `list`, `read`), the turn sees the
//! children at `<parent>/<n>`, and the next provider request carries the batch
//! summary rather than the raw file contents.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code: a panic here is a failed assertion.

use std::sync::{Arc, Mutex};

use lca_core::{Agent, AgentConfig, ExtensionRegistry, TurnEvent, TurnSink, TurnStatus};
use lca_ext_host::{ExtHost, ExtensionLimits, HostEnvironment};
use lca_permissions::{Decision, GrantStore, PermissionPrompt, ProposalDiff, ScopeRoots};
use lca_protocol::{MessageRole, ToolResultStatus};
use lca_session::SessionStore;
use lca_testkit::{FakeProvider, fake_usage};
use lca_tools::{CancelFlag, NativeOps, ToolExecutor};

const MANIFEST: &str = include_str!("../extension.toml");
const COMPONENT: &[u8] = include_bytes!("../fixtures/component.wasm");
const TOTAL_CHARS: usize = 260;

struct Always;
impl PermissionPrompt for Always {
    fn ask(&mut self, _action: &lca_permissions::Action) -> Decision {
        Decision::Always
    }
    fn review_proposals(&mut self, _diff: &ProposalDiff) -> bool {
        false
    }
}

#[derive(Default)]
struct Sink {
    events: Vec<TurnEvent>,
}

impl TurnSink for Sink {
    fn on_event(&mut self, event: TurnEvent) {
        self.events.push(event);
    }
}

// Verifies: gh #54 acceptance criterion 1 - one model tool call (`batch`)
// performs N >= 2 underlying tool calls in one round, the nested call ids are
// `<parent>/<n>`, and the model-visible result is the filtered, budgeted
// summary (never the raw nested outputs).
#[tokio::test]
async fn a_batch_call_runs_two_or_more_tool_calls_in_one_turn_and_returns_filtered_output() {
    let root = lca_testkit::scratch_path("lca-batch-54-ac1");
    let _ = std::fs::remove_dir_all(&root);
    for dir in ["workspace", "private", "config", "data", "tmp"] {
        std::fs::create_dir_all(root.join(dir)).expect("mkdir");
    }
    let workspace = root.join("workspace");

    // A file with plenty of raw lines and three KEEP lines; the filter must drop
    // the raw lines, and the budget must cut the whole returned text.
    let mut notes = String::new();
    for i in 0..30 {
        notes.push_str(&format!("line {i:02}: RAW-{i}\n"));
        if i % 10 == 5 {
            notes.push_str(&format!("KEEP-{i:02}\n"));
        }
    }
    std::fs::write(workspace.join("notes.txt"), &notes).expect("seed notes");
    std::fs::write(workspace.join("second.txt"), "second file body\n").expect("seed second");

    let env = Arc::new(HostEnvironment {
        roots: ScopeRoots {
            workspace: workspace.clone(),
            private: root.join("private"),
            home_config: root.join("config"),
            temp: root.join("tmp"),
            state_dir: root.join("data"),
        },
        prompt: Arc::new(Mutex::new(Always)),
        grant_store: Arc::new(Mutex::new(
            GrantStore::open(&root.join("grants.json")).expect("grant store"),
        )),
        project: workspace.clone(),
        proposals: None,
        dialogs: lca_permissions::SharedDialogs::default(),
    });
    let mut host = ExtHost::new(
        ExtensionLimits {
            memory_bytes: 64 * 1024 * 1024,
            fuel_per_call: 100_000_000,
            log_limit_bytes: 4096,
            cancel_grace: std::time::Duration::ZERO,
            on_crash: lca_ext_host::OnCrash::Disable,
            exclusive: false,
        },
        env,
    );
    let wasm = host.load(COMPONENT, MANIFEST).expect("batch guest loads");
    let mut registry = ExtensionRegistry::new();
    registry.register(Arc::new(wasm));

    let batch_arguments = serde_json::json!({
        "calls": [
            {
                "tool": "read",
                "arguments": {"path": "notes.txt"},
                "lines_containing": "KEEP"
            },
            {
                "tool": "list",
                "arguments": {"path": "."}
            },
            {
                "tool": "read",
                "arguments": {"path": "second.txt"},
                "max_chars": 5
            }
        ],
        "total_chars": TOTAL_CHARS
    })
    .to_string();

    let provider = FakeProvider::builder()
        .turn(|t| {
            t.tool_call("batch", &batch_arguments)
                .usage(fake_usage(10, 10, 0, 10))
        })
        .turn(|t| t.text("all done").usage(fake_usage(20, 5, 10, 0)))
        .build();

    let store = SessionStore::new(root.join("data"));
    let session = store
        .create_session(&workspace, "batch-ac1")
        .expect("session");
    let grants = Arc::new(Mutex::new(
        GrantStore::open(&root.join("grants.json")).expect("grants"),
    ));
    let mut tools = ToolExecutor::new(
        Arc::new(NativeOps::default()),
        workspace.clone(),
        workspace.clone(),
        65536,
        Some(std::time::Duration::from_secs(30)),
    );
    let config = AgentConfig {
        provider: "fake".to_string(),
        model: "faux-1".to_string(),
        retry_base_delay: std::time::Duration::ZERO,
        extensions: Arc::new(registry),
        ..AgentConfig::default()
    };
    let mut prompt = Always;
    let mut sink = Sink::default();
    let mut agent = Agent::new(
        &store,
        &session,
        &provider,
        &mut tools,
        grants,
        &mut prompt,
        None,
        config,
    );

    let outcome = agent
        .run_turn("run a batch", &mut sink, &CancelFlag::new())
        .await;
    assert_eq!(outcome.status, TurnStatus::Ok, "{:?}", outcome.error);

    // One model tool-call round: the request with the batch call, then the
    // request carrying its result for the final answer.
    let requests = provider.requests();
    assert_eq!(
        requests.len(),
        2,
        "one model tool round: one batch call, then the final answer"
    );
    assert!(
        requests[0].tools.iter().any(|spec| spec.name == "batch"),
        "the batch tool is declared to the model"
    );

    let started: Vec<lca_protocol::ToolCall> = sink
        .events
        .iter()
        .filter_map(|event| match event {
            TurnEvent::ToolStarted(call) => Some(call.clone()),
            _ => None,
        })
        .collect();
    let top: Vec<&lca_protocol::ToolCall> =
        started.iter().filter(|call| call.name == "batch").collect();
    assert_eq!(top.len(), 1, "exactly one top-level batch call");
    let parent_id = top[0].call_id.clone();
    let children: Vec<&lca_protocol::ToolCall> = started
        .iter()
        .filter(|call| call.parent_call_id.as_deref() == Some(parent_id.as_str()))
        .collect();
    assert_eq!(children.len(), 3, "three underlying calls in the one round");
    assert_eq!(
        children
            .iter()
            .map(|call| (call.name.as_str(), call.call_id.clone()))
            .collect::<Vec<_>>(),
        vec![
            ("read", format!("{parent_id}/1")),
            ("list", format!("{parent_id}/2")),
            ("read", format!("{parent_id}/3")),
        ],
        "nested calls carry the host-assigned <parent>/<n> ids in input order"
    );

    let finished: Vec<lca_protocol::ToolResult> = sink
        .events
        .iter()
        .filter_map(|event| match event {
            TurnEvent::ToolFinished(result) => Some(result.clone()),
            _ => None,
        })
        .collect();
    let batch_result = finished
        .iter()
        .find(|result| result.call_id == parent_id)
        .expect("the batch call finished");
    assert_eq!(
        batch_result.status,
        ToolResultStatus::Ok,
        "{}",
        batch_result.content
    );
    assert_eq!(
        batch_result.nested.len(),
        3,
        "the parent carries the bounded nested-call record"
    );
    assert_eq!(
        batch_result
            .nested
            .iter()
            .map(|record| record.name.as_str())
            .collect::<Vec<_>>(),
        vec!["read", "list", "read"]
    );

    // The model-visible result is the filtered summary, bounded by total_chars.
    assert!(
        batch_result.content.chars().count() <= TOTAL_CHARS,
        "the model sees at most the budget: {} chars",
        batch_result.content.chars().count()
    );
    for kept in ["KEEP-05", "KEEP-15", "KEEP-25"] {
        assert!(
            batch_result.content.contains(kept),
            "the kept KEEP line `{kept}` is in the summary: {}",
            batch_result.content
        );
    }
    assert!(
        !batch_result.content.contains("RAW-"),
        "the filtered-out raw lines never reach the summary: {}",
        batch_result.content
    );
    assert!(
        !batch_result.content.contains("second file body"),
        "the max_chars call cut the full body: {}",
        batch_result.content
    );
    for child_id in [
        format!("{parent_id}/1"),
        format!("{parent_id}/2"),
        format!("{parent_id}/3"),
    ] {
        assert!(
            batch_result.content.contains(&child_id),
            "the summary names the nested call id `{child_id}`: {}",
            batch_result.content
        );
    }

    let tool_message = requests[1]
        .messages
        .iter()
        .find(|message| {
            message.role == MessageRole::Tool
                && message.tool_call_id.as_deref() == Some(parent_id.as_str())
        })
        .expect("the next request carries the batch result");
    assert_eq!(
        tool_message.plain_text(),
        batch_result.content,
        "the model sees exactly the budgeted summary, not the raw nested outputs"
    );
    assert!(!tool_message.plain_text().contains("RAW-"));
}
