//! gh #364: the `webkanban` extension in both delivery modes.
//!
//! The committed component exports both `tool` and `serve-http`; these rows
//! prove the shared schema parity, the real host listener path over a socket,
//! and that removing either the `serve-http` or the `fs` grant refuses by name
//! through the guest's own boundary.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code: a panic here is a failed assertion.

use std::io::{Read, Write};
use std::net::TcpStream;
use std::sync::{Arc, Mutex};

use lca_ext_abi::ExtensionDispatch as _;
use lca_ext_host::{ExtHost, ExtensionLimits, HostEnvironment};
use lca_permissions::{Decision, GrantStore, PermissionPrompt, ProposalDiff, ScopeRoots};
use lca_protocol::http::HttpRequest;
use lca_protocol::{CapabilityError, ToolCall, ToolResultStatus};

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

struct Sandbox {
    root: std::path::PathBuf,
    workspace: std::path::PathBuf,
    roots: ScopeRoots,
    store: Arc<Mutex<GrantStore>>,
}

fn sandbox(tag: &str) -> Sandbox {
    let root = lca_testkit::scratch_path(&format!("lca-webkanban-364-{tag}"));
    let _ = std::fs::remove_dir_all(&root);
    let workspace = root.join("workspace");
    for dir in [
        &workspace,
        &root.join("private"),
        &root.join("config"),
        &root.join("data"),
        &root.join("tmp"),
    ] {
        std::fs::create_dir_all(dir).expect("mkdir");
    }
    let roots = ScopeRoots {
        workspace: workspace.clone(),
        private: root.join("private"),
        home_config: root.join("config"),
        temp: root.join("tmp"),
        state_dir: root.join("data"),
    };
    let store = Arc::new(Mutex::new(
        GrantStore::open(&root.join("grants.json")).expect("grant store"),
    ));
    Sandbox {
        root,
        workspace,
        roots,
        store,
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

    fn cap(&self) -> Arc<lca_tools::Capabilities> {
        Arc::new(lca_tools::Capabilities::new(
            "webkanban",
            webkanban::manifest_grants(),
            self.roots.clone(),
            Arc::new(Mutex::new(Always)),
            self.store.clone(),
            self.workspace.clone(),
            None,
        ))
    }

    fn load(&self, manifest: &str) -> lca_ext_host::WasmExtension {
        let mut host = ExtHost::new(
            ExtensionLimits {
                memory_bytes: 64 * 1024 * 1024,
                fuel_per_call: 50_000_000,
                log_limit_bytes: 8192,
                cancel_grace: std::time::Duration::ZERO,
                on_crash: lca_ext_host::OnCrash::Disable,
                exclusive: false,
            },
            self.env(),
        );
        host.load(COMPONENT, manifest).expect("component loads")
    }

    fn board_path(&self) -> std::path::PathBuf {
        self.workspace.join(".lca/kanban/board.json")
    }
}

fn manifest_without_section(section: &str) -> String {
    let mut out = String::new();
    let mut skipping = false;
    for line in MANIFEST.lines() {
        let trimmed = line.trim_start();
        if trimmed.starts_with('[') {
            skipping = trimmed.starts_with(section);
        }
        if !skipping {
            out.push_str(line);
            out.push('\n');
        }
    }
    out
}

fn call(arguments: serde_json::Value) -> ToolCall {
    ToolCall {
        call_id: "c1".to_string(),
        name: "kanban".to_string(),
        arguments: arguments.to_string(),
        parent_call_id: None,
    }
}

fn runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("runtime")
}

fn raw_http(
    addr: std::net::SocketAddr,
    session: &str,
    token: &str,
    method: &str,
    path: &str,
    body: &str,
) -> String {
    let mut stream = TcpStream::connect(addr).expect("connect");
    stream
        .set_read_timeout(Some(std::time::Duration::from_secs(10)))
        .expect("timeout");
    write!(
        stream,
        "{method} /{session}/webkanban{path}?token={token} HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nConnection: close\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
        addr.port(),
        body.len()
    )
    .expect("write request");
    let mut response = String::new();
    stream.read_to_string(&mut response).expect("read response");
    response
}

// Verifies: gh #364 AC1 and the #285 rule - the native handle's tool spec and
// the committed component's `get-schema` export are exactly equal.
#[test]
fn the_webkanban_tool_schema_is_the_same_in_both_delivery_modes() {
    let sb = sandbox("schema");
    let native = webkanban::Webkanban::new(sb.cap());
    let native_spec = native
        .tool_specs()
        .expect("native answers")
        .into_iter()
        .next()
        .expect("one tool");
    let wasm = sb.load(MANIFEST);
    let wasm_spec = wasm
        .tool_specs()
        .expect("wasm answers")
        .into_iter()
        .next()
        .expect("one tool");
    assert_eq!(native_spec, wasm_spec);
    assert_eq!(native_spec.name, "kanban");
}

