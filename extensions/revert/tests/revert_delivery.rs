//! Delivery rows for the committed WASM guest (gh #224): the component runs
//! through `ExtHost` with its real manifest, real scratch roots, and a scripted
//! dialog prompter. Verifies the sandbox boundary, the `.git` non-interference
//! claim, the diff/revert acceptance criteria, the modal flow, and the
//! ungranted/escaping refusals.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code: a panic here is a failed assertion.

use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use lca_ext_abi::ExtensionDispatch as _;
use lca_ext_host::{ExtHost, ExtensionLimits, HostEnvironment};
use lca_permissions::{
    Answer, AnswerPick, Decision, DialogPrompt, GrantStore, PermissionPrompt, ProposalDiff,
    Question, ScopeRoots, SharedDialogs,
};
use lca_protocol::{CapabilityError, CommandEffect, TurnStatus};
use lca_tools::{SessionControlSource, SessionInfo, SharedSessionControl};

const NAME: &str = "revert";
const MANIFEST: &str = include_str!("../extension.toml");
const COMPONENT: &[u8] = include_bytes!("../fixtures/component.wasm");

const MODE_LATEST: &str = "Revert the latest turn";
const MODE_START: &str = "Revert everything since the session start";
const MODE_FILES: &str = "Select specific files…";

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

#[derive(Default)]
struct ScriptedDialogs {
    select_choice: Option<String>,
    select_options: Vec<String>,
    select_titles: Vec<String>,
    answers: Option<Vec<Answer>>,
    questions: Vec<Question>,
    notifications: Vec<(String, String)>,
}

impl DialogPrompt for ScriptedDialogs {
    fn confirm(&mut self, _title: &str, _message: &str) -> bool {
        false
    }
    fn select(&mut self, title: &str, options: &[String]) -> Option<String> {
        self.select_titles.push(title.to_string());
        self.select_options = options.to_vec();
        self.select_choice.clone()
    }
    fn input(&mut self, _label: &str, _placeholder: Option<&str>) -> Option<String> {
        None
    }
    fn notify(&mut self, message: &str, level: &str) {
        self.notifications
            .push((message.to_string(), level.to_string()));
    }
    fn questionnaire(&mut self, _title: &str, questions: &[Question]) -> Option<Vec<Answer>> {
        self.questions = questions.to_vec();
        self.answers.clone()
    }
}

struct Sandbox {
    root: PathBuf,
    workspace: PathBuf,
    private: PathBuf,
    roots: ScopeRoots,
    store: Arc<Mutex<GrantStore>>,
    dialogs: Arc<Mutex<ScriptedDialogs>>,
    shared: SharedDialogs,
    session_id: Arc<Mutex<Option<String>>>,
}

fn sandbox(tag: &str) -> Sandbox {
    let root = lca_testkit::scratch_path(&format!("lca-revert-224-{tag}"));
    let _ = std::fs::remove_dir_all(&root);
    let workspace = root.join("workspace");
    let private = root.join("private");
    for dir in [
        &workspace,
        &private,
        &root.join("config"),
        &root.join("data"),
        &root.join("tmp"),
    ] {
        std::fs::create_dir_all(dir).expect("mkdir");
    }
    let roots = ScopeRoots {
        workspace: workspace.clone(),
        private: private.clone(),
        home_config: root.join("config"),
        temp: root.join("tmp"),
        state_dir: root.join("data"),
    };
    let store = Arc::new(Mutex::new(
        GrantStore::open(&root.join("grants.json")).expect("grant store"),
    ));
    let scripted = Arc::new(Mutex::new(ScriptedDialogs::default()));
    let shared = SharedDialogs::default();
    shared.set(scripted.clone());
    let session_id = Arc::new(Mutex::new(Some("session-a".to_string())));
    Sandbox {
        root,
        workspace,
        private,
        roots,
        store,
        dialogs: scripted,
        shared,
        session_id,
    }
}

