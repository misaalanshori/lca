//! Gh #664 / #665 regression guards: the serve-http listener is a live state
//! and its mounts follow every open tab session.
//!
//! These are the library-level guards (the real-pane receipts live in
//! `crates/lca-cli/tests/e2e_664_665_serve_http.rs`): a real loopback listener
//! and HTTP requests for the rows that need the wire, and the live mount table
//! for the rows that need only membership.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::collections::BTreeSet;
use std::io::{Read as _, Write as _};
use std::net::{IpAddr, Ipv4Addr, SocketAddr, TcpListener, TcpStream};
use std::sync::{Arc, Mutex};

use lca_cli::session_http::{LiveMounts, SessionHttp, Unavailable, start_for_session};
use lca_protocol::CapabilityError;
use lca_protocol::http::{HttpRequest, HttpResponse, ServeHttpNamespace};
use lca_tools::serve_http::{self, MountSource};

struct ServingHandle {
    name: String,
}

impl ServingHandle {
    fn new(name: &str) -> Arc<ServingHandle> {
        Arc::new(ServingHandle {
            name: name.to_string(),
        })
    }
}

impl lca_ext_abi::ExtensionDispatch for ServingHandle {
    fn name(&self) -> &str {
        &self.name
    }
    fn delivery(&self) -> lca_ext_abi::DeliveryMode {
        lca_ext_abi::DeliveryMode::Native
    }
    fn worlds(&self) -> Vec<lca_ext_abi::World> {
        vec![lca_ext_abi::World::Tool]
    }
    fn tool_specs(&self) -> Result<Vec<lca_protocol::ToolSpec>, lca_protocol::DispatchError> {
        Ok(Vec::new())
    }
    fn execute_tool<'a>(
        &'a self,
        _call: &'a lca_protocol::ToolCall,
    ) -> lca_ext_abi::DispatchFuture<
        'a,
        Result<lca_protocol::ToolResult, lca_protocol::DispatchError>,
    > {
        Box::pin(std::future::ready(Err(
            lca_protocol::DispatchError::MissingWorld {
                extension: self.name.clone(),
                world: "tool",
            },
        )))
    }
    fn command_specs(&self) -> Result<Vec<lca_protocol::CommandSpec>, lca_protocol::DispatchError> {
        Ok(Vec::new())
    }
    fn invoke_command(
        &self,
        _name: &str,
        _argument: &str,
    ) -> Result<Vec<lca_protocol::CommandEffect>, lca_protocol::DispatchError> {
        Ok(vec![lca_protocol::CommandEffect::None])
    }
    fn serve_http_mount(&self, session: &str) -> Option<Arc<dyn ServeHttpNamespace>> {
        Some(Arc::new(Served {
            extension: self.name.clone(),
            session: session.to_string(),
        }))
    }
}

struct Served {
    extension: String,
    session: String,
}

impl ServeHttpNamespace for Served {
    fn extension(&self) -> &str {
        &self.extension
    }
    fn session(&self) -> &str {
        &self.session
    }
    fn answer(
        &self,
        _base_url: &str,
        request: HttpRequest,
    ) -> Result<HttpResponse, CapabilityError> {
        Ok(HttpResponse::text(
            200,
            format!("{}:{}:{}", self.session, self.extension, request.path),
        ))
    }
    fn record_refusal(&self, _parameter: &str, _reason: &str) {}
}

struct MutableTable(Mutex<Vec<Arc<dyn ServeHttpNamespace>>>);

impl MutableTable {
    fn new() -> Arc<MutableTable> {
        Arc::new(MutableTable(Mutex::new(Vec::new())))
    }
    fn add(&self, session: &str, extension: &str) {
        self.0
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .push(Arc::new(Served {
                extension: extension.to_string(),
                session: session.to_string(),
            }));
    }
}

impl MountSource for MutableTable {
    fn mounts(&self) -> Vec<Arc<dyn ServeHttpNamespace>> {
        self.0.lock().unwrap_or_else(|p| p.into_inner()).clone()
    }
}

