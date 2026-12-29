//! Gh #5: cross-session query through the generic ad hoc fs path grant.
//!
//! The structural guard for the withdrawal of the bespoke session-archive
//! interface and capability (added and removed inside the unreleased 0.7
//! development window) and the moved extension: `session-query` declares only
//! `[capabilities.fs]` with no fixed scopes, reads the user-attached `sessions`
//! scope through `lca:host/fs`, refuses without a grant naming the attach
//! command, and returns stripped compact dialogue from guest-side JSONL
//! parsing.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code: a panic here is a failed assertion.

use std::sync::{Arc, Mutex};

use lca_ext_abi::ExtensionDispatch as _;
use lca_ext_host::{ExtHost, ExtensionLimits, HostEnvironment};
use lca_permissions::{Decision, FsMode, GrantStore, PermissionPrompt, ProposalDiff, ScopeRoots};
use lca_protocol::{FORMAT_VERSION, Record, ToolCall, ToolResultStatus};
use lca_session::SessionStore;

fn read(path: &str) -> String {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    std::fs::read_to_string(root.join(path)).unwrap_or_else(|err| panic!("read {path}: {err}"))
}

struct Allow;
impl PermissionPrompt for Allow {
    fn ask(&mut self, _action: &lca_permissions::Action) -> Decision {
        Decision::Always
    }
    fn review_proposals(&mut self, _diff: &ProposalDiff) -> bool {
        false
    }
}

// Verifies: gh #5 - the bespoke session-archive interface and the
// session-query capability are gone from the ABI/schema/docs, and the
// extension now asks only for an empty `fs` declaration plus a user-attached
// path scope named `sessions`.
#[test]
fn the_session_query_extension_uses_the_generic_ad_hoc_fs_grant_not_a_session_interface() {
    let archive_wit = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("wit/deps/lca-host/session-archive.wit");
    assert!(
        !archive_wit.exists(),
        "the withdrawn session-archive interface must stay deleted"
    );
    let tool_world = read("wit/world-tool.wit");
    assert!(
        !tool_world.contains("session-archive"),
        "the tool world no longer imports a session archive"
    );
    let schema = read("schemas/extension-manifest.schema.json");
    assert!(!schema.contains("session-query"));
    assert!(!schema.contains("sessionQueryCapability"));
    let capabilities = read("docs/capabilities.md");
    assert!(!capabilities.contains("### session-query"));
    assert!(
        capabilities.contains("lca ext grant-path session-query sessions"),
        "the ad hoc path-grant docs name the CLI attach shape"
    );
    let manifest = read("extensions/session-query/extension.toml");
    assert!(manifest.contains("worlds = [\"tool\"]"));
    assert!(manifest.contains("[capabilities.fs]"));
    assert!(!manifest.contains("session-query]"));
    assert!(!manifest.contains("reason = \"Reads prior sessions"));
    let source = read("extensions/session-query/src/lib.rs");
    assert!(
        source.contains("pub const SCOPE: &str = \"sessions\";"),
        "the guest names the user-attached scope"
    );
    assert!(
        source.contains("lca:host/fs@0.7.0"),
        "the guest reaches files only through the existing fs import"
    );
    assert!(!source.contains("session_archive"));
    let usage = read("docs/usage.md");
    assert!(
        usage.contains("lca ext grant-path session-query sessions"),
        "user docs name the attach command"
    );
}

