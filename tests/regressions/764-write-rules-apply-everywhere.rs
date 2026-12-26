//! Gh #764: write rules apply inside the project and to extension writes.
//!
//! Verifies: gh #764 - a deny rule refuses `write`/`edit` inside the project,
//! an ordinary write stays silent, and extension `fs_write`/`fs_delete` ask for
//! credential and project-control files and obey the rules.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code.

use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use lca_core::{Agent, AgentConfig, TurnEvent, TurnSink};
use lca_ext_abi::ExtensionDispatch as _;
use lca_permissions::rule_entry::{RuleVerb, compile};
use lca_permissions::{
    Action, Decision, FsMode, GrantStore, PermissionPrompt, ProposalDiff, RuleDecision, RuleScope,
    ScopeGrant, ScopeRoots, ScopedRule,
};
use lca_protocol::{CapabilityError, PermissionDecision, Record, ToolCall, ToolResultStatus};
use lca_session::SessionStore;
use lca_testkit::{FakeProvider, fake_usage};
use lca_tools::{CancelFlag, Capabilities, CapabilityGrants, NativeOps, ToolExecutor};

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

impl ScriptedPrompt {
    fn new(answer: Decision) -> ScriptedPrompt {
        ScriptedPrompt { answer, asked: 0 }
    }
}

impl PermissionPrompt for ScriptedPrompt {
    fn ask(&mut self, _action: &Action) -> Decision {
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
    tools: ToolExecutor,
    provider: FakeProvider,
    config: AgentConfig,
}

fn fixture(name: &str, project_body: Option<&str>, calls: &[(&str, serde_json::Value)]) -> Fixture {
    let root = lca_testkit::scratch_path(&format!("reg764-{name}"));
    let _ = std::fs::remove_dir_all(&root);
    let project = root.join("project");
    std::fs::create_dir_all(&project).expect("mkdir");
    if let Some(body) = project_body {
        std::fs::write(project.join("muffin-recipe.txt"), body).expect("seed");
    }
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
    let mut builder = FakeProvider::builder();
    for (tool, args) in calls {
        let tool = tool.to_string();
        let args = args.to_string();
        builder = builder
            .turn(move |t| t.tool_call(&tool, &args).usage(fake_usage(10, 5, 0, 10)))
            .turn(|t| t.text("done").usage(fake_usage(10, 5, 0, 10)));
    }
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
        provider: builder.build(),
        config,
    }
}

async fn run_turn(f: &mut Fixture, prompt: &mut ScriptedPrompt, input: &str) -> Sink {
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
    sink
}

fn results(sink: &Sink) -> Vec<lca_protocol::ToolResult> {
    sink.0
        .iter()
        .filter_map(|event| match event {
            TurnEvent::ToolFinished(result) => Some(result.clone()),
            _ => None,
        })
        .collect()
}

fn permission_records(f: &Fixture) -> Vec<Record> {
    f.store
        .read(&f.session)
        .expect("read log")
        .records
        .into_iter()
        .filter(|record| matches!(record, Record::Permission { .. }))
        .collect()
}

fn add_rule(f: &Fixture, decision: RuleDecision, rule: ScopedRule) {
    f.grants
        .lock()
        .unwrap()
        .add_rule(&f.project, RuleScope::Project, decision, rule)
        .expect("add rule");
}

// Verifies: gh #764 - a deny write rule refuses `write` and `edit` inside the
// project with no question, one denied record each, and the file unchanged.
#[tokio::test]
async fn a_deny_rule_refuses_a_write_and_an_edit_inside_the_project() {
    let calls = [
        (
            "write",
            serde_json::json!({"path": "muffin-recipe.txt", "content": "changed"}),
        ),
        (
            "edit",
            serde_json::json!({"path": "muffin-recipe.txt", "edits": [{"oldText": "flour sugar", "newText": "changed"}]}),
        ),
    ];
    let mut f = fixture("deny-write-edit", Some("flour sugar"), &calls);
    add_rule(
        &f,
        RuleDecision::Deny,
        ScopedRule::new(RuleVerb::Write, "*muffin-recipe.txt"),
    );
    let mut prompt = ScriptedPrompt::new(Decision::Once);
    for (index, expected) in [("write", 1usize), ("edit", 2usize)] {
        let sink = run_turn(&mut f, &mut prompt, "change the recipe").await;
        let results = results(&sink);
        assert_eq!(
            results[0].status,
            ToolResultStatus::Denied,
            "{index}: {}",
            results[0].content
        );
        assert_eq!(prompt.asked, 0, "a deny rule never asks");
        let records = permission_records(&f);
        assert_eq!(records.len(), expected, "one record per denied call");
        assert!(
            matches!(
                records.last(),
                Some(Record::Permission {
                    decision: PermissionDecision::Denied,
                    ..
                })
            ),
            "{:?}",
            records.last()
        );
        assert_eq!(
            std::fs::read_to_string(f.project.join("muffin-recipe.txt")).unwrap(),
            "flour sugar",
            "the file is unchanged"
        );
    }
}

