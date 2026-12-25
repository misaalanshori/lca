//! Delivery row for the committed WASM component (gh #193): the command world
//! runs through `ExtHost` with its real manifest, a real scratch filesystem,
//! a real loopback HTTP server (`net-local` granted in the test manifest),
//! and a scripted dialog prompter.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code: a panic here is a failed assertion.

use std::collections::BTreeMap;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use lca_ext_abi::{ExtensionDispatch as _, World};
use lca_ext_host::{ExtHost, ExtensionLimits, HostEnvironment};
use lca_permissions::{
    Decision, DialogPrompt, GrantStore, PermissionPrompt, ProposalDiff, Question, ScopeRoots,
    SharedDialogs,
};
use lca_protocol::CommandEffect;

const NAME: &str = "claude-plugins";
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

#[derive(Default)]
struct ScriptedDialogs {
    confirm_answer: bool,
    calls: Vec<(String, String)>,
}

impl DialogPrompt for ScriptedDialogs {
    fn confirm(&mut self, title: &str, message: &str) -> bool {
        self.calls.push((title.to_string(), message.to_string()));
        self.confirm_answer
    }
    fn select(&mut self, _title: &str, _options: &[String]) -> Option<String> {
        None
    }
    fn input(&mut self, _label: &str, _placeholder: Option<&str>) -> Option<String> {
        None
    }
    fn notify(&mut self, _message: &str, _level: &str) {}
    fn questionnaire(
        &mut self,
        _title: &str,
        _questions: &[Question],
    ) -> Option<Vec<lca_permissions::Answer>> {
        None
    }
}

struct Sandbox {
    workspace: PathBuf,
    private: PathBuf,
    roots: ScopeRoots,
    store: Arc<Mutex<GrantStore>>,
    dialogs: Arc<Mutex<ScriptedDialogs>>,
    shared: SharedDialogs,
}

