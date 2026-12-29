//! The `session-query` extension over the generic ad hoc fs path grant
//! (gh #5): native and WASM delivery, the attach requirement and hint, the
//! compact stripped output, caps, and the guest-side JSONL projection.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code: a panic here is a failed assertion.

use std::sync::{Arc, Mutex};

use lca_ext_abi::ExtensionDispatch;
use lca_ext_host::{ExtHost, ExtensionLimits, HostEnvironment};
use lca_permissions::{Decision, FsMode, GrantStore, PermissionPrompt, ProposalDiff, ScopeRoots};
use lca_protocol::{ContentBlock, FORMAT_VERSION, Record, ToolCall, ToolResultStatus};
use lca_session::{Session, SessionStore};
use lca_tools::{Capabilities, CapabilityGrants};

const MANIFEST: &str = include_str!("../extension.toml");
const COMPONENT: &[u8] = include_bytes!("../fixtures/component.wasm");

struct Allow;
impl PermissionPrompt for Allow {
    fn ask(&mut self, _action: &lca_permissions::Action) -> Decision {
        Decision::Always
    }
    fn review_proposals(&mut self, _diff: &ProposalDiff) -> bool {
        false
    }
}

struct Sandbox {
    root: std::path::PathBuf,
    roots: ScopeRoots,
    project: std::path::PathBuf,
    store: Arc<SessionStore>,
    sessions_dir: std::path::PathBuf,
    grants: Arc<Mutex<GrantStore>>,
}

impl Sandbox {
    fn new(tag: &str) -> Sandbox {
        let root = lca_testkit::scratch_path(&format!("lca-session-query-ext-{tag}"));
        let _ = std::fs::remove_dir_all(&root);
        for dir in ["workspace", "private", "config", "data", "tmp"] {
            std::fs::create_dir_all(root.join(dir)).expect("mkdir");
        }
        let roots = ScopeRoots {
            workspace: root.join("workspace"),
            private: root.join("private"),
            home_config: root.join("config"),
            temp: root.join("tmp"),
            state_dir: root.join("data"),
        };
        let grants = Arc::new(Mutex::new(
            GrantStore::open(&root.join("grants.json")).expect("grant store"),
        ));
        let store = Arc::new(SessionStore::new(root.join("data")));
        let project = root.join("workspace");
        let sessions_dir = root.join("data/sessions");
        Sandbox {
            root,
            roots,
            project,
            store,
            sessions_dir,
            grants,
        }
    }

    fn attach_read(&self) {
        self.grants
            .lock()
            .unwrap()
            .approve_fs_path(
                &self.project,
                "session-query",
                "sessions",
                &self.sessions_dir,
                FsMode::Read,
            )
            .expect("attach sessions dir read-only");
    }

    fn env(&self) -> Arc<HostEnvironment> {
        Arc::new(HostEnvironment {
            roots: self.roots.clone(),
            prompt: Arc::new(Mutex::new(Allow)),
            grant_store: self.grants.clone(),
            project: self.project.clone(),
            proposals: None,
            dialogs: lca_permissions::SharedDialogs::default(),
        })
    }

    fn capabilities(&self) -> Arc<Capabilities> {
        Arc::new(Capabilities::new(
            "session-query",
            session_query::manifest_grants(),
            self.roots.clone(),
            Arc::new(Mutex::new(Allow)),
            self.grants.clone(),
            self.project.clone(),
            None,
        ))
    }

    fn seed(&self, id: &str, title: &str, records: Vec<Record>) -> Session {
        let session = self
            .store
            .create_session_with_id(&self.project, id, title)
            .expect("create session");
        for record in records {
            self.store.append(&session, record).expect("append");
        }
        session
    }
}

fn user(id: &str, content: &str) -> Record {
    Record::User {
        v: FORMAT_VERSION,
        ts: 1_766_000_000_000,
        id: id.to_string(),
        parent: None,
        content: content.to_string(),
        attachments: Vec::new(),
        queue: None,
    }
}

