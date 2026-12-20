//! The `session-query` extension in both delivery modes (gh #5): the compact
//! stripped output shape, the native/WASM schema parity, the committed
//! component reading a prior session through the capability, the ungranted
//! refusal, and the "no self-echo" rule.
//!
//! The store-backed archive rows live in `crates/lca-core/tests/session_archive_5.rs`;
//! these rows drive the tool surface end to end over that real source.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code: a panic here is a failed assertion.

use std::sync::{Arc, Mutex};

use lca_ext_abi::ExtensionDispatch;
use lca_ext_host::{ExtHost, ExtensionLimits, HostEnvironment};
use lca_permissions::{Decision, GrantStore, PermissionPrompt, ProposalDiff, ScopeRoots};
use lca_protocol::{FORMAT_VERSION, Record, ToolCall, ToolResultStatus};
use lca_session::{Session, SessionStore};
use lca_tools::{SessionArchiveSource, SharedSessionArchive};

const MANIFEST: &str = include_str!("../extension.toml");
const COMPONENT: &[u8] = include_bytes!("../fixtures/component.wasm");

struct Always;
impl PermissionPrompt for Always {
    fn ask(&mut self, _action: &lca_permissions::Action) -> Decision {
        Decision::Always
    }
    fn review_proposals(&mut self, _diff: &ProposalDiff) -> bool {
        false
    }
}