// Verifies: gh #364 AC3/AC4/AC5 - the committed component serves the page and
// API over the host's real listener; a human POST through the gateway is
// visible to the agent tool and an agent mutation appears in the API state.
#[test]
fn the_wasm_webkanban_mount_serves_over_the_host_listener() {
    let sb = sandbox("gateway");
    let handle = sb.load(MANIFEST);
    let session = "sess-webkanban";
    let mount = handle
        .serve_http_mount(session)
        .expect("the component mounts");

    let mut listener = lca_tools::serve_http::bind(
        Arc::new(lca_tools::serve_http::StaticMounts::new(vec![mount])),
        lca_tools::serve_http::SessionToken::from_known("kanban-token"),
    )
    .expect("the listener binds");
    let addr = listener.bound().addr;

    let page = raw_http(addr, session, "kanban-token", "GET", "/", "");
    assert!(page.starts_with("HTTP/1.1 200"), "{page}");
    assert!(page.contains("<!doctype html>"), "{page}");
    assert!(page.contains("api/board"), "{page}");
    assert!(
        !page.contains("http://") && !page.contains("https://"),
        "{page}"
    );

    let created = raw_http(
        addr,
        session,
        "kanban-token",
        "POST",
        "/api/board",
        r#"{"action":"create","title":"Human card","column":"in_progress","priority":"urgent","tags":["browser"]}"#,
    );
    assert!(created.starts_with("HTTP/1.1 200"), "{created}");
    assert!(created.contains("\"TASK-1\""), "{created}");
    assert!(
        sb.board_path().is_file(),
        "the guest wrote the workspace board"
    );

    let rt = runtime();
    let listed = rt
        .block_on(handle.execute_tool(&call(serde_json::json!({"action": "list"}))))
        .expect("the tool answers");
    assert_eq!(listed.status, ToolResultStatus::Ok, "{}", listed.content);
    assert!(
        listed
            .content
            .contains("TASK-1 | Human card | in_progress | urgent"),
        "{}",
        listed.content
    );

    let agent = rt
        .block_on(handle.execute_tool(&call(serde_json::json!({
            "action": "create",
            "title": "Agent card",
            "column": "done",
            "priority": "high"
        }))))
        .expect("the tool answers");
    assert_eq!(agent.status, ToolResultStatus::Ok, "{}", agent.content);
    assert_eq!(agent.content, "TASK-2");

    let state = raw_http(addr, session, "kanban-token", "GET", "/api/board", "");
    assert!(state.starts_with("HTTP/1.1 200"), "{state}");
    assert!(
        state.contains("Agent card") && state.contains("TASK-2"),
        "{state}"
    );
    assert!(state.contains("Human card"), "{state}");
    listener.stop();
}

// Verifies: gh #364 AC5 and the capability boundary - with `serve-http`
// ungranted the host refuses the mount by name; with `fs` ungranted the tool
// and the API both refuse by name and nothing is written.
#[test]
fn the_wasm_webkanban_guest_uses_only_granted_capabilities() {
    let no_http = sandbox("deny-serve-http");
    let without_http = manifest_without_section("[capabilities.serve-http]");
    assert!(!without_http.contains("[capabilities.serve-http]"));
    let handle = no_http.load(&without_http);
    let mount = handle
        .serve_http_mount("sess")
        .expect("the world is declared so a mount exists");
    let err = mount
        .answer(
            "http://127.0.0.1:8080/sess/webkanban/",
            HttpRequest {
                method: "GET".to_string(),
                path: "/".to_string(),
                query: String::new(),
                headers: Vec::new(),
                body: Vec::new(),
            },
        )
        .expect_err("an ungranted serve-http is refused");
    assert!(matches!(err, CapabilityError::NotGranted(_)), "{err:?}");
    assert!(
        err.text().contains("serve-http"),
        "the refusal names the capability: {}",
        err.text()
    );
    assert!(handle.denial_count() > 0, "the host recorded the denial");

    let no_fs = sandbox("deny-fs");
    let without_fs = manifest_without_section("[capabilities.fs]");
    assert!(!without_fs.contains("[capabilities.fs]"));
    let handle = no_fs.load(&without_fs);
    let rt = runtime();
    let result = rt
        .block_on(handle.execute_tool(&call(serde_json::json!({
            "action": "create",
            "title": "Must not land"
        }))))
        .expect("the tool answers with an error result");
    assert_eq!(result.status, ToolResultStatus::Error, "{}", result.content);
    assert!(
        result.content.contains("not granted") && result.content.contains("fs"),
        "the refusal names fs and not granted: {}",
        result.content
    );
    assert!(
        !no_fs.board_path().exists(),
        "nothing was written without fs"
    );

    let mount = handle.serve_http_mount("sess").expect("mount exists");
    let response = mount
        .answer(
            "http://127.0.0.1:8080/sess/webkanban/",
            HttpRequest {
                method: "GET".to_string(),
                path: "/api/board".to_string(),
                query: String::new(),
                headers: Vec::new(),
                body: Vec::new(),
            },
        )
        .expect("the handler answers an API error response");
    assert_eq!(response.status, 500);
    let body = String::from_utf8_lossy(&response.body);
    assert!(
        body.contains("not granted") && body.contains("fs"),
        "the API error names fs and not granted: {body}"
    );
    assert!(!no_fs.board_path().exists());
}

// Verifies: gh #364 AC2/AC5 - the native twin's mount answers the same page and
// API on a real workspace file, so the native path is not schema-only.
#[test]
fn the_native_webkanban_handle_serves_and_mutates_the_workspace_board() {
    let sb = sandbox("native");
    let native = webkanban::Webkanban::new(sb.cap());
    let mount = native.serve_http_mount("sess").expect("native mounts");
    let response = mount
        .answer(
            "http://127.0.0.1:8080/sess/webkanban/",
            HttpRequest {
                method: "POST".to_string(),
                path: "/api/board".to_string(),
                query: String::new(),
                headers: Vec::new(),
                body: br#"{"action":"create","title":"Native card","priority":"low"}"#.to_vec(),
            },
        )
        .expect("native answers");
    assert_eq!(response.status, 200);
    assert!(String::from_utf8_lossy(&response.body).contains("TASK-1"));
    assert!(sb.board_path().is_file());
    let text = std::fs::read_to_string(sb.board_path()).expect("board readable");
    assert!(text.contains("\"title\": \"Native card\""), "{text}");
    let _ = sb.root;
}
