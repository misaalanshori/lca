//! Gh #392: an edit/write preview is computed before permission, a missing
//! match stops the call without asking, and a read-denied file has no preview.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code.

use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use lca_core::{Agent, AgentConfig, TurnEvent, TurnSink};
use lca_permissions::rule_entry::compile;
use lca_permissions::{
    Decision, GrantStore, PermissionPrompt, ProposalDiff, RuleDecision, RuleScope,
};
use lca_protocol::{ToolResult, ToolResultStatus};
use lca_session::SessionStore;
use lca_testkit::{FakeProvider, fake_usage};
use lca_tools::{CancelFlag, NativeOps, ToolExecutor};

#[derive(Default)]
struct Sink(Vec<TurnEvent>);

impl TurnSink for Sink {
    fn on_event(&mut self, event: TurnEvent) {
        self.0.push(event);
    }
}

struct ScriptedPrompt {
    answer: Decision,
    asked: usize,
}

impl PermissionPrompt for ScriptedPrompt {
    fn ask(&mut self, _action: &lca_permissions::Action) -> Decision {
        self.asked += 1;
        self.answer
    }
    fn review_proposals(&mut self, _diff: &ProposalDiff) -> bool {
        false
    }
}

struct Fixture {
    store: SessionStore,
    session: lca_session::Session,
    grants: Arc<Mutex<GrantStore>>,
    project: PathBuf,
    root: PathBuf,
    tools: ToolExecutor,
    provider: FakeProvider,
    config: AgentConfig,
}

fn fixture(name: &str, provider: FakeProvider) -> Fixture {
    let root = lca_testkit::scratch_path(&format!("reg392-{name}"));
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
        provider: "fake".to_string(),
        model: "faux-1".to_string(),
        retry_limit: 3,
        retry_base_delay: Duration::ZERO,
        max_iterations: 50,
        ..AgentConfig::default()
    };
    Fixture {
        store,
        session,
        grants,
        project,
        root,
        tools,
        provider,
        config,
    }
}

fn one_call_provider(tool: &str, args: serde_json::Value) -> FakeProvider {
    FakeProvider::builder()
        .turn(|t| {
            let args = args.to_string();
            t.tool_call(tool, &args).usage(fake_usage(10, 5, 0, 10))
        })
        .turn(|t| t.text("done").usage(fake_usage(10, 5, 0, 10)))
        .build()
}

async fn run(f: &mut Fixture, prompt: &mut ScriptedPrompt) -> Vec<TurnEvent> {
    let mut sink = Sink::default();
    let mut agent = Agent::new(
        &f.store,
        &f.session,
        &f.provider,
        &mut f.tools,
        f.grants.clone(),
        prompt,
        None,
        f.config.clone(),
    );
    let outcome = agent.run_turn("do it", &mut sink, &CancelFlag::new()).await;
    assert_eq!(outcome.status, lca_core::TurnStatus::Ok, "{outcome:?}");
    sink.0
}

// Verifies: gh #392 - **a missing old text gives the red header and no question**:
// the preview reports the match failure and no permission prompt is raised.
#[tokio::test]
async fn a_text_that_is_not_found_gives_the_red_header_and_no_question() {
    let mut f = fixture(
        "notfound",
        one_call_provider(
            "edit",
            serde_json::json!({"path": "../outside.txt", "edits": [{"oldText": "missing", "newText": "x"}]}),
        ),
    );
    std::fs::write(f.root.join("outside.txt"), "alpha\n").expect("write");
    let mut prompt = ScriptedPrompt {
        answer: Decision::Once,
        asked: 0,
    };
    let events = run(&mut f, &mut prompt).await;
    assert_eq!(
        prompt.asked, 0,
        "no permission question for an unmatched edit"
    );
    assert!(
        events.iter().any(|event| matches!(
            event,
            TurnEvent::ToolPreview { error: Some(error), .. } if error.contains("not found")
        )),
        "the preview carries the error: {events:?}"
    );
    let failed = events.iter().any(|event| {
        matches!(
            event,
            TurnEvent::ToolFinished(ToolResult { status: ToolResultStatus::Error, content, .. })
                if content.contains("not found")
        )
    });
    assert!(failed, "the call settles as an error: {events:?}");
}