// Verifies: gh #5 - the committed component refuses with the attach hint and
// no session data before a grant exists, then after the user attaches the
// seeded sessions directory it returns compact stripped dialogue: list
// newest-first, read `[role] text` without reasoning, search hit with
// session/turn/snippet, no JSON schema or record metadata keys.
#[test]
fn the_session_query_tool_refuses_without_grant_and_is_stripped_with_one() {
    let root = lca_testkit::scratch_path("lca-regression-5-fs");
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
    let older = store
        .create_session_with_id(&project, "100-older", "Older notes")
        .expect("older");
    store
        .append(
            &older,
            Record::User {
                v: FORMAT_VERSION,
                ts: 1_766_000_000_000,
                id: "u1".to_string(),
                parent: None,
                content: "deployment notes from before".to_string(),
                attachments: Vec::new(),
                queue: None,
            },
        )
        .expect("append older");
    let newer = store
        .create_session_with_id(&project, "200-newer", "Migration plan")
        .expect("newer");
    store
        .append(
            &newer,
            Record::User {
                v: FORMAT_VERSION,
                ts: 1_766_000_000_100,
                id: "u2".to_string(),
                parent: None,
                content: "plan the migration".to_string(),
                attachments: Vec::new(),
                queue: None,
            },
        )
        .expect("append newer user");
    store
        .append(
            &newer,
            Record::Assistant {
                v: FORMAT_VERSION,
                ts: 1_766_000_000_200,
                id: "a2".to_string(),
                parent: None,
                content: vec![lca_protocol::ContentBlock::Text {
                    text: "take a backup first".to_string(),
                }],
                reasoning: Some("HIDDEN-REASONING".to_string()),
                reasoning_signature: None,
                provider_thinking_level: None,
                model: Some("m".to_string()),
                provider: Some("p".to_string()),
                usage: None,
            },
        )
        .expect("append newer assistant");

    let env = Arc::new(HostEnvironment {
        roots: roots.clone(),
        prompt: Arc::new(Mutex::new(Allow)),
        grant_store: grants.clone(),
        project: project.clone(),
        proposals: None,
        dialogs: lca_permissions::SharedDialogs::default(),
    });
    let limits = ExtensionLimits {
        memory_bytes: 64 * 1024 * 1024,
        fuel_per_call: 25_000_000,
        log_limit_bytes: 4096,
        cancel_grace: std::time::Duration::ZERO,
        on_crash: lca_ext_host::OnCrash::Disable,
        exclusive: false,
    };
    let manifest = read("extensions/session-query/extension.toml");
    let component = std::fs::read(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("extensions/session-query/fixtures/component.wasm"),
    )
    .expect("committed component");
    let mut host = ExtHost::new(limits, env);
    let wasm = host.load(&component, &manifest).expect("component loads");
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("runtime");
    let run = |arguments: &str| -> lca_protocol::ToolResult {
        rt.block_on(wasm.execute_tool(&ToolCall {
            call_id: "probe".to_string(),
            name: "session_query".to_string(),
            arguments: arguments.to_string(),
            parent_call_id: None,
        }))
        .expect("call")
    };

    // Before any attachment: refuse with the attach instruction and no data.
    let refused = run(r#"{"action":"list"}"#);
    assert_eq!(refused.status, ToolResultStatus::Error);
    assert!(
        refused
            .content
            .contains("lca ext grant-path session-query sessions")
            && refused.content.contains("~/.lca/sessions"),
        "{}",
        refused.content
    );
    for secret in ["100-older", "200-newer", "Older notes", "Migration plan"] {
        assert!(!refused.content.contains(secret), "{}", refused.content);
    }

    // The user attaches the sessions directory read-only; live on the next call.
    grants
        .lock()
        .unwrap()
        .approve_fs_path(
            &project,
            "session-query",
            "sessions",
            &sessions_dir,
            FsMode::Read,
        )
        .expect("attach");

    let list = run(r#"{"action":"list","limit":10}"#);
    assert_eq!(list.status, ToolResultStatus::Ok, "{}", list.content);
    assert!(list.content.contains("200-newer"), "{}", list.content);
    assert!(
        list.content.find("200-newer") < list.content.find("100-older"),
        "newest first: {}",
        list.content
    );
    assert!(list.content.contains("Migration plan"), "{}", list.content);

    let read_out = run(r#"{"action":"read","session_id":"200-newer"}"#);
    assert_eq!(
        read_out.status,
        ToolResultStatus::Ok,
        "{}",
        read_out.content
    );
    assert!(
        read_out.content.contains("[user] plan the migration")
            && read_out.content.contains("[assistant] take a backup first"),
        "{}",
        read_out.content
    );
    assert!(!read_out.content.contains("HIDDEN-REASONING"));

    let search = run(r#"{"action":"search","query":"deployment"}"#);
    assert_eq!(search.status, ToolResultStatus::Ok, "{}", search.content);
    assert!(
        search.content.contains("100-older turn 1 [user]"),
        "{}",
        search.content
    );
    for noise in [
        "\"content\"",
        "\"role\"",
        "\"usage\"",
        "\"tool_calls\"",
        "\"reasoning\"",
        "\"records\"",
    ] {
        for output in [&list.content, &read_out.content, &search.content] {
            assert!(
                !output.contains(noise),
                "no raw schema noise {noise}: {output}"
            );
        }
    }
    let _ = std::fs::remove_dir_all(&root);
}
