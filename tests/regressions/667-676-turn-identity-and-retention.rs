//! Gh #667 + gh #676 regression rows: one stable active-branch turn identity
//! stamps checkpoints, `/tree`'s `to-turn-record` resolves through it, and an
//! evicted checkpoint refuses by name instead of restoring the session-start
//! baseline. Fails on `a86e2901` / `95f6fbee` (ordinal-only checkpoints and
//! silent baseline fallback).

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code: a panic here is a failed assertion.

use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use lca_ext_abi::ExtensionDispatch as _;
use lca_ext_host::{ExtHost, ExtensionLimits, HostEnvironment};
use lca_permissions::{Decision, GrantStore, PermissionPrompt, ProposalDiff, ScopeRoots};
use lca_protocol::{CapabilityError, CommandEffect, FORMAT_VERSION, Record, TurnStatus};
use lca_session::{Session, SessionStore};
use lca_tools::{SessionControlSource, SessionInfo, SharedSessionControl, SharedTurns, TurnSource};

const MANIFEST: &str = include_str!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/extensions/revert/extension.toml"
));
const COMPONENT: &[u8] = include_bytes!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/extensions/revert/fixtures/component.wasm"
));

struct Always;
impl PermissionPrompt for Always {
    fn ask(&mut self, _action: &lca_permissions::Action) -> Decision {
        Decision::Always
    }
    fn review_proposals(&mut self, _diff: &ProposalDiff) -> bool {
        false
    }
}

struct SessionSource {
    id: Arc<Mutex<Option<String>>>,
}

impl SessionControlSource for SessionSource {
    fn submit_prompt(&self, _text: &str) -> Result<(), CapabilityError> {
        Err(CapabilityError::Io("not used".to_string()))
    }
    fn abort_turn(&self) -> Result<(), CapabilityError> {
        Err(CapabilityError::Io("not used".to_string()))
    }
    fn session_info(&self) -> SessionInfo {
        SessionInfo {
            session_id: self.id.lock().unwrap().clone(),
            provider: None,
            model: None,
            context_used: None,
            context_limit: None,
            turn_running: false,
        }
    }
    fn switch_session(&self, _id: &str) -> Result<(), CapabilityError> {
        Err(CapabilityError::Io("not used".to_string()))
    }
}

struct Sandbox {
    root: PathBuf,
    workspace: PathBuf,
    private: PathBuf,
    roots: ScopeRoots,
    store: Arc<Mutex<GrantStore>>,
    session_store: Arc<SessionStore>,
    session: Arc<Mutex<Session>>,
}

fn sandbox(tag: &str) -> Sandbox {
    let root = lca_testkit::scratch_path(&format!("lca-667-676-{tag}"));
    let _ = std::fs::remove_dir_all(&root);
    let workspace = root.join("workspace");
    let private = root.join("private");
    let project = root.join("project");
    for dir in [
        &workspace,
        &private,
        &project,
        &root.join("config"),
        &root.join("data"),
        &root.join("tmp"),
    ] {
        std::fs::create_dir_all(dir).unwrap();
    }
    let roots = ScopeRoots {
        workspace: workspace.clone(),
        private: private.clone(),
        home_config: root.join("config"),
        temp: root.join("tmp"),
        state_dir: root.join("data"),
    };
    let store = Arc::new(Mutex::new(
        GrantStore::open(&root.join("grants.json")).unwrap(),
    ));
    let session_store = Arc::new(SessionStore::new(root.join("sessions")));
    let session = session_store
        .create_session(&project, "test")
        .expect("session");
    Sandbox {
        root,
        workspace,
        private,
        roots,
        store,
        session_store,
        session: Arc::new(Mutex::new(session)),
    }
}

impl Sandbox {
    fn env(&self) -> Arc<HostEnvironment> {
        Arc::new(HostEnvironment {
            roots: self.roots.clone(),
            prompt: Arc::new(Mutex::new(Always)),
            grant_store: self.store.clone(),
            project: self.workspace.clone(),
            proposals: None,
            dialogs: lca_permissions::SharedDialogs::default(),
        })
    }