fn assistant(id: &str, content: &str, reasoning: Option<&str>) -> Record {
    Record::Assistant {
        v: FORMAT_VERSION,
        ts: 1_766_000_000_100,
        id: id.to_string(),
        parent: None,
        content: vec![ContentBlock::Text {
            text: content.to_string(),
        }],
        reasoning: reasoning.map(str::to_string),
        reasoning_signature: reasoning.map(|_| "sig-secret".to_string()),
        provider_thinking_level: None,
        model: Some("test-model".to_string()),
        provider: Some("test".to_string()),
        usage: None,
    }
}

fn seed_history(sb: &Sandbox) {
    sb.seed(
        "100-older",
        "Older session",
        vec![user("u1", "The deployment question from last week")],
    );
    sb.seed(
        "200-newer",
        "Migration notes",
        vec![
            user("u2", "Help me plan the MIGRATION strategy"),
            assistant(
                "a2",
                "Start with the schema backup, then run the migration",
                Some("SECRET-CHAIN-OF-THOUGHT"),
            ),
        ],
    );
}

fn runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("runtime")
}

fn call(arguments: &str) -> ToolCall {
    ToolCall {
        call_id: "c1".to_string(),
        name: "session_query".to_string(),
        arguments: arguments.to_string(),
        parent_call_id: None,
    }
}

fn exec(handle: &dyn ExtensionDispatch, arguments: &str, label: &str) -> lca_protocol::ToolResult {
    runtime()
        .block_on(handle.execute_tool(&call(arguments)))
        .unwrap_or_else(|err| panic!("{label}: {err}"))
}

// Verifies: gh #5 - the native spec and the committed WASM component's
// `get-schema` are identical.
#[test]
fn the_native_and_wasm_session_query_tool_schemas_agree() {
    let sb = Sandbox::new("schema");
    let native = session_query::SessionQuery::new(sb.capabilities());
    let native_spec = native
        .tool_specs()
        .expect("native spec")
        .into_iter()
        .next()
        .expect("one tool");
    let mut host = ExtHost::new(limits(), sb.env());
    let wasm = host.load(COMPONENT, MANIFEST).expect("component loads");
    let wasm_spec = wasm.tool_specs().expect("wasm spec").remove(0);
    assert_eq!(native_spec, wasm_spec);
}

fn limits() -> ExtensionLimits {
    ExtensionLimits {
        memory_bytes: 64 * 1024 * 1024,
        fuel_per_call: 25_000_000,
        log_limit_bytes: 4096,
        cancel_grace: std::time::Duration::ZERO,
        on_crash: lca_ext_host::OnCrash::Disable,
        exclusive: false,
    }
}