// Verifies: gh #764 - a deny rule refuses creating a new file.
#[tokio::test]
async fn a_deny_rule_refuses_a_new_file() {
    let calls = [(
        "write",
        serde_json::json!({"path": "new.txt", "content": "x"}),
    )];
    let mut f = fixture("deny-new", None, &calls);
    add_rule(
        &f,
        RuleDecision::Deny,
        ScopedRule::new(RuleVerb::Write, "*new.txt"),
    );
    let mut prompt = ScriptedPrompt::new(Decision::Once);
    let sink = run_turn(&mut f, &mut prompt, "create the file").await;
    assert_eq!(results(&sink)[0].status, ToolResultStatus::Denied);
    assert_eq!(prompt.asked, 0);
    assert!(!f.project.join("new.txt").exists(), "no file was created");
}

// Verifies: gh #764 - no rule, ordinary in-workspace write: Ok, no question,
// no permission record, in a trusted and an untrusted project.
#[tokio::test]
async fn an_ordinary_write_stays_silent() {
    for mode in ["trusted", "untrusted"] {
        let calls = [(
            "write",
            serde_json::json!({"path": "notes.txt", "content": "hello"}),
        )];
        let mut f = fixture(&format!("ordinary-{mode}"), None, &calls);
        if mode == "trusted" {
            f.grants.lock().unwrap().trust_for_session(&f.project);
        }
        let mut prompt = ScriptedPrompt::new(Decision::Denied);
        let sink = run_turn(&mut f, &mut prompt, "write notes").await;
        assert_eq!(
            results(&sink)[0].status,
            ToolResultStatus::Ok,
            "{mode}: {}",
            results(&sink)[0].content
        );
        assert_eq!(prompt.asked, 0, "{mode}: no question");
        assert!(
            permission_records(&f).is_empty(),
            "{mode}: no record without a decision"
        );
        assert_eq!(
            std::fs::read_to_string(f.project.join("notes.txt")).unwrap(),
            "hello"
        );
    }
}

