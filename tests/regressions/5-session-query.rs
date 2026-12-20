//! Gh #5: cross-session query through the `session-query` capability.
//!
//! The structural guard for the wiring whose behaviour rows live in
//! `crates/lca-core/tests/session_archive_5.rs`,
//! `crates/lca-tools/src/capabilities/session_archive_tests.rs`,
//! `crates/lca-ext-host/tests/session_archive_5.rs` and
//! `crates/lca-registry/tests/capabilities.rs`: the interface is additive on
//! the `tool` world and grant-gated by `session-query`, the extension's output
//! is stripped compact text, and a session's own content never shows up as its
//! own prior session.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code: a panic here is a failed assertion.

use std::sync::{Arc, Mutex};

use lca_ext_abi::ExtensionDispatch as _;
use lca_ext_host::{ExtHost, ExtensionLimits, HostEnvironment};
use lca_permissions::{Decision, GrantStore, PermissionPrompt, ProposalDiff, ScopeRoots};
use lca_protocol::{FORMAT_VERSION, Record, ToolCall, ToolResultStatus};
use lca_session::{Session, SessionStore};
use lca_tools::SharedSessionArchive;

fn read(path: &str) -> String {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    std::fs::read_to_string(root.join(path)).unwrap_or_else(|err| panic!("read {path}: {err}"))
}

// Verifies: gh #5 - the interface is an additive import of the tool world,
// grant-gated by a required-reason capability in the schema and consent
// catalog, and the extension ships with exactly that grant.
#[test]
fn the_session_archive_interface_is_additive_in_the_tool_world_and_grant_gated() {
    let archive = read("wit/deps/lca-host/session-archive.wit");
    for needle in [
        "interface session-archive",
        "list-sessions: func(limit: u32) -> list<session-summary>;",
        "read-session: func(session-id: string, max-turns: u32) -> result<list<message>, error>;",
        "search-sessions: func(query: string, limit: u32) -> result<list<session-hit>, error>;",
        "record session-summary",
        "record session-hit",
        "not-granted(string)",
    ] {
        assert!(archive.contains(needle), "the interface states {needle:?}");
    }
    let tool_world = read("wit/world-tool.wit");
    assert!(
        tool_world.contains("import lca:host/session-archive@0.7.0;"),
        "the tool world imports the archive additively"
    );
    let schema = read("schemas/extension-manifest.schema.json");
    assert!(schema.contains("\"session-query\": {"));
    assert!(schema.contains("\"sessionQueryCapability\": {"));
    let capabilities = read("docs/capabilities.md");
    assert!(capabilities.contains("### session-query"));
    assert!(
        capabilities.contains("list, read, and search your prior sessions in this project"),
        "the consent sentence names the authority"
    );
    let manifest = read("extensions/session-query/extension.toml");
    assert!(manifest.contains("worlds = [\"tool\"]"));
    assert!(manifest.contains("[capabilities.session-query]"));
    assert!(manifest.contains("reason = "));
    let catalog = read("extensions/catalog.toml");
    assert!(catalog.contains("name = \"session-query\""));
    assert!(catalog.contains("capabilities = [\"session-query\"]"));
}

/// A seeded sandbox: two prior sessions plus a current session with a unique
/// marker, and a real archive source over the store.
struct Sandbox {
    roots: ScopeRoots,
    grants: Arc<Mutex<GrantStore>>,
    store: Arc<SessionStore>,
    project: std::path::PathBuf,
    current: Arc<Mutex<Session>>,
}

impl Sandbox {
    fn new(tag: &str) -> Sandbox {
        let root = lca_testkit::scratch_path(&format!("lca-regression-5-{tag}"));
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
            roots,
            grants,
            store,
            project,
            current: Arc::new(Mutex::new(current)),
        }
    }

    fn env(&self) -> Arc<HostEnvironment> {
        struct Allow;
        impl PermissionPrompt for Allow {
            fn ask(&mut self, _action: &lca_permissions::Action) -> Decision {
                Decision::Always
            }
            fn review_proposals(&mut self, _diff: &ProposalDiff) -> bool {
                false
            }
        }
        Arc::new(HostEnvironment {
            roots: self.roots.clone(),
            prompt: Arc::new(Mutex::new(Allow)),
            grant_store: self.grants.clone(),
            project: self.roots.workspace.clone(),
            proposals: None,
            dialogs: lca_permissions::SharedDialogs::default(),
        })
    }

    fn append_user(&self, session: &Session, id: &str, content: &str) {
        self.store
            .append(
                session,
                Record::User {
                    v: FORMAT_VERSION,
                    ts: 10,
                    id: id.to_string(),
                    parent: None,
                    content: content.to_string(),
                    attachments: Vec::new(),
                    queue: None,
                },
            )
            .expect("append");
    }
}