// Verifies: gh #5 row - the committed WASM guest reads a seeded sessions
// directory through the user-attached ad hoc fs grant: list newest-first with
// bounded previews, read stripped of reasoning/tool schema, search hits with
// id + turn + snippet, and unknown/malformed ids refused by name.
#[test]
fn the_wasm_session_query_guest_reads_a_seeded_sessions_dir_through_the_ad_hoc_fs_grant() {
    let sb = Sandbox::new("delivery");
    seed_history(&sb);
    sb.attach_read();
    let mut host = ExtHost::new(limits(), sb.env());
    let wasm = host.load(COMPONENT, MANIFEST).expect("component loads");

    let list = exec(&wasm, r#"{"action":"list","limit":10}"#, "list");
    assert_eq!(list.status, ToolResultStatus::Ok, "{}", list.content);
    let listed = list.content;
    let newer = listed
        .find("200-newer")
        .unwrap_or_else(|| panic!("{listed}"));
    let older = listed
        .find("100-older")
        .unwrap_or_else(|| panic!("{listed}"));
    assert!(newer < older, "newest first: {listed}");
    assert!(listed.contains("Migration notes"), "{listed}");

    let read = exec(
        &wasm,
        r#"{"action":"read","session_id":"200-newer"}"#,
        "read",
    );
    assert_eq!(read.status, ToolResultStatus::Ok, "{}", read.content);
    let dialogue = read.content;
    assert!(
        dialogue.contains("[user] Help me plan the MIGRATION strategy"),
        "{dialogue}"
    );
    assert!(
        dialogue.contains("[assistant] Start with the schema backup, then run the migration"),
        "{dialogue}"
    );
    assert!(
        !dialogue.contains("SECRET-CHAIN-OF-THOUGHT") && !dialogue.contains("sig-secret"),
        "reasoning and signatures never reach the output: {dialogue}"
    );

    let search = exec(
        &wasm,
        r#"{"action":"search","query":"deployment","limit":10}"#,
        "search",
    );
    assert_eq!(search.status, ToolResultStatus::Ok, "{}", search.content);
    assert!(
        search.content.contains("100-older turn 1 [user]"),
        "{}",
        search.content
    );
    assert!(search.content.contains("deployment"), "{}", search.content);

    let case_fold = exec(
        &wasm,
        r#"{"action":"search","query":"migration","limit":10}"#,
        "search",
    );
    assert!(
        case_fold.content.contains("200-newer"),
        "{}",
        case_fold.content
    );

    let unknown = exec(
        &wasm,
        r#"{"action":"read","session_id":"999-missing"}"#,
        "unknown",
    );
    assert_eq!(unknown.status, ToolResultStatus::Error);
    assert!(
        unknown.content.contains("unknown session `999-missing`"),
        "{}",
        unknown.content
    );
    let malformed = exec(
        &wasm,
        r#"{"action":"read","session_id":"../escape"}"#,
        "malformed",
    );
    assert_eq!(malformed.status, ToolResultStatus::Error);
    assert!(
        malformed.content.contains("invalid session id `../escape`"),
        "{}",
        malformed.content
    );
}

// Verifies: gh #5 row - without an attached grant the tool refuses with the
// attach command and reads nothing; the denial is recorded.
#[test]
fn without_an_attached_grant_the_tool_refuses_with_the_attach_hint_and_no_data() {
    let sb = Sandbox::new("no-grant");
    seed_history(&sb);
    let mut host = ExtHost::new(limits(), sb.env());
    let wasm = host.load(COMPONENT, MANIFEST).expect("component loads");
    for arguments in [
        r#"{"action":"list"}"#,
        r#"{"action":"read","session_id":"200-newer"}"#,
        r#"{"action":"search","query":"deployment"}"#,
    ] {
        let result = exec(&wasm, arguments, arguments);
        assert_eq!(result.status, ToolResultStatus::Error, "{}", result.content);
        assert!(
            result
                .content
                .contains("lca ext grant-path session-query sessions"),
            "hint names the command: {}",
            result.content
        );
        assert!(
            result.content.contains("~/.lca/sessions"),
            "hint names an example sessions dir: {}",
            result.content
        );
        for secret in [
            "200-newer",
            "Migration notes",
            "deployment question",
            "MIGRATION",
        ] {
            assert!(
                !result.content.contains(secret),
                "no session data in the refusal ({secret}): {}",
                result.content
            );
        }
    }
    // The native twin refuses the same way (same attach hint, no data).
    let native = session_query::SessionQuery::new(sb.capabilities());
    let native_refused = exec(&native, r#"{"action":"list"}"#, "native list");
    assert_eq!(native_refused.status, ToolResultStatus::Error);
    assert!(
        native_refused
            .content
            .contains("lca ext grant-path session-query sessions"),
        "{}",
        native_refused.content
    );

    let journal = sb.root.join("data/extensions/session-query/denials.jsonl");
    let text = std::fs::read_to_string(&journal)
        .unwrap_or_else(|err| panic!("the denial journal must exist at {journal:?}: {err}"));
    assert!(
        text.lines().any(|line| {
            serde_json::from_str::<serde_json::Value>(line)
                .is_ok_and(|value| value["capability"] == "fs")
        }),
        "the refusal is recorded under fs: {text}"
    );
}

// Verifies: gh #5 row - the output is compact and stripped (no JSON schema /
// record metadata / reasoning), and over-cap requests name the cap.
#[test]
fn the_session_query_tool_output_is_compact_and_stripped_and_reports_caps() {
    let sb = Sandbox::new("compact");
    let long_title = format!("line\nwith\ttabs\x1b[31m {}", "x".repeat(200));
    sb.seed("150-long", &long_title, vec![user("u0", "plain question")]);
    seed_history(&sb);
    sb.attach_read();
    let mut host = ExtHost::new(limits(), sb.env());
    let wasm = host.load(COMPONENT, MANIFEST).expect("component loads");

    let list = exec(&wasm, r#"{"action":"list","limit":10}"#, "list");
    let listed = list.content;
    for noise in [
        "\"content\"",
        "\"role\"",
        "\"usage\"",
        "\"tool_calls\"",
        "\"reasoning\"",
        "\"model\"",
        "\"provider\"",
        "test-model",
        "test",
    ] {
        assert!(
            !listed.contains(noise),
            "list carries no raw metadata ({noise}): {listed}"
        );
    }
    let long_line = listed
        .lines()
        .find(|line| line.contains("150-long"))
        .expect("long session listed");
    let preview = long_line.rsplit('|').next().unwrap().trim();
    assert!(
        preview.chars().count() <= 80,
        "preview bounded: {preview:?}"
    );
    assert!(
        !preview.contains('\n') && !preview.contains('\t') && !preview.contains('\x1b'),
        "preview single-line/control-free: {preview:?}"
    );

    let read = exec(
        &wasm,
        r#"{"action":"read","session_id":"200-newer"}"#,
        "read",
    );
    let dialogue = read.content;
    for noise in [
        "\"content\"",
        "\"role\"",
        "\"usage\"",
        "\"tool_calls\"",
        "\"reasoning\"",
        "\"model\"",
        "\"provider\"",
        "test-model",
    ] {
        assert!(
            !dialogue.contains(noise),
            "read carries no raw metadata ({noise}): {dialogue}"
        );
    }
    assert!(dialogue.contains("[user] "), "{dialogue}");

    for (arguments, cap) in [
        (r#"{"action":"list","limit":999}"#, "50"),
        (
            r#"{"action":"search","query":"deployment","limit":999}"#,
            "20",
        ),
        (
            r#"{"action":"read","session_id":"100-older","max_turns":999}"#,
            "200",
        ),
    ] {
        let result = exec(&wasm, arguments, arguments);
        assert_eq!(result.status, ToolResultStatus::Error, "{}", result.content);
        assert!(
            result.content.contains(cap),
            "names cap {cap}: {}",
            result.content
        );
    }
    let empty_query = exec(&wasm, r#"{"action":"search","query":"  "}"#, "empty");
    assert_eq!(empty_query.status, ToolResultStatus::Error);
    assert!(
        empty_query.content.contains("query"),
        "{}",
        empty_query.content
    );
    let big_query = format!(r#"{{"action":"search","query":"{}"}}"#, "q".repeat(513));
    let too_long = exec(&wasm, &big_query, "long");
    assert_eq!(too_long.status, ToolResultStatus::Error);
    assert!(too_long.content.contains("512"), "{}", too_long.content);
}

// Verifies: gh #5 row - caps are enforced on data: list rows 50, hits 20,
// sessions scanned 32, and 128 KiB of message text examined per session.
#[test]
fn the_session_query_budgets_cap_rows_hits_sessions_and_bytes() {
    let sb = Sandbox::new("budgets");
    // 30 matching turns in one session: hits clamp at 20.
    let many: Vec<Record> = (0..30).map(|i| user(&format!("h{i}"), "needle")).collect();
    sb.seed("900-many", "many", many);
    sb.attach_read();
    let mut host = ExtHost::new(limits(), sb.env());
    let wasm = host.load(COMPONENT, MANIFEST).expect("component loads");
    let hits = exec(&wasm, r#"{"action":"search","query":"needle"}"#, "hits");
    assert_eq!(hits.status, ToolResultStatus::Ok, "{}", hits.content);
    let hit_count = hits.content.lines().skip(1).count();
    assert_eq!(hit_count, 20, "{}", hits.content);

    // 34 filler sessions newer than a matching one: the scan window is 32.
    for i in 0..34 {
        sb.seed(
            &format!("{:04}-filler", 1000 + i),
            "filler",
            vec![user("f", "nothing to see")],
        );
    }
    sb.seed("0001-ancient", "ancient", vec![user("a", "farquote")]);
    let ancient = exec(
        &wasm,
        r#"{"action":"search","query":"farquote"}"#,
        "ancient",
    );
    assert_eq!(ancient.status, ToolResultStatus::Ok, "{}", ancient.content);
    assert!(
        ancient.content.contains("no matches"),
        "beyond scan window: {}",
        ancient.content
    );
    sb.seed("9999-window", "window", vec![user("w", "farquote")]);
    let in_window = exec(&wasm, r#"{"action":"search","query":"farquote"}"#, "window");
    assert!(
        in_window.content.contains("9999-window"),
        "{}",
        in_window.content
    );

    // Per-session text budget: an older needle past 128 KiB of newer filler
    // is not examined; a needle in the newest text within budget is.
    let filler = "z".repeat(129 * 1024);
    sb.seed(
        "9500-budget",
        "budget",
        vec![
            user("old", "OLD-NEEDLE"),
            user("new", &format!("NEW-NEEDLE {filler}")),
        ],
    );
    let old = exec(&wasm, r#"{"action":"search","query":"OLD-NEEDLE"}"#, "old");
    assert!(old.content.contains("no matches"), "{}", old.content);
    let new = exec(&wasm, r#"{"action":"search","query":"new-needle"}"#, "new");
    assert!(new.content.contains("9500-budget"), "{}", new.content);

    // Listing caps rows at 50 even with more sessions present.
    for i in 0..55 {
        sb.seed(
            &format!("8{:03}-extra", i),
            "extra",
            vec![user("e", "row text")],
        );
    }
    let listed = exec(&wasm, r#"{"action":"list"}"#, "list cap");
    assert_eq!(listed.status, ToolResultStatus::Ok, "{}", listed.content);
    let rows = listed.content.lines().skip(1).count();
    assert_eq!(rows, 50, "rows capped: {}", listed.content);
}

// Verifies: gh #5 - the native twin answers the same compact output as the
// committed WASM guest over the same attached grant.
#[test]
fn the_native_session_query_answers_the_same_compact_output_as_the_wasm_guest() {
    let sb = Sandbox::new("native");
    seed_history(&sb);
    sb.attach_read();
    let mut host = ExtHost::new(limits(), sb.env());
    let wasm = host.load(COMPONENT, MANIFEST).expect("component loads");
    let wasm_read = exec(
        &wasm,
        r#"{"action":"read","session_id":"200-newer"}"#,
        "wasm read",
    );
    assert_eq!(
        wasm_read.status,
        ToolResultStatus::Ok,
        "{}",
        wasm_read.content
    );
    let native = session_query::SessionQuery::new(sb.capabilities());
    let native_read = exec(
        &native,
        r#"{"action":"read","session_id":"200-newer"}"#,
        "native read",
    );
    assert_eq!(
        native_read.status,
        ToolResultStatus::Ok,
        "{}",
        native_read.content
    );
    assert_eq!(native_read.content, wasm_read.content);
    for arguments in [
        r#"{"action":"list","limit":10}"#,
        r#"{"action":"search","query":"deployment","limit":10}"#,
        r#"{"action":"read","session_id":"999-missing"}"#,
        r#"{"action":"read","session_id":"../escape"}"#,
        r#"{"action":"list","limit":999}"#,
        r#"{"action":"search","query":"deployment","limit":999}"#,
        r#"{"action":"read","session_id":"200-newer","max_turns":999}"#,
    ] {
        let wasm_out = exec(&wasm, arguments, arguments);
        let native_out = exec(&native, arguments, arguments);
        assert_eq!(
            (wasm_out.status, wasm_out.content),
            (native_out.status, native_out.content),
            "native and WASM agree for {arguments}"
        );
    }
}

// A carry check: the manifest declares fs with no fixed scopes and no other
// capability, and the extension's local caps are the documented values.
#[test]
fn the_manifest_declares_fs_with_no_fixed_scopes() {
    let parsed = lca_ext_host::Manifest::parse(MANIFEST).expect("manifest parses");
    assert!(parsed.fs_declared);
    assert!(parsed.fs.is_empty());
    assert!(!parsed.session_control);
    let grants: CapabilityGrants = parsed.capability_grants();
    assert!(grants.fs_declared && grants.fs.is_empty());
    assert!(grants.adhoc_fs.is_empty());
    assert_eq!(session_query::MAX_LIST, 50);
    assert_eq!(session_query::MAX_HITS, 20);
    assert_eq!(session_query::MAX_READ_TURNS, 200);
}
