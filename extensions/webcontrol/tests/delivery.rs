//! Gh #168: the `webcontrol` extension through the real host gateway in both
//! delivery modes.
//!
//! The committed component is loaded through `ExtHost`, mounted on the host's
//! loopback listener, and driven with raw HTTP to prove the page, the seeded
//! screen frame, the key queue and the capability gate all cross the real
//! boundary. The native twin runs the same page and frame path.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code: a panic here is a failed assertion.

use std::collections::VecDeque;
use std::io::{Read, Write};
use std::net::TcpStream;
use std::sync::{Arc, Mutex};

use lca_ext_abi::{ExtensionDispatch as _, World};
use lca_ext_host::{ExtHost, ExtensionLimits, HostEnvironment};
use lca_permissions::{
    Answer, Decision, DialogPrompt, GrantStore, PermissionPrompt, ProposalDiff, Question,
    ScopeRoots, SharedDialogs,
};
use lca_protocol::CapabilityError;
use lca_protocol::http::HttpRequest;
use lca_tools::{CapabilityGrants, ScreenSnapshot, ScreenSource, SharedScreen};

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
struct SeededScreen {
    frame: Mutex<Option<ScreenSnapshot>>,
    keys: Mutex<Vec<String>>,
}

impl SeededScreen {
    fn with(frame: ScreenSnapshot) -> Arc<SeededScreen> {
        Arc::new(SeededScreen {
            frame: Mutex::new(Some(frame)),
            keys: Mutex::new(Vec::new()),
        })
    }

    fn keys(&self) -> Vec<String> {
        self.keys.lock().unwrap().clone()
    }
}

impl ScreenSource for SeededScreen {
    fn snapshot(&self) -> Option<ScreenSnapshot> {
        self.frame.lock().unwrap().clone()
    }

    fn send_keys(&self, data: &str) -> Result<(), CapabilityError> {
        self.keys.lock().unwrap().push(data.to_string());
        Ok(())
    }
}

#[derive(Debug, Default)]
struct DialogCalls {
    selects: Vec<(String, Vec<String>)>,
    confirms: Vec<(String, String)>,
    inputs: Vec<String>,
    editors: Vec<String>,
    questionnaires: Vec<String>,
}

struct ScriptedDialogs {
    picks: VecDeque<Option<String>>,
    calls: Arc<Mutex<DialogCalls>>,
}

impl DialogPrompt for ScriptedDialogs {
    fn confirm(&mut self, title: &str, message: &str) -> bool {
        self.calls
            .lock()
            .unwrap()
            .confirms
            .push((title.to_string(), message.to_string()));
        false
    }

    fn select(&mut self, title: &str, options: &[String]) -> Option<String> {
        self.calls
            .lock()
            .unwrap()
            .selects
            .push((title.to_string(), options.to_vec()));
        self.picks.pop_front().flatten()
    }

    fn input(&mut self, label: &str, _placeholder: Option<&str>) -> Option<String> {
        self.calls.lock().unwrap().inputs.push(label.to_string());
        None
    }

    fn notify(&mut self, _message: &str, _level: &str) {}

    fn editor(&mut self, title: &str, _prefill: Option<&str>) -> Option<String> {
        self.calls.lock().unwrap().editors.push(title.to_string());
        None
    }

    fn questionnaire(&mut self, title: &str, _questions: &[Question]) -> Option<Vec<Answer>> {
        self.calls
            .lock()
            .unwrap()
            .questionnaires
            .push(title.to_string());
        None
    }
}

struct Sandbox {
    workspace: std::path::PathBuf,
    roots: ScopeRoots,
    store: Arc<Mutex<GrantStore>>,
    dialogs: SharedDialogs,
}