    fn load(&self) -> Arc<lca_ext_host::WasmExtension> {
        let mut host = ExtHost::new(
            ExtensionLimits {
                memory_bytes: 64 * 1024 * 1024,
                fuel_per_call: 400_000_000,
                log_limit_bytes: 8192,
                cancel_grace: std::time::Duration::ZERO,
                on_crash: lca_ext_host::OnCrash::Disable,
                exclusive: false,
            },
            self.env(),
        );
        let handle = Arc::new(host.load(COMPONENT, MANIFEST).expect("revert loads"));
        let carrier: Arc<dyn std::any::Any + Send + Sync> =
            Arc::new(SharedSessionControl(Arc::new(SessionSource {
                id: Arc::new(Mutex::new(Some("session-a".to_string()))),
            })));
        handle.set_session_control_source(&carrier);
        let turns: Arc<dyn std::any::Any + Send + Sync> = Arc::new(SharedTurns(Arc::new(
            lca_core::StoreTurns::new(self.session_store.clone(), self.session.clone()),
        )));
        handle.set_turn_source(&turns);
        handle
    }

    fn write_ws(&self, name: &str, text: &str) {
        std::fs::write(self.workspace.join(name), text).unwrap();
    }

    fn read_ws(&self, name: &str) -> String {
        std::fs::read_to_string(self.workspace.join(name)).unwrap()
    }

    fn append_user(&self, id: &str, text: &str) {
        let session = self.session.lock().unwrap().clone();
        self.session_store
            .append(
                &session,
                Record::User {
                    v: FORMAT_VERSION,
                    ts: lca_session::now_ms(),
                    id: id.to_string(),
                    parent: None,
                    content: text.to_string(),
                    attachments: Vec::new(),
                    queue: None,
                },
            )
            .unwrap();
    }

    fn append_assistant(&self, id: &str, text: &str) {
        let session = self.session.lock().unwrap().clone();
        self.session_store
            .append(
                &session,
                Record::Assistant {
                    v: FORMAT_VERSION,
                    ts: lca_session::now_ms(),
                    id: id.to_string(),
                    parent: None,
                    content: vec![lca_protocol::ContentBlock::Text {
                        text: text.to_string(),
                    }],
                    reasoning: None,
                    reasoning_signature: None,
                    provider_thinking_level: None,
                    model: Some("test-model".to_string()),
                    provider: Some("openai-compatible".to_string()),
                    usage: None,
                },
            )
            .unwrap();
    }

    fn branch_at(&self, id: &str) {
        let session = self.session.lock().unwrap().clone();
        self.session_store.branch_at(&session, id).unwrap();
    }

    fn run_turn(
        &self,
        handle: &Arc<lca_ext_host::WasmExtension>,
        rt: &tokio::runtime::Runtime,
        user_id: &str,
        content: &str,
        file_after: &str,
    ) {
        self.append_user(user_id, content);
        assert_eq!(rt.block_on(handle.on_pre_turn("prompt")).unwrap(), None);
        self.write_ws("a.txt", file_after);
        rt.block_on(handle.on_post_turn_end(TurnStatus::Ok))
            .unwrap();
    }
}

fn runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("runtime")
}