// Verifies: gh #392 - **an edit waiting for permission already has its diff on
// the event stream**, emitted before the prompt is asked.
#[tokio::test]
async fn an_edit_previews_its_diff_before_permission() {
    let mut f = fixture(
        "diff",
        one_call_provider(
            "edit",
            serde_json::json!({"path": "../outside.txt", "edits": [{"oldText": "old", "newText": "new"}]}),
        ),
    );
    std::fs::write(f.root.join("outside.txt"), "old\n").expect("write");
    let mut prompt = ScriptedPrompt {
        answer: Decision::Once,
        asked: 0,
    };
    let events = run(&mut f, &mut prompt).await;
    assert_eq!(prompt.asked, 1, "the out-of-workspace edit asked once");
    let preview_at = events
        .iter()
        .position(|event| {
            matches!(
                event,
                TurnEvent::ToolPreview { diff: Some(diff), .. }
                    if diff.contains("-old") && diff.contains("+new")
            )
        })
        .expect("the preview event");
    let finish_at = events
        .iter()
        .position(|event| matches!(event, TurnEvent::ToolFinished(_)))
        .expect("the finish event");
    assert!(
        preview_at < finish_at,
        "the preview precedes the result: {events:?}"
    );
    assert_eq!(
        std::fs::read_to_string(f.root.join("outside.txt")).expect("read"),
        "new\n",
        "the approved edit ran"
    );
}

// Verifies: gh #392 - **a file the model may not read has no preview**: a read
// deny rule suppresses the diff while the edit still ends in a refusal.
#[tokio::test]
async fn a_read_denied_file_has_no_preview() {
    let mut f = fixture(
        "denied",
        one_call_provider(
            "edit",
            serde_json::json!({"path": "secret.txt", "edits": [{"oldText": "KEY", "newText": "redacted"}]}),
        ),
    );
    std::fs::write(f.project.join("secret.txt"), "KEY=one\n").expect("write");
    let rule = compile("read secret.txt", &f.project).expect("rule");
    f.grants
        .lock()
        .unwrap()
        .add_rule(&f.project, RuleScope::Project, RuleDecision::Deny, rule)
        .expect("deny");
    let mut prompt = ScriptedPrompt {
        answer: Decision::Once,
        asked: 0,
    };
    let events = run(&mut f, &mut prompt).await;
    assert!(
        !events
            .iter()
            .any(|event| matches!(event, TurnEvent::ToolPreview { .. })),
        "no preview for a read-denied file: {events:?}"
    );
    assert!(
        events
            .iter()
            .any(|event| matches!(event, TurnEvent::ToolFinished(_))),
        "the call still settled without a leaked preview: {events:?}"
    );
}

// Verifies: gh #392 - **a streamed write emits ToolArgsDelta** carrying the
// argument fragment before the call settles.
#[tokio::test]
async fn a_streamed_write_emits_tool_args_delta() {
    let mut f = fixture(
        "stream",
        one_call_provider(
            "write",
            serde_json::json!({"path": "out.txt", "content": "hello\nworld\n"}),
        ),
    );
    let mut prompt = ScriptedPrompt {
        answer: Decision::Once,
        asked: 0,
    };
    let events = run(&mut f, &mut prompt).await;
    let delta = events.iter().find_map(|event| match event {
        TurnEvent::ToolArgsDelta { name, delta, .. } if name == "write" => Some(delta.clone()),
        _ => None,
    });
    let delta = delta.expect("a write args delta");
    assert!(
        delta.contains("hello"),
        "the delta carries arguments: {delta}"
    );
}
