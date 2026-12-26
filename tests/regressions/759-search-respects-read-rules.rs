//! Gh #759: searches follow the rules for reading.
//!
//! Verifies: gh #759 - `grep` skips a credential file without an approval and
//! says so, and `grep`, `glob` and `list` leave out what a deny rule covers.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code.

use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use lca_core::{Agent, AgentConfig, TurnEvent, TurnSink};
use lca_permissions::rule_entry::compile;
use lca_permissions::{
    Decision, GrantStore, PermissionMode, PermissionPrompt, ProposalDiff, RuleDecision, RuleScope,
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

impl Sink {
    fn results(self) -> Vec<ToolResult> {
        self.0
            .into_iter()
            .filter_map(|event| match event {
                TurnEvent::ToolFinished(result) => Some(result),
                _ => None,
            })
            .collect()
    }
}

struct ScriptedPrompt {
    answer: Decision,
    asked: usize,
}

impl ScriptedPrompt {
    fn new(answer: Decision) -> ScriptedPrompt {
        ScriptedPrompt { answer, asked: 0 }
    }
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
    let root = lca_testkit::scratch_path(&format!("reg759-{name}"));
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

async fn run_turn(f: &mut Fixture, prompt: &mut ScriptedPrompt, input: &str) -> Vec<ToolResult> {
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
    let outcome = agent.run_turn(input, &mut sink, &CancelFlag::new()).await;
    assert_eq!(outcome.status, lca_core::TurnStatus::Ok, "{outcome:?}");
    sink.results()
}

fn deny_read(f: &Fixture, typed: &str) {
    let compiled = compile(&format!("read {typed}"), &f.project)
        .unwrap_or_else(|err| panic!("`read {typed}` compiles: {err}"));
    f.grants
        .lock()
        .unwrap()
        .add_rule(&f.project, RuleScope::Project, RuleDecision::Deny, compiled)
        .expect("add rule");
}

// Verifies: gh #759 - `grep` over a folder with `.env` skips it in ask, trusted
// and yolo modes, names it, and asks nothing.
#[tokio::test]
async fn grep_over_a_directory_skips_credential_files_and_says_so() {
    for mode in ["ask", "trusted", "yolo"] {
        let mut f = fixture(
            &format!("grep-{mode}"),
            one_call_provider("grep", serde_json::json!({"pattern": "KEY"})),
        );
        std::fs::write(f.project.join(".env"), "KEY=one\n").expect("write .env");
        std::fs::write(f.project.join("a.txt"), "KEY=two\n").expect("write a.txt");
        match mode {
            "trusted" => f.grants.lock().unwrap().trust_for_session(&f.project),
            "yolo" => f
                .grants
                .lock()
                .unwrap()
                .set_permission_mode(PermissionMode::Yolo),
            _ => {}
        }
        let mut prompt = ScriptedPrompt::new(Decision::Denied);
        let results = run_turn(&mut f, &mut prompt, "search for KEY").await;
        assert_eq!(prompt.asked, 0, "{mode}: a search skips without asking");
        let text = &results[0].content;
        assert!(
            text.contains("a.txt:1: KEY=two"),
            "{mode}: the ordinary file is searched: {text}"
        );
        assert!(
            !text.contains("KEY=one"),
            "{mode}: the credential file is not searched: {text}"
        );
        assert!(
            text.contains(
                "1 file was skipped because it needs approval: .env. Open it with the read tool to ask for it."
            ),
            "{mode}: the skip names the file: {text}"
        );
    }
}

// Verifies: gh #759 - a read deny rule applies to grep over the folder that
// holds the denied folder.
#[tokio::test]
async fn a_read_deny_rule_covers_grep_over_the_parent_directory() {
    let mut f = fixture(
        "deny-grep",
        one_call_provider("grep", serde_json::json!({"pattern": "KEY"})),
    );
    std::fs::create_dir_all(f.project.join("secrets")).expect("mkdir");
    std::fs::write(f.project.join("secrets/key.txt"), "KEY=secret\n").expect("write secret");
    std::fs::write(f.project.join("a.txt"), "KEY=kept\n").expect("write kept");
    deny_read(&f, "secrets/*");
    let mut prompt = ScriptedPrompt::new(Decision::Denied);
    let results = run_turn(&mut f, &mut prompt, "search for KEY").await;
    assert_eq!(prompt.asked, 0, "a deny rule never asks");
    let text = &results[0].content;
    assert!(text.contains("a.txt:1: KEY=kept"), "{text}");
    assert!(!text.contains("KEY=secret"), "{text}");
    assert!(
        text.contains("1 entry is hidden by a permission rule."),
        "{text}"
    );
}

// Verifies: gh #759 - a deny rule hides a matching name from both `glob` and
// `list`, and both say an entry is hidden.
#[tokio::test]
async fn a_read_deny_rule_hides_names_from_glob_and_list() {
    for (tool, args) in [
        ("glob", serde_json::json!({"pattern": "**/*"})),
        ("list", serde_json::json!({"path": "."})),
    ] {
        let mut f = fixture(&format!("hide-{tool}"), one_call_provider(tool, args));
        std::fs::write(f.project.join("hidden.txt"), "x").expect("write hidden");
        std::fs::write(f.project.join("kept.txt"), "x").expect("write kept");
        deny_read(&f, "*hidden.txt");
        let mut prompt = ScriptedPrompt::new(Decision::Denied);
        let results = run_turn(&mut f, &mut prompt, "find files").await;
        assert_eq!(prompt.asked, 0, "{tool}: a deny rule never asks");
        let text = &results[0].content;
        assert!(text.contains("kept.txt"), "{tool}: {text}");
        assert!(!text.contains("hidden.txt"), "{tool}: {text}");
        assert!(
            text.contains("1 entry is hidden by a permission rule."),
            "{tool}: {text}"
        );
    }
}

// Verifies: gh #759 - `glob` with an outside path is refused by a read deny
// rule for that folder.
#[tokio::test]
async fn glob_with_an_outside_path_is_subject_to_read_deny_rules() {
    let args = serde_json::json!({"pattern": "**/*", "path": "../denied-outside"});
    let mut f = fixture("deny-glob-outside", one_call_provider("glob", args));
    let outside = f.root.join("denied-outside");
    std::fs::create_dir_all(&outside).expect("mkdir outside");
    std::fs::write(outside.join("x.txt"), "x").expect("write");
    deny_read(&f, "*denied-outside");
    let mut prompt = ScriptedPrompt::new(Decision::Denied);
    let results = run_turn(&mut f, &mut prompt, "find files outside").await;
    assert_eq!(prompt.asked, 0, "a deny rule never asks");
    assert_eq!(
        results[0].status,
        ToolResultStatus::Denied,
        "{:?}",
        results[0]
    );
    assert!(
        results[0]
            .content
            .starts_with("A permission rule denied this action"),
        "{}",
        results[0].content
    );
}

// Verifies: gh #759 - `grep` with `path: ".env"` asks once, and a yes searches
// the file with no skip note.
#[tokio::test]
async fn a_credential_file_named_directly_is_searched_after_a_yes() {
    let args = serde_json::json!({"pattern": "KEY", "path": ".env"});
    let mut f = fixture("named-file", one_call_provider("grep", args));
    std::fs::write(f.project.join(".env"), "KEY=one\n").expect("write .env");
    let mut prompt = ScriptedPrompt::new(Decision::Once);
    let results = run_turn(&mut f, &mut prompt, "search the env file").await;
    assert_eq!(prompt.asked, 1, "the named credential file asks once");
    let text = &results[0].content;
    assert!(text.contains("KEY=one"), "{text}");
    assert!(
        !text.contains("skipped because it needs approval"),
        "an approved named search has no skip note: {text}"
    );
}

// Verifies: gh #759 - after "Always" on `read .env`, a later search includes it.
#[tokio::test]
async fn an_always_answer_brings_the_file_back_into_searches() {
    let provider = FakeProvider::builder()
        .turn(|t| {
            t.tool_call("read", r#"{"path":".env"}"#)
                .usage(fake_usage(10, 5, 0, 10))
        })
        .turn(|t| t.text("done").usage(fake_usage(10, 5, 0, 10)))
        .turn(|t| {
            t.tool_call("grep", r#"{"pattern":"KEY"}"#)
                .usage(fake_usage(10, 5, 0, 10))
        })
        .turn(|t| t.text("done").usage(fake_usage(10, 5, 0, 10)))
        .build();
    let mut f = fixture("always", provider);
    std::fs::write(f.project.join(".env"), "KEY=one\n").expect("write .env");
    std::fs::write(f.project.join("a.txt"), "KEY=two\n").expect("write a.txt");
    let mut prompt = ScriptedPrompt::new(Decision::Always);
    let first = run_turn(&mut f, &mut prompt, "read the env file").await;
    assert_eq!(prompt.asked, 1, "the read asked once");
    assert_eq!(
        first[0].status,
        ToolResultStatus::Ok,
        "{}",
        first[0].content
    );
    let second = run_turn(&mut f, &mut prompt, "search for KEY").await;
    assert_eq!(prompt.asked, 1, "the search did not ask again");
    let text = &second[0].content;
    assert!(
        text.contains("KEY=one"),
        "the approved file is searched: {text}"
    );
    assert!(
        !text.contains("skipped because it needs approval"),
        "{text}"
    );
}