/// The manifest with its `[capabilities.session-query]` grant removed: the tool
/// world still links (imports are host-satisfied) and every call is refused.
fn manifest_without_grant() -> String {
    MANIFEST
        .lines()
        .take_while(|line| {
            !line
                .trim_start()
                .starts_with("[capabilities.session-query]")
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn limits() -> ExtensionLimits {
    ExtensionLimits {
        memory_bytes: 64 * 1024 * 1024,
        fuel_per_call: 25_000_000,
        log_limit_bytes: 4096,
    }
}

struct Sandbox {
    root: std::path::PathBuf,
    roots: ScopeRoots,
    grants: Arc<Mutex<GrantStore>>,
    store: Arc<SessionStore>,
    project: std::path::PathBuf,
    current: Arc<Mutex<Session>>,
}

fn sandbox(tag: &str) -> Sandbox {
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
    let current = store.create_session(&project, "current").expect("create");
    Sandbox {
        root,
        roots,
        grants,
        store,
        project,
        current: Arc::new(Mutex::new(current)),
    }
}

impl Sandbox {
    fn env(&self) -> Arc<HostEnvironment> {
        Arc::new(HostEnvironment {
            roots: self.roots.clone(),
            prompt: Arc::new(Mutex::new(Always)),
            grant_store: self.grants.clone(),
            project: self.roots.workspace.clone(),
            proposals: None,
            dialogs: lca_permissions::SharedDialogs::default(),
        })
    }

    fn capabilities(&self) -> Arc<lca_tools::Capabilities> {
        Arc::new(lca_tools::Capabilities::new(
            "session-query",
            session_query::manifest_grants(),
            self.roots.clone(),
            Arc::new(Mutex::new(Always)),
            self.grants.clone(),
            self.roots.workspace.clone(),
            None,
        ))
    }

    fn archive_source(&self) -> Arc<dyn SessionArchiveSource> {
        Arc::new(lca_core::StoreSessionArchive::new(
            self.store.clone(),
            self.project.clone(),
            self.current.clone(),
        ))
    }

    fn carrier(&self) -> Arc<dyn std::any::Any + Send + Sync> {
        Arc::new(SharedSessionArchive(self.archive_source()))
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
        ts: 10,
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
        ts: 11,
        id: id.to_string(),
        parent: None,
        content: vec![lca_protocol::ContentBlock::Text {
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

fn runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("runtime")
}

fn exec(handle: &dyn ExtensionDispatch, arguments: &str, label: &str) -> lca_protocol::ToolResult {
    runtime()
        .block_on(handle.execute_tool(&call("session_query", arguments)))
        .unwrap_or_else(|err| panic!("{label}: {err}"))
}

fn call(name: &str, arguments: &str) -> ToolCall {
    ToolCall {
        call_id: "c1".to_string(),
        name: name.to_string(),
        arguments: arguments.to_string(),
        parent_call_id: None,
    }
}

/// Seed two prior sessions plus the current one, with a distinct marker in the
/// current session so self-echo is observable.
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
    let current = sb.current.lock().unwrap().clone();
    sb.store
        .append(
            &current,
            user("c1", "CURRENT-ONLY-MARKER never a prior session"),
        )
        .expect("append current");
    sb.store
        .append(
            &current,
            assistant("c2", "current answer", Some("CURRENT-REASONING")),
        )
        .expect("append current answer");
}

#[test]
fn the_native_and_wasm_session_query_tool_schemas_agree() {
    let sb = sandbox("schema");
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
    assert_eq!(
        native_spec, wasm_spec,
        "the native spec and the WASM get-schema export must be identical"
    );
    // The extension's local cap mirrors are the host's constants (no drift).
    assert_eq!(session_query::MAX_LIST, lca_tools::MAX_ARCHIVE_LIST);
    assert_eq!(session_query::MAX_HITS, lca_tools::MAX_ARCHIVE_HITS);
    assert_eq!(session_query::MAX_READ_TURNS, lca_tools::MAX_TURNS);
}

// Verifies: gh #5 - the tool output is compact/stripped: role-and-text lines,
// no JSON schema keys or raw record fields, no reasoning, and the native twin
// answers the same as the committed component.
#[test]
fn the_session_query_tool_output_is_compact_and_stripped() {
    let sb = sandbox("compact");
    seed_history(&sb);

    let mut host = ExtHost::new(limits(), sb.env());
    let wasm = host.load(COMPONENT, MANIFEST).expect("component loads");
    wasm.set_session_archive_source(&sb.carrier());

    let list = exec(&wasm, r#"{"action":"list","limit":10}"#, "list");
    assert_eq!(list.status, ToolResultStatus::Ok, "{:?}", list.content);
    let listed = list.content;
    assert!(listed.contains("200-newer"), "{listed}");
    assert!(listed.contains("100-older"), "{listed}");
    assert!(listed.contains("Migration notes"), "{listed}");
    assert!(
        !listed.contains("CURRENT-ONLY-MARKER"),
        "current session excluded: {listed}"
    );

    let read = exec(
        &wasm,
        r#"{"action":"read","session_id":"200-newer"}"#,
        "read",
    );
    assert_eq!(read.status, ToolResultStatus::Ok, "{:?}", read.content);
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
        "reasoning and signatures never reach the tool output: {dialogue}"
    );
    for noise in [
        "\"content\"",
        "\"role\"",
        "\"tool_calls\"",
        "\"usage\"",
        "\"reasoning\"",
        "model",
        "provider",
    ] {
        assert!(
            !dialogue.contains(noise) && !listed.contains(noise),
            "tool output carries no raw schema/metadata noise ({noise}):\n{dialogue}\n---\n{listed}"
        );
    }

    let search = exec(
        &wasm,
        r#"{"action":"search","query":"migration","limit":10}"#,
        "search",
    );
    assert_eq!(search.status, ToolResultStatus::Ok, "{:?}", search.content);
    let hits = search.content;
    assert!(hits.contains("200-newer"), "{hits}");
    assert!(
        hits.contains("[assistant]") || hits.contains("[user]"),
        "{hits}"
    );
    assert!(!hits.contains("CURRENT-ONLY-MARKER"), "{hits}");
    assert!(!hits.contains("SECRET-CHAIN-OF-THOUGHT"), "{hits}");

    // The native twin over the same source produces the same compact shape.
    let cap = sb.capabilities();
    cap.set_session_archive_source(sb.archive_source());
    let native = session_query::SessionQuery::new(cap);
    let native_read = exec(
        &native,
        r#"{"action":"read","session_id":"200-newer"}"#,
        "native read",
    );
    assert_eq!(native_read.status, ToolResultStatus::Ok);
    assert_eq!(
        native_read.content.as_str(),
        dialogue.as_str(),
        "native and WASM produce the same stripped dialogue"
    );
}

// Verifies: gh #5 - a session's own content never appears as its own prior
// session: listing hides the current id and searching its unique marker finds
// nothing.
#[test]
fn a_sessions_own_content_never_appears_as_its_own_prior_session() {
    let sb = sandbox("self");
    seed_history(&sb);
    let mut host = ExtHost::new(limits(), sb.env());
    let wasm = host.load(COMPONENT, MANIFEST).expect("component loads");
    wasm.set_session_archive_source(&sb.carrier());

    let current_id = sb.current.lock().unwrap().id().to_string();
    let listed = exec(&wasm, r#"{"action":"list","limit":50}"#, "list").content;
    assert!(
        !listed.contains(&current_id),
        "the current session id is not listed: {listed}"
    );
    let hits = exec(
        &wasm,
        r#"{"action":"search","query":"CURRENT-ONLY-MARKER"}"#,
        "search",
    )
    .content;
    assert!(
        hits.contains("no matches"),
        "the current session's content is not searchable as a prior session: {hits}"
    );
}

// Verifies: gh #5 row 7 - the committed WASM component lists, reads, and
// searches a prior session through the capability, and an over-cap request is
// refused by name with the cap in the message.
#[test]
fn the_wasm_session_query_guest_reads_a_prior_session_through_the_capability() {
    let sb = sandbox("delivery");
    seed_history(&sb);
    let mut host = ExtHost::new(limits(), sb.env());
    let wasm = host.load(COMPONENT, MANIFEST).expect("component loads");
    wasm.set_session_archive_source(&sb.carrier());

    let list = exec(&wasm, r#"{"action":"list"}"#, "list");
    assert_eq!(list.status, ToolResultStatus::Ok);
    assert!(list.content.contains("200-newer"));

    let read = exec(
        &wasm,
        r#"{"action":"read","session_id":"100-older","max_turns":10}"#,
        "read",
    );
    assert_eq!(read.status, ToolResultStatus::Ok, "{:?}", read.content);
    assert!(
        read.content
            .contains("The deployment question from last week")
    );

    let search = exec(
        &wasm,
        r#"{"action":"search","query":"deployment"}"#,
        "search",
    );
    assert_eq!(search.status, ToolResultStatus::Ok);
    assert!(search.content.contains("100-older"));

    // Unknown id is refused by name, through the WIT error's `invalid` case.
    let unknown = exec(
        &wasm,
        r#"{"action":"read","session_id":"999-missing"}"#,
        "unknown",
    );
    assert_eq!(unknown.status, ToolResultStatus::Error);
    let text = unknown.content;
    assert!(
        text.contains("unknown session") && text.contains("999-missing"),
        "unknown id named: {text}"
    );

    // Over-cap requests are refused by name with the cap in the message.
    let over_list = exec(&wasm, r#"{"action":"list","limit":999}"#, "over list");
    assert_eq!(over_list.status, ToolResultStatus::Error);
    assert!(
        over_list
            .content
            .contains(&session_query::MAX_LIST.to_string())
    );
    let over_turns = exec(
        &wasm,
        r#"{"action":"read","session_id":"100-older","max_turns":999}"#,
        "over turns",
    );
    assert_eq!(over_turns.status, ToolResultStatus::Error);
    assert!(over_turns.content.contains("200"));
}

// Verifies: gh #5 row 6 - an ungranted call is a recorded `not-granted`
// refusal and never data: the component still links (the import is additive),
// list answers empty, read/search answer the refusal, and the denial journal
// records the capability.
#[test]
fn an_ungranted_session_query_call_is_a_recorded_not_granted_refusal() {
    let sb = sandbox("ungranted");
    seed_history(&sb);
    let ungranted = manifest_without_grant();
    assert!(!ungranted.contains("[capabilities.session-query]"));
    let mut host = ExtHost::new(limits(), sb.env());
    let wasm = host
        .load(COMPONENT, &ungranted)
        .expect("the tool world still links without the grant");
    wasm.set_session_archive_source(&sb.carrier());

    let list = exec(&wasm, r#"{"action":"list"}"#, "list");
    let listed = list.content;
    assert!(
        !listed.contains("200-newer") && !listed.contains("Migration notes"),
        "no prior-session data without the grant: {listed}"
    );

    let read = exec(
        &wasm,
        r#"{"action":"read","session_id":"200-newer"}"#,
        "read",
    );
    assert_eq!(read.status, ToolResultStatus::Error, "{:?}", read.content);
    let read_text = read.content;
    assert!(
        read_text.contains("not granted") && read_text.contains("session-query"),
        "read refusal is not-granted and names the capability: {read_text}"
    );
    assert!(
        !read_text.contains("MIGRATION strategy"),
        "no session data in the refusal: {read_text}"
    );

    let search = exec(
        &wasm,
        r#"{"action":"search","query":"migration"}"#,
        "search",
    );
    assert_eq!(search.status, ToolResultStatus::Error);
    let search_text = search.content;
    assert!(
        search_text.contains("not granted") && search_text.contains("session-query"),
        "{search_text}"
    );
    assert!(!search_text.contains("Migration notes"), "{search_text}");

    // The refusals are recorded in the extension's denial journal (FR-EXT-9).
    let journal = sb.root.join("data/extensions/session-query/denials.jsonl");
    let text = std::fs::read_to_string(&journal)
        .unwrap_or_else(|err| panic!("the denial journal must exist at {journal:?}: {err}"));
    let entries: Vec<serde_json::Value> = text
        .lines()
        .filter(|line| !line.trim().is_empty())
        .map(|line| serde_json::from_str(line).expect("journal line is JSON"))
        .collect();
    assert!(
        entries
            .iter()
            .any(|entry| entry["capability"] == "session-query"),
        "the refusal is recorded under session-query: {text}"
    );
    assert!(
        entries.len() >= 3,
        "all three ungranted calls were recorded: {}",
        entries.len()
    );
}
