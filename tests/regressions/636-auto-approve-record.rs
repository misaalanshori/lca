//! GitHub #636 §3: an auto-approved permission is recorded as one.
//!
//! The interface's FR-UI-18 countdown answers `once` after thirty seconds with
//! no human there. The allowance is the same, but the **record** must not be:
//! a log that says `once` for both a keypress and a countdown reports a
//! decision nobody made, and that is the one thing this feature must never do
//! (the countdown exists so a wedged prompt cannot hang a turn, not so an
//! approval can be attributed to the user).
//!
//! The row drives a real turn whose tool call needs permission, answers it with
//! `Decision::AutoOnce` (what `tick_permission` sends when the countdown fires),
//! and reads the session log: the `permission` record's own `decision` field is
//! `auto_once`, distinct from the human `once`.
//!
//! Verifies: FR-UI-18, gh #636 §3.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code: a panic here is a failed assertion.

use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use lca_core::{Agent, AgentConfig, TurnEvent, TurnSink};
use lca_permissions::{Decision, GrantStore, PermissionPrompt, ProposalDiff};
use lca_protocol::{PermissionDecision, Record};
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

/// The interface's countdown, standing in for a human: it answers `AutoOnce`,
/// exactly the value `tick_permission` sends when the clock runs out.
struct CountdownPrompt {
    asked: usize,
}

impl PermissionPrompt for CountdownPrompt {
    fn ask(&mut self, _action: &lca_permissions::Action) -> Decision {
        self.asked += 1;
        Decision::AutoOnce
    }
    fn review_proposals(&mut self, _diff: &ProposalDiff) -> bool {
        false
    }
}

/// The control: a human pressing `o`.
struct HumanPrompt;

impl PermissionPrompt for HumanPrompt {
    fn ask(&mut self, _action: &lca_permissions::Action) -> Decision {
        Decision::Once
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
    tools: ToolExecutor,
    provider: FakeProvider,
    config: AgentConfig,
}

fn fixture(name: &str) -> Fixture {
    let root = lca_testkit::scratch_path(&format!("regression-636-{name}"));
    let _ = std::fs::remove_dir_all(&root);
    let project = root.join("project");
    std::fs::create_dir_all(&project).expect("mkdir");
    // A sensitive read is the action that prompts in **every** mode (gh #215):
    // it is the shape FR-UI-18's countdown exists for, and the one a grant rule
    // or a trusted folder cannot answer for the user.
    std::fs::write(project.join(".env"), "SECRET=hunter2").expect("write");
    let store = SessionStore::new(root.join("data"));
    let session = store.create_session(&project, "test").expect("session");
    let grants = Arc::new(Mutex::new(
        GrantStore::open(&root.join("grants.json")).expect("grants"),
    ));
    // Trusted, so the only question in this turn is the tool gate's.
    grants.lock().expect("lock").trust_for_session(&project);
    let tools = ToolExecutor::new(
        Arc::new(NativeOps::default()),
        project.clone(),
        project.clone(),
        65536,
        Some(Duration::from_secs(30)),
    );
    let provider = FakeProvider::builder()
        .turn(|t| {
            t.tool_call("read", r#"{"path":".env"}"#)
                .usage(fake_usage(10, 5, 0, 10))
        })
        .turn(|t| t.text("done").usage(fake_usage(10, 5, 0, 10)))
        .build();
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
        tools,
        provider,
        config,
    }
}

fn permission_records(fixture: &Fixture) -> Vec<Record> {
    fixture
        .store
        .read(&fixture.session)
        .expect("read log")
        .records
        .into_iter()
        .filter(|record| matches!(record, Record::Permission { .. }))
        .collect()
}

async fn run_turn<P: PermissionPrompt>(fixture: &mut Fixture, prompt: &mut P) {
    let mut sink = Sink::default();
    let mut agent = Agent::new(
        &fixture.store,
        &fixture.session,
        &fixture.provider,
        &mut fixture.tools,
        fixture.grants.clone(),
        prompt,
        None,
        fixture.config.clone(),
    );
    let outcome = agent
        .run_turn("run it", &mut sink, &CancelFlag::new())
        .await;
    assert_eq!(outcome.status, lca_core::TurnStatus::Ok, "{outcome:?}");
}

/// Verifies: gh #636 §3 - the interface's countdown answer is recorded under its
/// own value, and the wire spelling is the one `docs/session-log-format.md`
/// documents.
#[tokio::test]
async fn an_auto_approved_permission_is_recorded_as_itself() {
    let mut f = fixture("auto");
    let mut prompt = CountdownPrompt { asked: 0 };
    run_turn(&mut f, &mut prompt).await;
    assert_eq!(prompt.asked, 1, "the gate asked once");

    let records = permission_records(&f);
    assert_eq!(records.len(), 1, "the answer is recorded: {records:?}");
    assert!(
        matches!(
            records[0],
            Record::Permission {
                decision: PermissionDecision::AutoOnce,
                ..
            }
        ),
        "the record names the auto-approve, not a human `once`: {:?}",
        records[0]
    );

    // The field a reader (or an audit tool) parses, not just the enum: the log
    // line says `auto_once`.
    let line = serde_json::to_value(&records[0]).expect("serialize");
    assert_eq!(
        line.get("decision").and_then(|d| d.as_str()),
        Some("auto_once"),
        "{line}"
    );
}

/// Verifies: gh #636 §3 - the control. A human's `once` still records `once`,
/// so the new value cannot pass by making every approval an auto-approve.
#[tokio::test]
async fn a_human_once_still_records_once() {
    let mut f = fixture("human");
    run_turn(&mut f, &mut HumanPrompt).await;

    let records = permission_records(&f);
    assert_eq!(records.len(), 1, "{records:?}");
    assert!(
        matches!(
            records[0],
            Record::Permission {
                decision: PermissionDecision::Once,
                ..
            }
        ),
        "{:?}",
        records[0]
    );
}