impl Sandbox {
    fn env(&self) -> Arc<HostEnvironment> {
        Arc::new(HostEnvironment {
            roots: self.roots.clone(),
            prompt: Arc::new(Mutex::new(Always)),
            dialogs: self.shared.clone(),
            grant_store: self.store.clone(),
            project: self.workspace.clone(),
            proposals: None,
        })
    }

    fn load(&self, manifest: &str) -> Arc<lca_ext_host::WasmExtension> {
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
        let handle = Arc::new(host.load(COMPONENT, manifest).expect("component loads"));
        let carrier: Arc<dyn std::any::Any + Send + Sync> =
            Arc::new(SharedSessionControl(Arc::new(SessionSource {
                id: self.session_id.clone(),
            })));
        handle.set_session_control_source(&carrier);
        handle
    }

    fn ws(&self, path: &str, text: &str) {
        let full = self.workspace.join(path);
        if let Some(parent) = full.parent() {
            std::fs::create_dir_all(parent).expect("mkdir");
        }
        std::fs::write(full, text).expect("write");
    }

    fn ws_text(&self, path: &str) -> Option<String> {
        std::fs::read_to_string(self.workspace.join(path)).ok()
    }

    fn ws_exists(&self, path: &str) -> bool {
        self.workspace.join(path).exists()
    }