fn get(addr: SocketAddr, path: &str, token: &str) -> (u16, String) {
    let mut stream = TcpStream::connect(addr).expect("connect");
    stream
        .set_read_timeout(Some(std::time::Duration::from_secs(10)))
        .expect("timeout");
    let request = format!(
        "GET {path}?token={token} HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nConnection: close\r\n\r\n",
        addr.port()
    );
    stream.write_all(request.as_bytes()).expect("write");
    stream.flush().expect("flush");
    let mut response = String::new();
    stream.read_to_string(&mut response).expect("read");
    let (head, body) = response.split_once("\r\n\r\n").unwrap_or((&response, ""));
    let status = head
        .split_whitespace()
        .nth(1)
        .and_then(|code| code.parse::<u16>().ok())
        .unwrap_or(0);
    (status, body.to_string())
}

fn registry_with(handles: &[(&str, bool)]) -> Arc<Mutex<Arc<lca_core::ExtensionRegistry>>> {
    let mut registry = lca_core::ExtensionRegistry::new();
    for (name, enabled) in handles {
        registry.register(ServingHandle::new(name) as Arc<dyn lca_ext_abi::ExtensionDispatch>);
        if !*enabled {
            registry.set_enabled(name, false);
        }
    }
    Arc::new(Mutex::new(Arc::new(registry)))
}

fn open_set(ids: &[&str]) -> Arc<Mutex<BTreeSet<String>>> {
    Arc::new(Mutex::new(
        ids.iter()
            .map(|id| (*id).to_string())
            .collect::<BTreeSet<_>>(),
    ))
}

/// Retry a listener start briefly if a sibling test process is mid-bind.
fn start_retry(
    registry: Arc<Mutex<Arc<lca_core::ExtensionRegistry>>>,
    sessions: Arc<Mutex<BTreeSet<String>>>,
) -> SessionHttp {
    for attempt in 0..40 {
        let http = start_for_session(Arc::clone(&registry), Arc::clone(&sessions));
        if http.listener().is_some() || attempt == 39 {
            return http;
        }
        std::thread::sleep(std::time::Duration::from_millis(25));
    }
    unreachable!()
}

// Verifies: gh #665 - with two open tabs, switching the visible one keeps both
// sessions' namespaces mounted; tab membership (not a single current cell) is
// what the live mount source follows.
#[test]
fn a_mirror_route_for_an_open_tab_survives_a_tab_switch_and_shows_the_visible_screen() {
    let registry = registry_with(&[("webcontrol", true)]);
    let sessions = open_set(&["tab-a", "tab-b"]);
    let live = LiveMounts {
        registry: Arc::clone(&registry),
        sessions: Arc::clone(&sessions),
    };
    let mounted: Vec<(String, String)> = live
        .mounts()
        .iter()
        .map(|mount| (mount.session().to_string(), mount.extension().to_string()))
        .collect();
    assert_eq!(
        mounted,
        vec![
            ("tab-a".to_string(), "webcontrol".to_string()),
            ("tab-b".to_string(), "webcontrol".to_string()),
        ],
        "both open tab sessions are mounted"
    );
    // A tab switch only changes which tab is visible; membership is unchanged.
    let http = start_retry(Arc::clone(&registry), Arc::clone(&sessions));
    let listener = http.listener().expect("listener starts");
    let addr = listener.bound().addr;
    let token = listener.token().expose().to_string();
    assert_eq!(get(addr, "/tab-a/webcontrol/frame", &token).0, 200);
    assert_eq!(get(addr, "/tab-b/webcontrol/frame", &token).0, 200);
}

// Verifies: gh #665 - closing a tab removes only its namespace; another open
// tab's route keeps answering 200.
#[test]
fn a_closed_tabs_namespace_returns_404_and_an_open_tabs_keeps_working() {
    let registry = registry_with(&[("webcontrol", true)]);
    let sessions = open_set(&["tab-a", "tab-b"]);
    let http = start_retry(Arc::clone(&registry), Arc::clone(&sessions));
    let listener = http.listener().expect("listener starts");
    let addr = listener.bound().addr;
    let token = listener.token().expose().to_string();
    assert_eq!(get(addr, "/tab-a/webcontrol/", &token).0, 200);
    assert_eq!(get(addr, "/tab-b/webcontrol/", &token).0, 200);
    assert_eq!(
        get(addr, "/never-opened/webcontrol/", &token).0,
        404,
        "a session id no tab opened is not routable"
    );

    sessions
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .remove("tab-b");
    assert_eq!(
        get(addr, "/tab-b/webcontrol/", &token).0,
        404,
        "the closed tab's namespace is retired on the next request"
    );
    assert_eq!(
        get(addr, "/tab-a/webcontrol/", &token).0,
        200,
        "the remaining open tab keeps serving"
    );
}