fn sandbox(tag: &str) -> Sandbox {
    let root = lca_testkit::scratch_path(&format!("lca-claude-plugins-193-{tag}"));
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
    let scripted = Arc::new(Mutex::new(ScriptedDialogs {
        confirm_answer: true,
        calls: Vec::new(),
    }));
    let shared = SharedDialogs::default();
    shared.set(scripted.clone());
    Sandbox {
        workspace,
        private,
        roots,
        store,
        dialogs: scripted,
        shared,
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

    fn load(&self, manifest: &str) -> lca_ext_host::WasmExtension {
        let mut host = ExtHost::new(
            ExtensionLimits {
                memory_bytes: 64 * 1024 * 1024,
                fuel_per_call: 400_000_000,
                log_limit_bytes: 8192,
            },
            self.env(),
        );
        host.load(COMPONENT, manifest).expect("component loads")
    }

    fn ws_text(&self, path: &str) -> Option<String> {
        std::fs::read_to_string(self.workspace.join(path)).ok()
    }

    fn ws_exists(&self, path: &str) -> bool {
        self.workspace.join(path).exists()
    }

    fn private_manifest(&self) -> PathBuf {
        self.private.join(NAME).join("installed_plugins.json")
    }
}

fn loopback_manifest() -> String {
    format!("{MANIFEST}\n[capabilities.net-local]\naddresses = [\"127.0.0.1\"]\n")
}

fn manifest_without(table: &str) -> String {
    let mut out = String::new();
    let mut skipping = false;
    for line in MANIFEST.lines() {
        let trimmed = line.trim_start();
        if trimmed.starts_with('[') {
            skipping = trimmed.starts_with(table);
        }
        if !skipping {
            out.push_str(line);
            out.push('\n');
        }
    }
    out
}

fn command_text(handle: &lca_ext_host::WasmExtension, argument: &str) -> String {
    let plan = handle
        .invoke_command(NAME, argument)
        .expect("the command world answers");
    plan.into_iter()
        .filter_map(|effect| match effect {
            CommandEffect::ShowWidget(text) => Some(text),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("\n")
}

struct Route {
    status: u16,
    content_type: &'static str,
    body: String,
}

struct Server {
    port: u16,
    stop: Arc<AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl Server {
    fn start(routes: BTreeMap<String, Route>) -> Server {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        listener.set_nonblocking(true).expect("nonblocking");
        let port = listener.local_addr().expect("addr").port();
        let stop = Arc::new(AtomicBool::new(false));
        let stop_thread = stop.clone();
        let thread = std::thread::spawn(move || {
            while !stop_thread.load(Ordering::SeqCst) {
                match listener.accept() {
                    Ok((stream, _)) => serve(stream, &routes),
                    Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {
                        std::thread::sleep(Duration::from_millis(5));
                    }
                    Err(_) => break,
                }
            }
        });
        Server {
            port,
            stop,
            thread: Some(thread),
        }
    }

    fn repo_url(&self) -> String {
        format!("http://127.0.0.1:{}/octo/skills", self.port)
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

fn serve(mut stream: TcpStream, routes: &BTreeMap<String, Route>) {
    // A socket accepted from the nonblocking listener must be handled in
    // blocking mode here (Windows inherits the listener's mode); otherwise a
    // request that has not landed yet closes the connection with no response.
    let _ = stream.set_nonblocking(false);
    let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(5)));
    let mut request = Vec::new();
    let mut buffer = [0u8; 2048];
    let started = std::time::Instant::now();
    while !request.windows(4).any(|window| window == b"\r\n\r\n") {
        match stream.read(&mut buffer) {
            Ok(0) => return,
            Ok(count) => request.extend_from_slice(&buffer[..count]),
            Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {
                if started.elapsed() > Duration::from_secs(5) {
                    return;
                }
                std::thread::sleep(Duration::from_millis(5));
            }
            Err(_) => return,
        }
        if request.len() > 64 * 1024 {
            return;
        }
    }
    let text = String::from_utf8_lossy(&request);
    let target = text
        .lines()
        .next()
        .and_then(|line| line.split_whitespace().nth(1))
        .unwrap_or("/");
    let path = target.split('?').next().unwrap_or(target);
    let (status, content_type, body) = match routes.get(path) {
        Some(route) => (route.status, route.content_type, route.body.clone()),
        None => (404, "text/plain", "not found".to_string()),
    };
    let response = format!(
        "HTTP/1.1 {status} {}\r\ncontent-type: {content_type}\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
        if status == 200 { "OK" } else { "Error" },
        body.len()
    );
    let _ = stream.write_all(response.as_bytes());
    let _ = stream.flush();
}

fn routes() -> BTreeMap<String, Route> {
    let json_route = |value: serde_json::Value| Route {
        status: 200,
        content_type: "application/json",
        body: value.to_string(),
    };
    let text_route = |body: &str| Route {
        status: 200,
        content_type: "text/plain",
        body: body.to_string(),
    };
    let mut routes = BTreeMap::new();
    routes.insert(
        "/repos/octo/skills".to_string(),
        json_route(serde_json::json!({ "default_branch": "main" })),
    );
    routes.insert(
        "/octo/skills/main/.claude-plugin/marketplace.json".to_string(),
        json_route(serde_json::json!({
            "name": "Octo",
            "plugins": [
                {
                    "name": "demo",
                    "source": "./plugins/demo",
                    "description": "Demo plugin",
                    "version": "1.0.0"
                },
                { "name": "other", "source": "./plugins/other" }
            ]
        })),
    );
    routes.insert(
        "/repos/octo/skills/contents/plugins/demo/skills".to_string(),
        json_route(serde_json::json!([
            { "name": "review", "type": "dir" },
            { "name": "triage", "type": "dir" }
        ])),
    );
    routes.insert(
        "/octo/skills/main/plugins/demo/skills/review/SKILL.md".to_string(),
        text_route("---\nname: review\n---\nReview the diff.\n"),
    );
    routes.insert(
        "/octo/skills/main/plugins/demo/skills/triage/SKILL.md".to_string(),
        text_route("---\nname: triage\n---\nTriage the issue.\n"),
    );
    routes.insert(
        "/octo/skills/main/plugins/demo/.mcp.json".to_string(),
        json_route(serde_json::json!({
            "mcpServers": {
                "github": {
                    "command": "npx",
                    "args": ["-y", "@mcp/github"],
                    "env": { "GITHUB_TOKEN": "${GITHUB_TOKEN}" }
                }
            }
        })),
    );
    routes
}

// Verifies: gh #193 AC1-AC5 - the committed component links and runs through
// the command world with its real manifest (`fs` workspace+private, `net`
// GitHub hosts plus the test's `net-local` loopback grant), registers a
// catalog from a real loopback server, previews and installs a plugin's skills
// and MCP server, marks it installed, removes exactly what it wrote, and
// cannot reach the network or filesystem without the matching grants.
#[test]
fn the_wasm_claude_plugins_guest_runs_through_the_command_world_and_net_fs_capabilities() {
    let server = Server::start(routes());
    let sb = sandbox("delivery");
    let handle = sb.load(&loopback_manifest());
    assert!(handle.worlds().contains(&World::Command));
    let spec = handle.command_specs().expect("spec").remove(0);
    assert_eq!(spec.name, NAME);
    assert_eq!(spec.extras.get("dialogs").map(String::as_str), Some("true"));
    assert_eq!(
        spec.completion,
        lca_protocol::Completion::List(
            ["add", "list", "install", "remove"]
                .into_iter()
                .map(str::to_string)
                .collect()
        )
    );
    assert!(MANIFEST.contains("[capabilities.fs]"));
    assert!(MANIFEST.contains("workspace = \"read-write\""));
    assert!(MANIFEST.contains("private = \"read-write\""));
    assert!(MANIFEST.contains("hosts = [\"api.github.com\", \"raw.githubusercontent.com\"]"));

    let added = command_text(&handle, &format!("add {}", server.repo_url()));
    assert!(added.contains("added catalog"), "{added}");
    assert!(added.contains("2 plugin(s): demo, other"), "{added}");
    assert!(sb.private_manifest().is_file(), "private registry written");
    let listed = command_text(&handle, "list");
    assert!(listed.contains("demo [available]"), "{listed}");

    std::fs::create_dir_all(sb.workspace.join(".lca/skills/unrelated")).expect("mkdir");
    std::fs::write(
        sb.workspace.join(".lca/skills/unrelated/SKILL.md"),
        "unrelated skill\n",
    )
    .expect("seed unrelated skill");
    let existing_mcp = "{\n  \"mcpServers\": {\n    \"mine\": { \"command\": \"echo\" }\n  }\n}\n";
    std::fs::write(sb.workspace.join(".lca/mcp.json"), existing_mcp).expect("seed mcp");

    let installed = command_text(&handle, "install demo");
    assert!(installed.contains("installed plugin `demo`"), "{installed}");
    assert!(
        installed.contains("2 skill(s) (review, triage)"),
        "{installed}"
    );
    assert!(
        installed.contains("1 MCP server(s) (demo-github)"),
        "{installed}"
    );
    assert_eq!(
        sb.ws_text(".lca/skills/demo-review/SKILL.md").as_deref(),
        Some("---\nname: review\n---\nReview the diff.\n")
    );
    assert_eq!(
        sb.ws_text(".lca/skills/demo-triage/SKILL.md").as_deref(),
        Some("---\nname: triage\n---\nTriage the issue.\n")
    );
    assert_eq!(
        sb.ws_text(".lca/skills/unrelated/SKILL.md").as_deref(),
        Some("unrelated skill\n")
    );
    let mcp = sb.ws_text(".lca/mcp.json").expect("mcp.json");
    assert!(
        mcp.contains("  \"mcpServers\": {\n    \"mine\": { \"command\": \"echo\" }"),
        "{mcp}"
    );
    let parsed: serde_json::Value = serde_json::from_str(&mcp).expect("mcp parses");
    assert_eq!(parsed["mcpServers"]["demo-github"]["command"], "npx");
    assert_eq!(
        parsed["mcpServers"]["demo-github"]["args"],
        serde_json::json!(["-y", "@mcp/github"])
    );
    {
        let calls = sb.dialogs.lock().unwrap();
        assert_eq!(calls.calls.len(), 1);
        assert!(calls.calls[0].0.contains("Install Claude plugin: 'demo'"));
        assert!(
            calls.calls[0]
                .1
                .contains("demo-github (command: npx -y @mcp/github)"),
            "{}",
            calls.calls[0].1
        );
    }
    let listed = command_text(&handle, "list");
    assert!(listed.contains("demo [installed]"), "{listed}");
    assert!(listed.contains("other [available]"), "{listed}");

    let removed = command_text(&handle, "remove demo");
    assert!(removed.contains("removed plugin `demo`"), "{removed}");
    assert!(!sb.ws_exists(".lca/skills/demo-review/SKILL.md"));
    assert!(!sb.ws_exists(".lca/skills/demo-triage/SKILL.md"));
    assert_eq!(
        sb.ws_text(".lca/skills/unrelated/SKILL.md").as_deref(),
        Some("unrelated skill\n")
    );
    assert_eq!(
        sb.ws_text(".lca/mcp.json").as_deref(),
        Some(existing_mcp),
        "remove restores the pre-install mcp.json bytes"
    );

    // Denied paths: without `[capabilities.net]`/`net-local` the guest links
    // (net is host-satisfied) but its fetch is refused and recorded.
    let denied = sb.load(&manifest_without("[capabilities.net]"));
    let refused = command_text(&denied, &format!("add {}", server.repo_url()));
    assert!(
        refused.contains("not granted") || refused.contains("permission denied"),
        "{refused}"
    );
    assert!(denied.denial_count() > 0, "the denial was recorded");

    // Without the fs workspace grant, install's write is refused and recorded.
    let no_fs = sb.load(&format!(
        "{}\n[capabilities.net-local]\naddresses = [\"127.0.0.1\"]\n",
        manifest_without("[capabilities.fs]")
    ));
    let refused = command_text(&no_fs, "list");
    assert!(
        refused.contains("not granted") || refused.contains("permission denied"),
        "{refused}"
    );
    assert!(no_fs.denial_count() > 0, "the fs denial was recorded");
}