    fn private_files(&self) -> Vec<PathBuf> {
        let mut out = Vec::new();
        let base = self.private.join(NAME);
        let mut stack = vec![base];
        while let Some(dir) = stack.pop() {
            let Ok(entries) = std::fs::read_dir(&dir) else {
                continue;
            };
            for entry in entries.flatten() {
                let path = entry.path();
                if path.is_dir() {
                    stack.push(path);
                } else {
                    out.push(path);
                }
            }
        }
        out.sort();
        out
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

fn pre_turn(handle: &Arc<lca_ext_host::WasmExtension>, rt: &tokio::runtime::Runtime) {
    assert_eq!(
        rt.block_on(handle.on_pre_turn("prompt")).expect("pre-turn"),
        None
    );
}

fn post_turn(handle: &Arc<lca_ext_host::WasmExtension>, rt: &tokio::runtime::Runtime) {
    rt.block_on(handle.on_post_turn_end(TurnStatus::Ok))
        .expect("post-turn");
}

fn manifest_without_fs() -> String {
    let mut out = String::new();
    for line in MANIFEST.lines() {
        if line.trim_start().starts_with("[capabilities.fs]") {
            break;
        }
        out.push_str(line);
        out.push('\n');
    }
    out
}

// Verifies: gh #224 AC5 - the guest declares the two worlds and the dialog
// flag, holds only `fs` (workspace + private read-write), and reaches the
// workspace solely through the host's `fs` capability: with the fs grant
// stripped the first call is refused by name and nothing is written.
#[test]
fn the_wasm_revert_guest_uses_only_granted_capabilities() {
    let sb = sandbox("caps");
    sb.ws("a.txt", "one\n");
    let handle = sb.load(MANIFEST);
    let worlds = handle.worlds();
    assert!(worlds.contains(&lca_ext_abi::World::Command));
    assert!(worlds.contains(&lca_ext_abi::World::Hooks));
    let spec = handle.command_specs().expect("spec").remove(0);
    assert_eq!(spec.name, "revert");
    assert_eq!(spec.extras.get("dialogs").map(String::as_str), Some("true"));
    assert!(!MANIFEST.contains("[capabilities.process]"));
    assert!(!MANIFEST.contains("[capabilities.ui]"));
    assert!(!MANIFEST.contains("home-config"));

    let denied = sb.load(&manifest_without_fs());
    let rt = runtime();
    pre_turn(&denied, &rt);
    let out = command_text(&denied, "diff");
    assert!(
        out.contains("not granted"),
        "refusal names the grant: {out}"
    );
    assert!(
        denied.denial_count() > 0,
        "the host recorded the ungranted fs call"
    );
    let revert = command_text(&denied, "latest");
    assert!(revert.contains("not granted"), "{revert}");
    assert_eq!(sb.ws_text("a.txt").as_deref(), Some("one\n"));
    assert!(
        sb.private_files().is_empty(),
        "nothing was written through a denied scope"
    );
}

// Verifies: gh #224 AC1 - snapshots, `/diff` and `/revert` never touch the
// developer's `.git/index` or refs (byte-identical before and after), and the
// store lives under the extension's private scope.
#[test]
fn a_shadow_snapshot_never_touches_the_users_git_index_or_refs() {
    let sb = sandbox("git");
    sb.ws(".git/index", "INDEX-BYTES-224");
    sb.ws(".git/HEAD", "ref: refs/heads/main\n");
    sb.ws("a.txt", "one\n");
    let index_before = std::fs::read(sb.workspace.join(".git/index")).unwrap();
    let head_before = std::fs::read(sb.workspace.join(".git/HEAD")).unwrap();

    let handle = sb.load(MANIFEST);
    let rt = runtime();
    pre_turn(&handle, &rt);
    sb.ws("a.txt", "changed\n");
    post_turn(&handle, &rt);
    let diff = command_text(&handle, "diff");
    assert!(diff.contains("--- a/a.txt"), "{diff}");
    sb.dialogs.lock().unwrap().select_choice = Some(MODE_LATEST.to_string());
    let out = command_text(&handle, "");
    assert!(out.contains("reverted"), "{out}");

    assert_eq!(
        std::fs::read(sb.workspace.join(".git/index")).unwrap(),
        index_before,
        ".git/index bytes are identical"
    );
    assert_eq!(
        std::fs::read(sb.workspace.join(".git/HEAD")).unwrap(),
        head_before,
        ".git/HEAD bytes are identical"
    );
    let store: Vec<String> = sb
        .private_files()
        .iter()
        .map(|path| path.to_string_lossy().replace('\\', "/"))
        .collect();
    assert!(!store.is_empty(), "snapshots landed in the private scope");
    assert!(
        store
            .iter()
            .all(|path| path.contains("/private/revert/revert/v1/sessions/session-a/")),
        "{store:?}"
    );
}

// Verifies: gh #224 AC2 - `/diff` on the real pane-bound guest shows the exact
// unified hunk, omits unchanged files, and shows added/deleted files.
#[test]
fn diff_shows_a_unified_diff_of_files_changed_since_the_session_start() {
    let sb = sandbox("diff");
    sb.ws("keep.txt", "same\n");
    sb.ws("a.txt", "one\ntwo\nthree\n");
    sb.ws("gone.txt", "bye\n");
    let handle = sb.load(MANIFEST);
    let rt = runtime();
    pre_turn(&handle, &rt);
    sb.ws("a.txt", "one\nTWO\nthree\n");
    std::fs::remove_file(sb.workspace.join("gone.txt")).unwrap();
    sb.ws("new.txt", "hello\n");

    let out = command_text(&handle, "diff");
    assert!(
        out.contains("--- a/a.txt\n+++ b/a.txt\n@@ -1,3 +1,3 @@\n one\n-two\n+TWO\n three\n"),
        "{out}"
    );
    assert!(
        out.contains("+++ b/new.txt\n@@ -0,0 +1 @@\n+hello\n"),
        "{out}"
    );
    assert!(
        out.contains("+++ /dev/null\n@@ -1 +0,0 @@\n-bye\n"),
        "{out}"
    );
    assert!(!out.contains("keep.txt"), "unchanged omitted:\n{out}");
}

// Verifies: gh #224 AC3 - `/revert` restores modified files to their pre-turn
// bytes, removes files the turn added, leaves unrelated user edits untouched,
// and announces what it did.
#[test]
fn revert_restores_modified_files_to_their_pre_turn_state_and_removes_added_ones() {
    let sb = sandbox("revert");
    sb.ws("a.txt", "before\n");
    sb.ws("unrelated.txt", "keep\n");
    let handle = sb.load(MANIFEST);
    let rt = runtime();
    pre_turn(&handle, &rt);
    sb.ws("a.txt", "after\n");
    sb.ws("added.txt", "new\n");
    post_turn(&handle, &rt);
    sb.ws("unrelated.txt", "user edit\n");

    sb.dialogs.lock().unwrap().select_choice = Some(MODE_LATEST.to_string());
    let out = command_text(&handle, "");
    assert_eq!(sb.ws_text("a.txt").as_deref(), Some("before\n"));
    assert!(!sb.ws_exists("added.txt"), "the added file is removed");
    assert_eq!(
        sb.ws_text("unrelated.txt").as_deref(),
        Some("user edit\n"),
        "unrelated user edit untouched"
    );
    assert!(
        out.contains("reverted 2 file(s)")
            && out.contains("1 restored")
            && out.contains("1 removed"),
        "{out}"
    );
}

// Verifies: gh #224 - a turn that changed nothing records no checkpoint in the
// private store, and `revert latest` says there is nothing to revert.
#[test]
fn a_turn_that_changed_nothing_records_no_checkpoint() {
    let sb = sandbox("noop");
    sb.ws("a.txt", "same\n");
    let handle = sb.load(MANIFEST);
    let rt = runtime();
    pre_turn(&handle, &rt);
    post_turn(&handle, &rt);
    let ckpts: Vec<PathBuf> = sb
        .private_files()
        .into_iter()
        .filter(|path| path.to_string_lossy().contains("/ckpt/"))
        .collect();
    assert!(ckpts.is_empty(), "no checkpoint recorded: {ckpts:?}");
    let out = command_text(&handle, "latest");
    assert!(out.contains("no recorded turn checkpoint"), "{out}");
}

// Verifies: gh #224 AC3 + the modal row - `/revert` offers the three choices,
// the specific-files arm asks a multi-select question and restores only the
// picked file to the session-start baseline, and the outcome is announced.
#[test]
fn the_revert_modal_offers_latest_turn_since_start_and_specific_files() {
    let sb = sandbox("modal");
    sb.ws("a.txt", "one\n");
    sb.ws("b.txt", "two\n");
    let handle = sb.load(MANIFEST);
    let rt = runtime();
    pre_turn(&handle, &rt);
    sb.ws("a.txt", "changed a\n");
    sb.ws("b.txt", "changed b\n");
    post_turn(&handle, &rt);

    let out = command_text(&handle, "");
    {
        let dialogs = sb.dialogs.lock().unwrap();
        assert_eq!(
            dialogs.select_options,
            vec![
                MODE_LATEST.to_string(),
                MODE_START.to_string(),
                MODE_FILES.to_string()
            ]
        );
        assert_eq!(dialogs.select_titles.len(), 1);
    }
    assert_eq!(out, "revert cancelled; nothing changed");

    {
        let mut dialogs = sb.dialogs.lock().unwrap();
        dialogs.select_choice = Some(MODE_FILES.to_string());
        dialogs.answers = Some(vec![Answer {
            header: "files".to_string(),
            picks: vec![AnswerPick {
                text: "b.txt".to_string(),
                custom: false,
            }],
        }]);
    }
    let out = command_text(&handle, "");
    {
        let dialogs = sb.dialogs.lock().unwrap();
        assert_eq!(dialogs.questions.len(), 1);
        assert!(dialogs.questions[0].multiple);
        assert_eq!(dialogs.questions[0].options, vec!["a.txt", "b.txt"]);
    }
    assert_eq!(sb.ws_text("a.txt").as_deref(), Some("changed a\n"));
    assert_eq!(sb.ws_text("b.txt").as_deref(), Some("two\n"));
    assert!(
        out.contains("reverted 1 file(s)") && out.contains("b.txt"),
        "{out}"
    );
}

// Verifies: gh #224 AC5 - a workspace-escaping path in a tampered snapshot is
// refused before any write, and an ungranted fs scope fails by name.
#[test]
fn a_workspace_escaping_path_is_refused_and_an_ungranted_scope_fails_by_name() {
    let sb = sandbox("escape");
    sb.ws("a.txt", "one\n");
    let handle = sb.load(MANIFEST);
    let rt = runtime();
    pre_turn(&handle, &rt);
    sb.ws("a.txt", "two\n");
    post_turn(&handle, &rt);

    // Tamper the session-start snapshot manifest to point outside the workspace.
    let mut tampered = false;
    for path in sb.private_files() {
        let name = path.to_string_lossy().replace('\\', "/");
        if name.ends_with("/snap/") || !name.contains("/snap/") {
            continue;
        }
        let Ok(text) = std::fs::read_to_string(&path) else {
            continue;
        };
        if text.contains("\"a.txt\"") {
            let mut value: serde_json::Value = serde_json::from_str(&text).unwrap();
            value["entries"][0]["path"] = serde_json::Value::String("../escape.txt".to_string());
            std::fs::write(&path, serde_json::to_vec(&value).unwrap()).unwrap();
            tampered = true;
            break;
        }
    }
    assert!(tampered, "the snapshot manifest was found to tamper");
    let out = command_text(&handle, "start");
    assert!(
        out.contains("leaves the workspace") || out.contains("refused"),
        "the escaping path is refused by name: {out}"
    );
    assert_eq!(
        sb.ws_text("a.txt").as_deref(),
        Some("two\n"),
        "a refused plan writes nothing"
    );
    assert!(!sb.root.join("escape.txt").exists());

    let denied = sb.load(&manifest_without_fs());
    pre_turn(&denied, &rt);
    let out = command_text(&denied, "diff");
    assert!(out.contains("not granted"), "{out}");
}

// Verifies: gh #224 - sessions never share a snapshot store: two session ids
// in the same private scope have independent baselines, so a revert in one
// cannot touch the other's state.
#[test]
fn snapshots_are_keyed_by_session_id() {
    let sb = sandbox("sessions");
    sb.ws("a.txt", "start\n");
    let handle = sb.load(MANIFEST);
    let rt = runtime();
    pre_turn(&handle, &rt); // session-a baseline
    sb.ws("a.txt", "changed by a\n");
    post_turn(&handle, &rt); // session-a checkpoint

    *sb.session_id.lock().unwrap() = Some("session-b".to_string());
    pre_turn(&handle, &rt); // session-b baseline (changed workspace)
    sb.ws("a.txt", "changed by b\n");
    post_turn(&handle, &rt);
    let out = command_text(&handle, "start");
    assert!(out.contains("reverted 1 file(s)"), "{out}");
    assert_eq!(
        sb.ws_text("a.txt").as_deref(),
        Some("changed by a\n"),
        "session-b's baseline was `changed by a`, not session-a's `start`"
    );
}

// Verifies: gh #394 AC4 - the committed guest's hooks increment a per-session
// turn counter in its state bag, record it in checkpoints, and the command
// `to-turn N` restores the pre-turn bytes through the same sandboxed store.
#[test]
fn the_wasm_revert_guest_records_turns_and_restores_before_a_turn() {
    let sb = sandbox("to-turn");
    sb.ws("a.txt", "one\n");
    let handle = sb.load(MANIFEST);
    let rt = runtime();
    pre_turn(&handle, &rt);
    sb.ws("a.txt", "two\n");
    post_turn(&handle, &rt);
    pre_turn(&handle, &rt);
    sb.ws("a.txt", "three\n");
    post_turn(&handle, &rt);

    let state = sb
        .root
        .join("data")
        .join("state")
        .join("revert")
        .join("turn.session-a");
    assert_eq!(
        std::fs::read_to_string(&state).expect("the turn counter landed in the state bag"),
        "2",
        "one increment per pre-turn"
    );

    let out = command_text(&handle, "to-turn 2");
    assert!(
        out.contains("reverted 1 file(s)") && out.contains("the state before turn 2"),
        "{out}"
    );
    assert_eq!(sb.ws_text("a.txt").as_deref(), Some("two\n"));
    let out = command_text(&handle, "to-turn 1");
    assert!(out.contains("reverted 1 file(s)"), "{out}");
    assert_eq!(sb.ws_text("a.txt").as_deref(), Some("one\n"));
    let refused = command_text(&handle, "to-turn");
    assert!(refused.contains("usage:"), "{refused}");
}

// Verifies: gh #728 - through the committed guest, `/revert latest` refuses a
// hand edit to a file the turn changed, `--force` goes ahead, and `/revert
// undo` brings the hand edit back and `/revert undo` again redoes the revert.
#[test]
fn the_wasm_guest_refuses_a_conflict_and_undoes_a_forced_revert() {
    let sb = sandbox("conflict-undo");
    sb.ws("a.txt", "old\n");
    let handle = sb.load(MANIFEST);
    let rt = runtime();
    pre_turn(&handle, &rt);
    sb.ws("a.txt", "turn\n");
    post_turn(&handle, &rt);
    sb.ws("a.txt", "user edit\n");

    let out = command_text(&handle, "latest");
    assert!(
        out.contains("1 file(s) changed after the latest turn")
            && out.contains("a.txt (edited)")
            && out.contains("/revert latest --force replaces them"),
        "the conflict is listed with the way forward: {out}"
    );
    assert_eq!(sb.ws_text("a.txt").as_deref(), Some("user edit\n"));

    let out = command_text(&handle, "latest --force");
    assert!(out.contains("reverted 1 file(s)"), "{out}");
    assert_eq!(sb.ws_text("a.txt").as_deref(), Some("old\n"));

    let out = command_text(&handle, "undo");
    assert!(
        out.contains("brought back 1 file(s) from before the last revert"),
        "{out}"
    );
    assert_eq!(sb.ws_text("a.txt").as_deref(), Some("user edit\n"));

    let out = command_text(&handle, "undo");
    assert!(
        out.contains("brought back 1 file(s) from before the last revert"),
        "{out}"
    );
    assert_eq!(
        sb.ws_text("a.txt").as_deref(),
        Some("old\n"),
        "the second undo redoes the forced revert"
    );
}

// Verifies: gh #728 - a refused pre-turn snapshot tells the user once per
// cause: the second turn with the same over-cap workspace stays quiet.
#[test]
fn a_refused_snapshot_is_reported_once_per_cause() {
    let sb = sandbox("refused-notice");
    let handle = sb.load(MANIFEST);
    let rt = runtime();
    for index in 0..2001 {
        sb.ws(&format!("pad/f{index:04}.txt"), "x");
    }
    pre_turn(&handle, &rt);
    let notices = sb.dialogs.lock().unwrap().notifications.clone();
    assert_eq!(
        notices.len(),
        1,
        "one notice for the first refusal: {notices:?}"
    );
    assert!(
        notices[0]
            .0
            .contains("revert: no snapshot before this turn")
            && notices[0].0.contains("more than 2000 files")
            && notices[0].0.contains("/revert latest cannot undo it"),
        "the notice names the cause and the consequence: {notices:?}"
    );
    post_turn(&handle, &rt);
    pre_turn(&handle, &rt);
    let after = sb.dialogs.lock().unwrap().notifications.clone();
    assert_eq!(
        after.len(),
        1,
        "the same cause on the next turn is not repeated: {after:?}"
    );
}