// Verifies: gh #665 / gh #664 - disabling a serve-http extension drops every
// route on the live table and re-enabling restores them without a new listener
// or token.
#[test]
fn disabling_a_serve_http_extension_404s_every_route_and_reenabling_restores_them() {
    let registry = registry_with(&[("webcontrol", true)]);
    let sessions = open_set(&["tab-a"]);
    let http = start_retry(Arc::clone(&registry), Arc::clone(&sessions));
    let listener = http.listener().expect("listener starts");
    let addr = listener.bound().addr;
    let token = listener.token().expose().to_string();
    assert_eq!(get(addr, "/tab-a/webcontrol/", &token).0, 200);

    registry
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .set_enabled("webcontrol", false);
    assert_eq!(get(addr, "/tab-a/webcontrol/", &token).0, 404);
    assert_eq!(http.listener().expect("still bound").bound().addr, addr);

    registry
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .set_enabled("webcontrol", true);
    assert_eq!(get(addr, "/tab-a/webcontrol/", &token).0, 200);
    assert_eq!(
        http.listener().expect("same listener").token().expose(),
        token
    );
}

// Verifies: gh #664 - enabling a second serve-http extension joins the running
// listener on the same port/token instead of binding another port.
#[test]
fn a_second_serve_http_extension_joins_the_running_listener_without_a_second_port() {
    let registry = registry_with(&[("webkanban", true), ("webcontrol", false)]);
    let sessions = open_set(&["tab-a"]);
    let mut http = start_retry(Arc::clone(&registry), Arc::clone(&sessions));
    let listener = http.listener().expect("listener starts");
    let addr = listener.bound().addr;
    let token = listener.token().expose().to_string();
    assert_eq!(get(addr, "/tab-a/webkanban/", &token).0, 200);
    assert_eq!(get(addr, "/tab-a/webcontrol/", &token).0, 404);

    registry
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .set_enabled("webcontrol", true);
    assert!(
        http.reconcile().is_none(),
        "the running listener stays silent (same port/token)"
    );
    assert_eq!(get(addr, "/tab-a/webcontrol/", &token).0, 200);
    assert_eq!(get(addr, "/tab-a/webkanban/", &token).0, 200);
    assert_eq!(http.listener().expect("still one").bound().addr, addr);
}

// Verifies: gh #664 - a mid-session bind failure degrades with unavailability
// and no stale URL, and the session can start the listener later.
#[test]
fn a_bind_failure_mid_session_names_unavailability_and_prints_no_stale_url() {
    let mut observed = None;
    for _ in 0..20 {
        // Occupy every port not already held by a sibling test process; either
        // way the whole range is blocked at the moment of the reconcile.
        let mut squatters = Vec::new();
        for offset in 0..serve_http::PORT_ATTEMPTS {
            let port = serve_http::DEFAULT_PORT + offset;
            let addr = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), port);
            if let Ok(listener) = TcpListener::bind(addr) {
                squatters.push(listener);
            }
        }
        let source = MutableTable::new();
        let mut http = SessionHttp::start(source.clone());
        assert!(http.listener().is_none());
        assert_eq!(http.unavailable(), Some(&Unavailable::NothingToServe));
        source.add("tab-a", "webcontrol");
        let notice = http.reconcile();
        match notice {
            Some(notice) => {
                assert!(
                    notice.contains("Web interface unavailable")
                        && notice.contains("no free loopback port"),
                    "{notice}"
                );
                assert!(
                    !notice.contains("Web interface on http://") && !notice.contains("?token="),
                    "no stale URL is printed: {notice}"
                );
                assert!(http.listener().is_none());
                assert!(http.reconcile().is_none(), "same failure reports once");
                drop(squatters);
                let recovered = http
                    .reconcile()
                    .expect("a freed port starts and says the URL");
                assert!(recovered.contains("http://127.0.0.1:"), "{recovered}");
                assert!(http.listener().is_some());
                observed = Some(());
                break;
            }
            None => {
                // A sibling test released a port between our scan and the bind;
                // drop our listener and retry the whole scenario.
                drop(squatters);
                drop(http);
                std::thread::sleep(std::time::Duration::from_millis(20));
            }
        }
    }
    assert!(
        observed.is_some(),
        "never observed a fully occupied port range"
    );
}