// Verifies: gh #5 - the delivered tool output is stripped compact text (no raw
// JSON schema/record keys, no reasoning) and a session's own content never
// appears as its own prior session (list excludes it, search finds nothing).
#[test]
fn the_session_query_tool_output_is_stripped_and_never_echoes_the_current_session() {
    let sb = Sandbox::new("shape");
    let prior = sb
        .store
        .create_session_with_id(&sb.project, "100-prior", "Prior work")
        .expect("prior session");
    sb.append_user(&prior, "p1", "the needle in the earlier session");
    let current = sb.current.lock().unwrap().clone();
    sb.append_user(&current, "c1", "CURRENT-MARKER-ONLY-IN-THIS-SESSION");

    let source = Arc::new(lca_core::StoreSessionArchive::new(
        sb.store.clone(),
        sb.project.clone(),
        sb.current.clone(),
    ));
    let carrier: Arc<dyn std::any::Any + Send + Sync> = Arc::new(SharedSessionArchive(source));
    let limits = ExtensionLimits {
        memory_bytes: 64 * 1024 * 1024,
        fuel_per_call: 25_000_000,
        log_limit_bytes: 4096,
    };
    let manifest = read("extensions/session-query/extension.toml");
    let component = std::fs::read(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("extensions/session-query/fixtures/component.wasm"),
    )
    .expect("committed component");
    let mut host = ExtHost::new(limits, sb.env());
    let wasm = host.load(&component, &manifest).expect("component loads");
    wasm.set_session_archive_source(&carrier);
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("runtime");
    let run = |action: &str, arguments: &str| {
        let call = ToolCall {
            call_id: "probe".to_string(),
            name: "session_query".to_string(),
            arguments: arguments.to_string(),
            parent_call_id: None,
        };
        runtime
            .block_on(wasm.execute_tool(&call))
            .unwrap_or_else(|err| panic!("{action}: {err}"))
    };

    let list = run("list", r#"{"action":"list","limit":10}"#);
    assert_eq!(list.status, ToolResultStatus::Ok, "{}", list.content);
    assert!(list.content.contains("100-prior"), "{}", list.content);
    assert!(
        !list.content.contains("CURRENT-MARKER-ONLY-IN-THIS-SESSION"),
        "current session excluded from list: {}",
        list.content
    );
    assert!(
        !list.content.contains(current.id()),
        "current session id excluded from list: {}",
        list.content
    );

    let search = run(
        "search",
        r#"{"action":"search","query":"needle","limit":10}"#,
    );
    assert_eq!(search.status, ToolResultStatus::Ok, "{}", search.content);
    assert!(search.content.contains("100-prior"), "{}", search.content);
    assert!(
        !search.content.contains("CURRENT-MARKER"),
        "current session's own content is never a hit: {}",
        search.content
    );
    let self_search = run(
        "search",
        r#"{"action":"search","query":"CURRENT-MARKER-ONLY-IN-THIS-SESSION"}"#,
    );
    assert!(
        self_search.content.contains("no matches"),
        "a search for the current session's own text finds nothing: {}",
        self_search.content
    );

    let read = run("read", r#"{"action":"read","session_id":"100-prior"}"#);
    assert_eq!(read.status, ToolResultStatus::Ok, "{}", read.content);
    assert!(
        read.content
            .contains("[user] the needle in the earlier session")
    );
    for noise in [
        "\"content\"",
        "\"role\"",
        "\"tool_calls\"",
        "\"usage\"",
        "\"session-start\"",
        "\"records\"",
    ] {
        assert!(
            !read.content.contains(noise)
                && !list.content.contains(noise)
                && !search.content.contains(noise),
            "tool output carries no raw JSON/schema noise ({noise})"
        );
    }
}