fn sandbox(tag: &str) -> Sandbox {
    let root = lca_testkit::scratch_path(&format!("lca-webcontrol-168-{tag}"));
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
        workspace,
        roots,
        store,
        dialogs: SharedDialogs::default(),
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
            dialogs: self.dialogs.clone(),
        })
    }

    fn script_dialogs(&self, picks: Vec<Option<String>>) -> Arc<Mutex<DialogCalls>> {
        let calls = Arc::new(Mutex::new(DialogCalls::default()));
        self.dialogs.set(Arc::new(Mutex::new(ScriptedDialogs {
            picks: picks.into(),
            calls: calls.clone(),
        })));
        calls
    }

    fn cap(&self, grants: CapabilityGrants) -> Arc<lca_tools::Capabilities> {
        Arc::new(lca_tools::Capabilities::new(
            "webcontrol",
            grants,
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
}

fn raw_http(
    addr: std::net::SocketAddr,
    session: &str,
    token: &str,
    method: &str,
    path: &str,
    body: &str,
) -> String {
    raw_http_with_headers(addr, session, Some(token), method, path, &[], body)
}

fn raw_http_with_headers(
    addr: std::net::SocketAddr,
    session: &str,
    token: Option<&str>,
    method: &str,
    path: &str,
    headers: &[(&str, &str)],
    body: &str,
) -> String {
    let mut stream = TcpStream::connect(addr).expect("connect");
    stream
        .set_read_timeout(Some(std::time::Duration::from_secs(10)))
        .expect("timeout");
    let query = token.map_or(String::new(), |token| format!("?token={token}"));
    let mut extra = String::new();
    for (name, value) in headers {
        extra.push_str(&format!("{name}: {value}\r\n"));
    }
    write!(
        stream,
        "{method} /{session}/webcontrol{path}{query} HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nConnection: close\r\nContent-Type: application/json\r\nContent-Length: {}\r\n{extra}\r\n{body}",
        addr.port(),
        body.len()
    )
    .expect("write request");
    let mut response = String::new();
    stream.read_to_string(&mut response).expect("read response");
    response
}

fn response_status(response: &str) -> u16 {
    response
        .lines()
        .next()
        .and_then(|line| line.split_whitespace().nth(1))
        .and_then(|code| code.parse().ok())
        .unwrap_or_else(|| panic!("no status line: {response}"))
}

fn response_header<'a>(response: &'a str, name: &str) -> Option<&'a str> {
    let (head, _) = response.split_once("\r\n\r\n")?;
    let prefix = format!("{}:", name.to_ascii_lowercase());
    head.lines().find_map(|line| {
        let lowered = line.to_ascii_lowercase();
        lowered
            .starts_with(&prefix)
            .then(|| line.split_once(':').map(|(_, value)| value.trim()))
            .flatten()
    })
}

fn response_set_cookies(response: &str) -> Vec<String> {
    let (head, _) = response.split_once("\r\n\r\n").unwrap_or((response, ""));
    head.lines()
        .filter_map(|line| {
            let lowered = line.to_ascii_lowercase();
            lowered
                .starts_with("set-cookie:")
                .then(|| {
                    line.split_once(':')
                        .map(|(_, value)| value.trim().to_string())
                })
                .flatten()
        })
        .collect()
}

fn response_json(response: &str) -> serde_json::Value {
    let body = response
        .split_once("\r\n\r\n")
        .map(|(_, body)| body)
        .expect("response has header/body separator");
    serde_json::from_str(body).unwrap_or_else(|err| panic!("JSON body ({err}): {response}"))
}