fn command_text(handle: &Arc<lca_ext_host::WasmExtension>, argument: &str) -> String {
    let plan = handle
        .invoke_command("revert", argument)
        .expect("the command world answers");
    plan.into_iter()
        .filter_map(|effect| match effect {
            CommandEffect::ShowWidget(text) => Some(text),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("\n")
}

// Verifies: gh #667 - real SessionStore branch_at + StoreTurns + revert hooks:
// turn 3' gets its own record id/pre-state, `to-turn 3` and `to-turn-record`
// both restore 3''s exact pre-state (v3), and a record on the abandoned branch
// never matches the current branch's turn.
#[test]
fn a_branch_local_turn_restore_uses_that_branchs_pre_state_not_an_abandoned_checkpoint() {
    let sb = sandbox("branch");
    sb.write_ws("a.txt", "v0\n");
    let handle = sb.load();
    let rt = runtime();
    sb.run_turn(&handle, &rt, "r1", "turn one", "v1\n");
    sb.run_turn(&handle, &rt, "r2", "turn two", "v2\n");
    sb.run_turn(&handle, &rt, "r3", "turn three", "v3\n");
    sb.append_assistant("a3", "abandoned answer");

    // Branch back to turn 2 keeping the files (workspace stays v3).
    sb.branch_at("r2");
    // Continue with 3', whose pre-turn snapshot captures v3 and changes it.
    sb.run_turn(&handle, &rt, "r3b", "turn three prime", "v3b\n");
    sb.append_assistant("a3b", "new answer");

    // The shared host resolver follows the active branch only.
    let session = sb.session.lock().unwrap().clone();
    let records = sb.session_store.branch_records(&session).unwrap();
    assert_eq!(
        lca_core::turn_identity_at(&records, 3)
            .expect("turn 3 on active branch")
            .record_id,
        "r3b"
    );
    assert!(
        lca_core::turn_identity_of_record(&records, "r3").is_none(),
        "the abandoned turn 3 record is off the active branch"
    );
    assert_eq!(
        lca_core::turn_identity_of_record(&records, "a3b")
            .expect("assistant row maps to its turn")
            .record_id,
        "r3b"
    );
    let source = lca_core::StoreTurns::new(sb.session_store.clone(), sb.session.clone());
    assert_eq!(
        TurnSource::turn_at(&source, 3).unwrap().record_id,
        "r3b",
        "session-turns resolves branch-locally"
    );
    assert_eq!(TurnSource::turn_at(&source, 4), None);
    assert_eq!(TurnSource::current_turn(&source).unwrap().record_id, "r3b");

    let out = command_text(&handle, "to-turn 3");
    assert_eq!(
        sb.read_ws("a.txt"),
        "v3\n",
        "3' pre-state (v3), not abandoned 3's v2: {out}"
    );
    assert!(
        out.contains("the state before turn 3") && out.contains("reverted 1 file(s)"),
        "{out}"
    );

    // The selected assistant row's record id resolves to the same turn.
    sb.write_ws("a.txt", "v3b\n");
    let out = command_text(&handle, "to-turn-record a3b");
    assert_eq!(sb.read_ws("a.txt"), "v3\n", "{out}");
    assert!(out.contains("the state before turn 3"), "{out}");

    // An abandoned record id is refused without touching the workspace.
    sb.write_ws("a.txt", "keep\n");
    let refused = command_text(&handle, "to-turn-record r3");
    assert!(
        refused.contains("active branch") && refused.contains("r3"),
        "{refused}"
    );
    assert_eq!(sb.read_ws("a.txt"), "keep\n");
}

// Verifies: gh #676 - through the real WASM guest + host session store, an
// evicted turn refuses by name naming retention and leaves workspace bytes
// untouched, while turn 1 still restores the session-start baseline.
#[test]
fn an_evicted_checkpoint_restore_refuses_by_name_naming_retention_and_leaves_the_workspace_untouched()
 {
    let sb = sandbox("retention");
    sb.write_ws("a.txt", "start\n");
    let handle = sb.load();
    let rt = runtime();
    let total = 11u32;
    for step in 1..=total {
        let id = format!("r{step}");
        let value = format!("v{step}\n");
        sb.run_turn(&handle, &rt, &id, &format!("turn {step}"), &value);
    }
    sb.write_ws("a.txt", "untouched\n");
    let out = command_text(&handle, "to-turn 2");
    assert!(
        out.contains("turn 2")
            && out.contains("no longer retained")
            && out.contains("keeps the last 8 turns"),
        "refusal names the turn and retention: {out}"
    );
    assert_eq!(sb.read_ws("a.txt"), "untouched\n", "workspace untouched");
    assert!(
        !out.contains("the state before turn 2"),
        "no success copy on refusal: {out}"
    );

    let out = command_text(&handle, "to-turn 1");
    assert_eq!(
        sb.read_ws("a.txt"),
        "start\n",
        "turn 1 resolves to the session-start baseline: {out}"
    );
    assert!(out.contains("the state before turn 1"), "{out}");
    let _ = &sb.private;
    let _ = &sb.root;
}