// Verifies: gh #764 - an allow write rule allows and records once, silently.
#[tokio::test]
async fn an_allowed_write_is_recorded() {
    let calls = [(
        "write",
        serde_json::json!({"path": "notes.txt", "content": "hello"}),
    )];
    let mut f = fixture("allowed", None, &calls);
    add_rule(
        &f,
        RuleDecision::Allow,
        ScopedRule::new(RuleVerb::Write, "*notes.txt"),
    );
    let mut prompt = ScriptedPrompt::new(Decision::Denied);
    let sink = run_turn(&mut f, &mut prompt, "write notes").await;
    assert_eq!(results(&sink)[0].status, ToolResultStatus::Ok);
    assert_eq!(prompt.asked, 0, "an allow rule never asks");
    let records = permission_records(&f);
    assert_eq!(records.len(), 1, "the allowance is recorded");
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

struct ExtensionPrompt {
    answer: Decision,
    asked: Arc<Mutex<Vec<String>>>,
}

impl PermissionPrompt for ExtensionPrompt {
    fn ask(&mut self, action: &Action) -> Decision {
        self.asked.lock().unwrap().push(action.display());
        self.answer
    }
    fn review_proposals(&mut self, _diff: &ProposalDiff) -> bool {
        false
    }
}

struct Extension {
    project: PathBuf,
    store: Arc<Mutex<GrantStore>>,
    asked: Arc<Mutex<Vec<String>>>,
    cap: Capabilities,
}

impl Extension {
    fn new(name: &str, answer: Decision) -> Extension {
        let root = lca_testkit::scratch_path(&format!("reg764-ext-{name}"));
        let _ = std::fs::remove_dir_all(&root);
        for dir in ["workspace", "private", "config", "data", "tmp"] {
            std::fs::create_dir_all(root.join(dir)).expect("mkdir");
        }
        let project = root.join("workspace");
        let store = Arc::new(Mutex::new(
            GrantStore::open(&root.join("grants.json")).expect("store"),
        ));
        let asked = Arc::new(Mutex::new(Vec::new()));
        let prompt: Arc<Mutex<dyn PermissionPrompt>> = Arc::new(Mutex::new(ExtensionPrompt {
            answer,
            asked: asked.clone(),
        }));
        let cap = Capabilities::new(
            "session-query",
            CapabilityGrants {
                fs: vec![ScopeGrant::parse("workspace", FsMode::ReadWrite).expect("scope")],
                fs_declared: true,
                ..Default::default()
            },
            ScopeRoots {
                workspace: project.clone(),
                private: root.join("private"),
                home_config: root.join("config"),
                temp: root.join("tmp"),
                state_dir: root.join("data"),
            },
            prompt,
            store.clone(),
            project.clone(),
            None,
        );
        Extension {
            project,
            store,
            asked,
            cap,
        }
    }

    fn asks(&self) -> usize {
        self.asked.lock().unwrap().len()
    }

    fn deny_write(&self, typed: &str) {
        let compiled = compile(&format!("write {typed}"), &self.project).expect("compiles");
        self.store
            .lock()
            .unwrap()
            .add_rule(
                &self.project,
                RuleScope::Project,
                RuleDecision::Deny,
                compiled,
            )
            .expect("add rule");
    }
}

// Verifies: gh #764 - extension write and delete follow the rules: deny refuses
// without asking, ordinary writes are silent, credential and project-control
// files ask, and extension data files keep working silently.
#[test]
fn an_extension_write_follows_the_rules() {
    // Deny write: refused, recorded, no question, nothing written or deleted.
    let ext = Extension::new("deny", Decision::Denied);
    ext.deny_write("src/a.txt");
    let err = ext
        .cap
        .fs_write("workspace", "src/a.txt", b"x")
        .expect_err("deny rule refuses");
    assert!(
        matches!(&err, CapabilityError::Permission(detail) if detail.contains("a permission rule denies writing src/a.txt")),
        "{err:?}"
    );
    assert_eq!(ext.asks(), 0, "a deny rule never asks");
    assert!(!ext.project.join("src/a.txt").exists());
    std::fs::create_dir_all(ext.project.join("src")).expect("mkdir");
    std::fs::write(ext.project.join("src/a.txt"), b"keep").expect("seed");
    let err = ext
        .cap
        .fs_delete("workspace", "src/a.txt")
        .expect_err("deny rule refuses delete");
    assert!(
        matches!(&err, CapabilityError::Permission(detail) if detail.contains("a permission rule denies writing src/a.txt")),
        "{err:?}"
    );
    assert_eq!(ext.asks(), 0);
    assert!(ext.project.join("src/a.txt").exists(), "the file survives");

    // None, ordinary file: written and deleted silently.
    let ext = Extension::new("ordinary", Decision::Denied);
    ext.cap
        .fs_write("workspace", "src/a.txt", b"x")
        .expect("ordinary write");
    assert_eq!(ext.asks(), 0);
    assert!(ext.project.join("src/a.txt").exists());
    ext.cap
        .fs_delete("workspace", "src/a.txt")
        .expect("ordinary delete");
    assert_eq!(ext.asks(), 0);
    assert!(!ext.project.join("src/a.txt").exists());

    // Credential files ask; a yes writes and a no refuses.
    for path in [".env", ".envrc"] {
        let ext = Extension::new(
            &format!("cred-{}", path.trim_start_matches('.')),
            Decision::Once,
        );
        ext.cap
            .fs_write("workspace", path, b"x")
            .expect("approved credential write");
        assert_eq!(ext.asks(), 1, "{path} asks once on write");
        assert!(ext.project.join(path).exists());
        ext.cap
            .fs_delete("workspace", path)
            .expect("approved credential delete");
        assert_eq!(ext.asks(), 2, "{path} asks once on delete");
        assert!(!ext.project.join(path).exists());
    }
    let ext = Extension::new("cred-declined", Decision::Denied);
    let err = ext
        .cap
        .fs_write("workspace", ".env", b"x")
        .expect_err("declined");
    assert!(
        matches!(&err, CapabilityError::Permission(detail) if detail.contains("the user declined writing .env")),
        "{err:?}"
    );
    assert_eq!(ext.asks(), 1);
    assert!(!ext.project.join(".env").exists());

    // Project control files ask on write and delete.
    for path in [
        ".lca/config.toml",
        ".lca/mcp.json",
        ".lca/extensions.toml",
        ".lca/extensions/demo/extension.toml",
        ".lca/extensions/demo/component.wasm",
    ] {
        let tag = path.replace(['/', '.'], "-");
        let ext = Extension::new(&format!("control-w-{tag}"), Decision::Once);
        ext.cap
            .fs_write("workspace", path, b"x")
            .unwrap_or_else(|err| panic!("{path} approved write: {err:?}"));
        assert_eq!(ext.asks(), 1, "{path} asks once on write");
        assert!(ext.project.join(path).exists());

        let ext = Extension::new(&format!("control-d-{tag}"), Decision::Once);
        std::fs::create_dir_all(ext.project.join(path).parent().unwrap()).expect("mkdir");
        std::fs::write(ext.project.join(path), b"keep").expect("seed");
        ext.cap
            .fs_delete("workspace", path)
            .unwrap_or_else(|err| panic!("{path} approved delete: {err:?}"));
        assert_eq!(ext.asks(), 1, "{path} asks once on delete");
        assert!(!ext.project.join(path).exists());
    }
    let ext = Extension::new("control-declined", Decision::Denied);
    let err = ext
        .cap
        .fs_write("workspace", ".lca/config.toml", b"x")
        .expect_err("declined");
    assert!(
        matches!(&err, CapabilityError::Permission(detail) if detail.contains("the user declined writing .lca/config.toml")),
        "{err:?}"
    );
    assert_eq!(ext.asks(), 1);
    assert!(!ext.project.join(".lca/config.toml").exists());

    // Extension data under `.lca` keeps working silently.
    for path in [
        ".lca/kanban/board.json",
        ".lca/extensions/project-memory/MEMORY.md",
        ".lca/skills/demo/SKILL.md",
    ] {
        let tag = path.replace(['/', '.'], "-");
        let ext = Extension::new(&format!("data-{tag}"), Decision::Denied);
        ext.cap
            .fs_write("workspace", path, b"x")
            .unwrap_or_else(|err| panic!("{path} silent write: {err:?}"));
        assert_eq!(ext.asks(), 0, "{path} does not ask");
        assert!(ext.project.join(path).exists());
        ext.cap
            .fs_delete("workspace", path)
            .unwrap_or_else(|err| panic!("{path} silent delete: {err:?}"));
        assert_eq!(ext.asks(), 0, "{path} delete does not ask");
        assert!(!ext.project.join(path).exists());
    }
}

// Verifies: gh #764 - a native patch whose second file is declined names `.env`
// and puts the earlier updated file back.
#[tokio::test]
async fn a_patch_with_a_declined_file_changes_nothing() {
    let root = lca_testkit::scratch_path("reg764-patch");
    let _ = std::fs::remove_dir_all(&root);
    for dir in ["workspace", "private", "config", "data", "tmp"] {
        std::fs::create_dir_all(root.join(dir)).expect("mkdir");
    }
    let project = root.join("workspace");
    std::fs::write(project.join("a.txt"), "alpha\nbeta\n").expect("seed");
    let store = Arc::new(Mutex::new(
        GrantStore::open(&root.join("grants.json")).expect("store"),
    ));
    let asked = Arc::new(Mutex::new(Vec::new()));
    let prompt: Arc<Mutex<dyn PermissionPrompt>> = Arc::new(Mutex::new(ExtensionPrompt {
        answer: Decision::Denied,
        asked: asked.clone(),
    }));
    let cap = Arc::new(Capabilities::new(
        "patch",
        patch::manifest_grants(),
        ScopeRoots {
            workspace: project.clone(),
            private: root.join("private"),
            home_config: root.join("config"),
            temp: root.join("tmp"),
            state_dir: root.join("data"),
        },
        prompt,
        store,
        project.clone(),
        None,
    ));
    let native = patch::Patch::new(cap);
    let envelope = concat!(
        "*** Begin Patch\n",
        "*** Update File: a.txt\n",
        "@@\n",
        "-alpha\n",
        "+ALPHA\n",
        "*** Add File: .env\n",
        "+KEY=secret\n",
        "*** End Patch"
    );
    let call = ToolCall {
        call_id: "c1".to_string(),
        name: "patch".to_string(),
        arguments: serde_json::json!({"patch_text": envelope}).to_string(),
        parent_call_id: None,
    };
    let result = native.execute_tool(&call).await.expect("patch answers");
    assert_eq!(result.status, ToolResultStatus::Error, "{}", result.content);
    assert!(result.content.contains(".env"), "{}", result.content);
    assert_eq!(
        std::fs::read_to_string(project.join("a.txt")).unwrap(),
        "alpha\nbeta\n",
        "the earlier update was rolled back"
    );
    assert!(
        !project.join(".env").exists(),
        "the declined file was not written"
    );
    assert_eq!(
        asked.lock().unwrap().len(),
        1,
        "the sensitive add asked once"
    );
}