fn command_text(handle: &lca_ext_host::WasmExtension, argument: &str) -> String {
    handle
        .invoke_command("settings", argument)
        .expect("the settings command answers")
        .into_iter()
        .filter_map(|effect| match effect {
            lca_protocol::CommandEffect::ShowWidget(text) => Some(text),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("\n")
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

// Verifies: gh #168 - the seeded host screen's rows arrive through the WASM
// gateway's `/frame` JSON with their ANSI SGR and alignment kept; a host with
// no live interface source answers the stable empty frame shape.
#[test]
fn the_frame_reflects_the_hosts_rendered_screen() {
    let sb = sandbox("frame");
    let handle = sb.load(MANIFEST);
    let seeded = SeededScreen::with(ScreenSnapshot {
        cols: 40,
        rows: 2,
        lines: vec![
            "\u{1b}[31mred\u{1b}[39m | ok".to_string(),
            format!("{:>40}", "aligned"),
        ],
    });
    let source: Arc<dyn std::any::Any + Send + Sync> =
        Arc::new(SharedScreen(seeded.clone() as Arc<dyn ScreenSource>));
    handle.set_screen_source(&source);
    let mount = handle.serve_http_mount("sess-frame").expect("mounted");
    let mut listener = lca_tools::serve_http::bind(
        Arc::new(lca_tools::serve_http::StaticMounts::new(vec![mount])),
        lca_tools::serve_http::SessionToken::from_known("mirror-token"),
    )
    .expect("listener binds");
    let addr = listener.bound().addr;
    let response = raw_http(addr, "sess-frame", "mirror-token", "GET", "/frame", "");
    assert!(response.starts_with("HTTP/1.1 200"), "{response}");
    let value = response_json(&response);
    assert_eq!(value["cols"], 40);
    assert_eq!(value["rows"], 2);
    assert_eq!(
        value["lines"],
        serde_json::json!(["\u{1b}[31mred\u{1b}[39m | ok", format!("{:>40}", "aligned")])
    );
    listener.stop();

    let headless = sb.load(MANIFEST);
    let mount = headless.serve_http_mount("sess-headless").expect("mounted");
    let response = mount
        .answer(
            "http://127.0.0.1:8080/sess-headless/webcontrol/",
            HttpRequest {
                method: "GET".to_string(),
                path: "/frame".to_string(),
                query: String::new(),
                headers: Vec::new(),
                body: Vec::new(),
            },
        )
        .expect("handler answers");
    assert_eq!(response.status, 200);
    let value: serde_json::Value =
        serde_json::from_slice(&response.body).expect("frame JSON parses");
    assert_eq!(
        value,
        serde_json::json!({ "cols": 0, "rows": 0, "lines": [] })
    );
}

// Verifies: gh #168 - the committed component serves the mirror page, frame
// and key endpoint through the host listener, its page has no external URL,
// and a key POST reaches the installed screen source. Without the `screen`
// grant the world still links but both calls are refused and recorded.
#[test]
fn the_wasm_webcontrol_guest_serves_through_the_host_gateway() {
    let sb = sandbox("gateway");
    let handle = sb.load(MANIFEST);
    let seeded = SeededScreen::with(ScreenSnapshot {
        cols: 80,
        rows: 1,
        lines: vec!["ready".to_string()],
    });
    let source: Arc<dyn std::any::Any + Send + Sync> =
        Arc::new(SharedScreen(seeded.clone() as Arc<dyn ScreenSource>));
    handle.set_screen_source(&source);
    let mount = handle.serve_http_mount("sess-mirror").expect("mounted");
    let mut listener = lca_tools::serve_http::bind(
        Arc::new(lca_tools::serve_http::StaticMounts::new(vec![mount])),
        lca_tools::serve_http::SessionToken::from_known("mirror-token"),
    )
    .expect("listener binds");
    let addr = listener.bound().addr;

    let page = raw_http(addr, "sess-mirror", "mirror-token", "GET", "/", "");
    assert!(page.starts_with("HTTP/1.1 200"), "{page}");
    assert!(page.contains("id=\"screen\""), "{page}");
    assert!(
        !page.contains("http://") && !page.contains("https://"),
        "page carries no external URL: {page}"
    );

    let frame = raw_http(addr, "sess-mirror", "mirror-token", "GET", "/frame", "");
    assert!(frame.starts_with("HTTP/1.1 200"), "{frame}");
    assert_eq!(response_json(&frame)["lines"], serde_json::json!(["ready"]));

    let key = raw_http(
        addr,
        "sess-mirror",
        "mirror-token",
        "POST",
        "/key",
        r#"{"data":"\u0003"}"#,
    );
    assert!(key.starts_with("HTTP/1.1 200"), "{key}");
    assert_eq!(response_json(&key), serde_json::json!({ "ok": true }));
    assert_eq!(seeded.keys(), vec!["\u{3}"]);
    assert!(
        raw_http(addr, "sess-mirror", "mirror-token", "GET", "/nope", "")
            .starts_with("HTTP/1.1 404")
    );
    listener.stop();

    let ungranted = sandbox("ungranted");
    let denied = ungranted.load(&manifest_without_section("[capabilities.screen]"));
    let seeded = SeededScreen::with(ScreenSnapshot {
        cols: 80,
        rows: 1,
        lines: vec!["must not leak".to_string()],
    });
    let source: Arc<dyn std::any::Any + Send + Sync> =
        Arc::new(SharedScreen(seeded.clone() as Arc<dyn ScreenSource>));
    denied.set_screen_source(&source);
    let mount = denied.serve_http_mount("sess-deny").expect("mounted");
    let frame = mount
        .answer(
            "http://127.0.0.1:8080/sess-deny/webcontrol/",
            HttpRequest {
                method: "GET".to_string(),
                path: "/frame".to_string(),
                query: String::new(),
                headers: Vec::new(),
                body: Vec::new(),
            },
        )
        .expect("handler answers");
    assert_eq!(frame.status, 403);
    let text = String::from_utf8_lossy(&frame.body);
    assert!(
        text.contains("screen") && !text.contains("must not leak"),
        "ungranted frame refusal names the capability without leaking: {text}"
    );
    let key = mount
        .answer(
            "http://127.0.0.1:8080/sess-deny/webcontrol/",
            HttpRequest {
                method: "POST".to_string(),
                path: "/key".to_string(),
                query: String::new(),
                headers: Vec::new(),
                body: br#"{"data":"x"}"#.to_vec(),
            },
        )
        .expect("handler answers");
    assert_eq!(key.status, 403);
    assert!(
        seeded.keys().is_empty(),
        "no key reaches an ungranted source"
    );
    assert!(denied.denial_count() >= 2, "both denials were recorded");
}

// Verifies: gh #168 - the native twin serves the same page and frame path and
// forwards keys through the same capability engine, so the two delivery modes
// cannot diverge on the HTTP contract.
#[test]
fn the_native_webcontrol_handle_serves_the_same_page_and_frame() {
    let sb = sandbox("native");
    let cap = sb.cap(webcontrol::manifest_grants());
    let seeded = SeededScreen::with(ScreenSnapshot {
        cols: 80,
        rows: 1,
        lines: vec!["native \u{1b}[32mgreen\u{1b}[39m".to_string()],
    });
    cap.set_screen_source(seeded.clone() as Arc<dyn ScreenSource>);
    let native = webcontrol::Webcontrol::new(cap);
    let mount = native
        .serve_http_mount("sess-native")
        .expect("native mounts");

    let page = mount
        .answer(
            "http://127.0.0.1:8080/sess-native/webcontrol/",
            HttpRequest {
                method: "GET".to_string(),
                path: "/".to_string(),
                query: String::new(),
                headers: Vec::new(),
                body: Vec::new(),
            },
        )
        .expect("native answers");
    assert_eq!(page.status, 200);
    let html = String::from_utf8_lossy(&page.body);
    assert!(html.contains("id=\"screen\""), "{html}");
    assert!(!html.contains("http://") && !html.contains("https://"));

    let frame = mount
        .answer(
            "http://127.0.0.1:8080/sess-native/webcontrol/",
            HttpRequest {
                method: "GET".to_string(),
                path: "/frame".to_string(),
                query: String::new(),
                headers: Vec::new(),
                body: Vec::new(),
            },
        )
        .expect("native answers");
    assert_eq!(frame.status, 200);
    let value: serde_json::Value = serde_json::from_slice(&frame.body).expect("frame JSON parses");
    assert_eq!(
        value["lines"],
        serde_json::json!(["native \u{1b}[32mgreen\u{1b}[39m"])
    );

    let key = mount
        .answer(
            "http://127.0.0.1:8080/sess-native/webcontrol/",
            HttpRequest {
                method: "POST".to_string(),
                path: "/key".to_string(),
                query: String::new(),
                headers: Vec::new(),
                body: br#"{"data":"x"}"#.to_vec(),
            },
        )
        .expect("native answers");
    assert_eq!(key.status, 200);
    assert_eq!(seeded.keys(), vec!["x"]);
}

// Verifies: gh #168 slice 2 - real host gateway round trip in WASM mode:
// settings persist in the state bag across a fresh guest load, server-side
// view-only refuses `/key`, and password auth logs in with a guest session
// cookie that survives the host gateway's cookie stripping/forwarding.
#[test]
fn the_gateway_round_trip_persists_settings_refuses_view_only_keys_and_passes_the_login_cookie() {
    let sb = sandbox("roundtrip");
    let seeded = SeededScreen::with(ScreenSnapshot {
        cols: 80,
        rows: 1,
        lines: vec!["ready".to_string()],
    });
    let handle = sb.load(MANIFEST);
    let source: Arc<dyn std::any::Any + Send + Sync> =
        Arc::new(SharedScreen(seeded.clone() as Arc<dyn ScreenSource>));
    handle.set_screen_source(&source);
    let mount = handle.serve_http_mount("sess-roundtrip").expect("mounted");
    let mut listener = lca_tools::serve_http::bind(
        Arc::new(lca_tools::serve_http::StaticMounts::new(vec![mount])),
        lca_tools::serve_http::SessionToken::from_known("mirror-token"),
    )
    .expect("listener binds");
    let addr = listener.bound().addr;

    // Settings persist through the state bag.
    let set = raw_http(
        addr,
        "sess-roundtrip",
        "mirror-token",
        "POST",
        "/settings",
        r#"{"view_only":true}"#,
    );
    assert_eq!(response_status(&set), 200, "{set}");
    let state_file = sb.roots.state_dir.join("state/webcontrol/settings");
    let state_text = std::fs::read_to_string(&state_file).expect("settings state file");
    assert!(state_text.contains("\"view_only\":true"), "{state_text}");
    let got = raw_http(
        addr,
        "sess-roundtrip",
        "mirror-token",
        "GET",
        "/settings",
        "",
    );
    assert_eq!(response_status(&got), 200, "{got}");
    assert_eq!(response_json(&got)["view_only"], true);

    // Server-side view-only refuses key injection by name.
    let key = raw_http(
        addr,
        "sess-roundtrip",
        "mirror-token",
        "POST",
        "/key",
        r#"{"data":"x"}"#,
    );
    assert_eq!(response_status(&key), 403, "{key}");
    let key_json = response_json(&key);
    assert_eq!(key_json["ok"], false);
    assert!(
        key_json["error"]
            .as_str()
            .unwrap_or("")
            .contains("view_only"),
        "{key}"
    );
    assert!(seeded.keys().is_empty(), "no key reached the screen seam");
    listener.stop();

    // A fresh guest instance reads the same persisted setting.
    let handle2 = sb.load(MANIFEST);
    let seeded2 = SeededScreen::with(ScreenSnapshot {
        cols: 80,
        rows: 1,
        lines: vec!["ready".to_string()],
    });
    let source2: Arc<dyn std::any::Any + Send + Sync> =
        Arc::new(SharedScreen(seeded2.clone() as Arc<dyn ScreenSource>));
    handle2.set_screen_source(&source2);
    let mount2 = handle2
        .serve_http_mount("sess-roundtrip2")
        .expect("mounted");
    let mut listener = lca_tools::serve_http::bind(
        Arc::new(lca_tools::serve_http::StaticMounts::new(vec![mount2])),
        lca_tools::serve_http::SessionToken::from_known("mirror-token"),
    )
    .expect("listener binds");
    let addr = listener.bound().addr;
    let reloaded = raw_http(
        addr,
        "sess-roundtrip2",
        "mirror-token",
        "GET",
        "/settings",
        "",
    );
    assert_eq!(response_status(&reloaded), 200, "{reloaded}");
    assert_eq!(response_json(&reloaded)["view_only"], true);

    // Enable auth with a password; the password stays out of state and responses.
    let password = "correct horse battery staple";
    let configure = raw_http(
        addr,
        "sess-roundtrip2",
        "mirror-token",
        "POST",
        "/settings",
        &format!(r#"{{"username":"alice","password":"{password}","auth_enabled":true}}"#),
    );
    assert_eq!(response_status(&configure), 200, "{configure}");
    assert!(!configure.contains(password));
    let state_text = std::fs::read_to_string(&state_file).expect("settings state file");
    assert!(
        !state_text.contains(password),
        "plaintext in state: {state_text}"
    );
    let creds_file = sb.roots.state_dir.join("credentials/webcontrol.json");
    let creds_text = std::fs::read_to_string(&creds_file).expect("credentials file");
    assert!(
        !creds_text.contains(password),
        "plaintext in credentials: {creds_text}"
    );
    assert!(
        creds_text.contains("sha256$"),
        "salted hash stored: {creds_text}"
    );

    // Every mirror route is gated until sign-in.
    let root = raw_http(addr, "sess-roundtrip2", "mirror-token", "GET", "/", "");
    assert_eq!(response_status(&root), 302, "{root}");
    assert_eq!(response_header(&root, "location"), Some("login"));
    for (method, path) in [("GET", "/frame"), ("GET", "/settings"), ("POST", "/key")] {
        let gated = raw_http(
            addr,
            "sess-roundtrip2",
            "mirror-token",
            method,
            path,
            if method == "POST" {
                r#"{"data":"x"}"#
            } else {
                ""
            },
        );
        assert_eq!(response_status(&gated), 401, "{method} {path}: {gated}");
    }

    let wrong = raw_http_with_headers(
        addr,
        "sess-roundtrip2",
        Some("mirror-token"),
        "POST",
        "/login",
        &[],
        r#"{"username":"alice","password":"wrong"}"#,
    );
    assert_eq!(response_status(&wrong), 401, "{wrong}");
    assert!(
        !wrong.contains("lca_webcontrol_session="),
        "failed login sets no guest cookie: {wrong}"
    );

    let login = raw_http_with_headers(
        addr,
        "sess-roundtrip2",
        Some("mirror-token"),
        "POST",
        "/login",
        &[],
        &format!(r#"{{"username":"alice","password":"{password}"}}"#),
    );
    assert_eq!(response_status(&login), 200, "{login}");
    assert!(!login.contains(password));
    let cookies = response_set_cookies(&login);
    assert!(
        cookies
            .iter()
            .any(|cookie| cookie.starts_with("lca_token=")),
        "host token cookie still set: {cookies:?}"
    );
    let guest_cookie = cookies
        .iter()
        .find(|cookie| cookie.starts_with("lca_webcontrol_session="))
        .expect("guest session cookie set")
        .clone();
    assert!(guest_cookie.contains("HttpOnly"), "{guest_cookie}");
    assert!(guest_cookie.contains("SameSite=Strict"), "{guest_cookie}");
    let guest_pair = guest_cookie
        .split(';')
        .next()
        .expect("cookie name=value")
        .to_string();
    let browser_cookie = format!("lca_token=mirror-token; {guest_pair}");

    // Browser-like request: no query token, both cookies in one header. The
    // host strips lca_token and forwards the guest cookie, so auth succeeds.
    let frame = raw_http_with_headers(
        addr,
        "sess-roundtrip2",
        None,
        "GET",
        "/frame",
        &[("cookie", &browser_cookie)],
        "",
    );
    assert_eq!(response_status(&frame), 200, "{frame}");
    assert_eq!(response_json(&frame)["lines"], serde_json::json!(["ready"]));

    let off = raw_http_with_headers(
        addr,
        "sess-roundtrip2",
        None,
        "POST",
        "/settings",
        &[("cookie", &browser_cookie)],
        r#"{"view_only":false}"#,
    );
    assert_eq!(response_status(&off), 200, "{off}");
    let key = raw_http_with_headers(
        addr,
        "sess-roundtrip2",
        None,
        "POST",
        "/key",
        &[("cookie", &browser_cookie)],
        r#"{"data":"x"}"#,
    );
    assert_eq!(response_status(&key), 200, "{key}");
    assert_eq!(seeded2.keys(), vec!["x"]);
    listener.stop();
}

// Verifies: gh #168 slice 3 - /webcontrol.settings declares the dialogs extra,
// shows the summary, toggles view-only through a scripted host select, and
// persists through the same state/credentials path the HTTP toolbar uses so a
// fresh guest's GET /settings agrees and its server-side view-only gate refuses
// key POSTs.
#[test]
fn the_webcontrol_settings_command_shows_and_toggles_view_only_through_host_dialogs() {
    let sb = sandbox("settings-toggle");
    let calls = sb.script_dialogs(vec![Some(webcontrol::command::VIEW_ONLY_ON.to_string())]);
    let handle = sb.load(MANIFEST);
    assert!(handle.worlds().contains(&World::Command));
    let spec = handle.command_specs().expect("spec").remove(0);
    assert_eq!(spec.name, "settings");
    assert_eq!(spec.hint, "");
    assert_eq!(spec.extras.get("dialogs").map(String::as_str), Some("true"));

    let text = command_text(&handle, "");
    assert!(text.contains("view-only: on"), "{text}");
    assert!(text.contains("auth: off"), "{text}");
    assert!(text.contains("username: (none)"), "{text}");
    assert!(text.contains("password: not stored"), "{text}");
    assert!(text.contains("view-only is now on"), "{text}");
    {
        let calls = calls.lock().unwrap();
        assert_eq!(calls.selects.len(), 1, "one host picker");
        assert_eq!(
            calls.selects[0].0,
            "webcontrol settings — view-only off, auth off, username (none), password not stored"
        );
        assert!(
            calls.selects[0]
                .1
                .contains(&webcontrol::command::VIEW_ONLY_ON.to_string()),
            "options: {:?}",
            calls.selects[0].1
        );
        assert!(calls.inputs.is_empty() && calls.editors.is_empty());
        assert!(calls.confirms.is_empty() && calls.questionnaires.is_empty());
    }

    let state_file = sb.roots.state_dir.join("state/webcontrol/settings");
    let state_text = std::fs::read_to_string(&state_file).expect("settings state file");
    assert!(state_text.contains("\"view_only\":true"), "{state_text}");

    let fresh = sb.load(MANIFEST);
    let seeded = SeededScreen::with(ScreenSnapshot {
        cols: 80,
        rows: 1,
        lines: vec!["ready".to_string()],
    });
    let source: Arc<dyn std::any::Any + Send + Sync> =
        Arc::new(SharedScreen(seeded.clone() as Arc<dyn ScreenSource>));
    fresh.set_screen_source(&source);
    let mount = fresh.serve_http_mount("sess-settings").expect("mounted");
    let got = mount
        .answer(
            "http://127.0.0.1:8080/sess-settings/webcontrol/",
            HttpRequest {
                method: "GET".to_string(),
                path: "/settings".to_string(),
                query: String::new(),
                headers: Vec::new(),
                body: Vec::new(),
            },
        )
        .expect("handler answers");
    assert_eq!(got.status, 200);
    let value: serde_json::Value = serde_json::from_slice(&got.body).expect("settings JSON");
    assert_eq!(value["view_only"], true, "{value}");
    let key = mount
        .answer(
            "http://127.0.0.1:8080/sess-settings/webcontrol/",
            HttpRequest {
                method: "POST".to_string(),
                path: "/key".to_string(),
                query: String::new(),
                headers: Vec::new(),
                body: br#"{"data":"x"}"#.to_vec(),
            },
        )
        .expect("handler answers");
    assert_eq!(key.status, 403);
    assert!(
        String::from_utf8_lossy(&key.body).contains("view_only"),
        "refusal names view_only"
    );
    assert!(seeded.keys().is_empty(), "no key reached the screen seam");
}

// Verifies: gh #168 slice 3 - /webcontrol.settings never asks for a password
// (scripted host dialogs see no input/editor/questionnaire/confirm), the copy
// is honest when no password is stored, and an enabled auth can be turned off
// from the local TUI while the stored password hash remains and the browser
// session token is discarded.
#[test]
fn the_webcontrol_settings_command_never_prompts_for_a_password() {
    let sb = sandbox("settings-no-password");
    let calls = sb.script_dialogs(vec![None, Some(webcontrol::command::AUTH_OFF.to_string())]);
    let handle = sb.load(MANIFEST);

    let first = command_text(&handle, "");
    assert!(first.contains("auth: off"), "{first}");
    assert!(first.contains("password: not stored"), "{first}");
    assert!(
        first.contains("no password is stored yet")
            && first.contains("web page")
            && first.contains("never asks for a password"),
        "honest no-password copy: {first}"
    );
    {
        let calls = calls.lock().unwrap();
        assert_eq!(calls.selects.len(), 1);
        assert!(
            calls.inputs.is_empty()
                && calls.editors.is_empty()
                && calls.confirms.is_empty()
                && calls.questionnaires.is_empty(),
            "only a select may be used: {calls:?}"
        );
    }

    let seeded = SeededScreen::with(ScreenSnapshot {
        cols: 80,
        rows: 1,
        lines: vec!["ready".to_string()],
    });
    let source: Arc<dyn std::any::Any + Send + Sync> =
        Arc::new(SharedScreen(seeded as Arc<dyn ScreenSource>));
    handle.set_screen_source(&source);
    let mount = handle.serve_http_mount("sess-auth").expect("mounted");
    let configured = mount
        .answer(
            "http://127.0.0.1:8080/sess-auth/webcontrol/",
            HttpRequest {
                method: "POST".to_string(),
                path: "/settings".to_string(),
                query: String::new(),
                headers: Vec::new(),
                body: br#"{"username":"alice","password":"secret","auth_enabled":true}"#.to_vec(),
            },
        )
        .expect("handler answers");
    assert_eq!(configured.status, 200);
    let login = mount
        .answer(
            "http://127.0.0.1:8080/sess-auth/webcontrol/",
            HttpRequest {
                method: "POST".to_string(),
                path: "/login".to_string(),
                query: String::new(),
                headers: Vec::new(),
                body: br#"{"username":"alice","password":"secret"}"#.to_vec(),
            },
        )
        .expect("handler answers");
    assert_eq!(login.status, 200);
    let creds_file = sb.roots.state_dir.join("credentials/webcontrol.json");
    let before = std::fs::read_to_string(&creds_file).expect("credentials file");
    assert!(before.contains("session_token"), "{before}");

    let second = command_text(&handle, "");
    assert!(second.contains("username: alice"), "{second}");
    assert!(second.contains("password: stored"), "{second}");
    assert!(second.contains("authentication is now off"), "{second}");
    assert!(second.contains("auth: off"), "{second}");
    {
        let calls = calls.lock().unwrap();
        assert_eq!(calls.selects.len(), 2);
        assert!(
            calls.selects[1]
                .0
                .contains("auth on, username alice, password stored"),
            "picker title shows the pre-change summary: {}",
            calls.selects[1].0
        );
        assert!(
            calls.selects[1]
                .1
                .contains(&webcontrol::command::AUTH_OFF.to_string()),
            "second picker offers auth off: {:?}",
            calls.selects[1].1
        );
        assert!(
            calls.inputs.is_empty()
                && calls.editors.is_empty()
                && calls.confirms.is_empty()
                && calls.questionnaires.is_empty(),
            "only a select may be used: {calls:?}"
        );
    }

    let state_file = sb.roots.state_dir.join("state/webcontrol/settings");
    let state_text = std::fs::read_to_string(&state_file).expect("settings state file");
    assert!(
        state_text.contains("\"auth_enabled\":false"),
        "{state_text}"
    );
    let after = std::fs::read_to_string(&creds_file).expect("credentials file");
    assert!(
        !after.contains("session_token"),
        "session token gone: {after}"
    );
    assert!(
        after.contains("password_hash"),
        "password hash stays: {after}"
    );
}
