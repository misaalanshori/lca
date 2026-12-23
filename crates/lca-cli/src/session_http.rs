//! The session's inbound HTTP listener (gh #363, ADR-0049): one per process,
//! started when a session owns the port and stopped when it ends.
//!
//! `lca-tools` owns the listener itself — the binding, the token, the routing,
//! the `Host` check. This module is the *lifecycle*: which extensions are
//! mounted, under which session id, and the degradation the brief requires when
//! no port is free.
//!
//! Three decisions live here rather than in the listener:
//!
//! - **One listener per process, shared by every granted extension.** A second
//!   listener would be a second port to tell the user about and a second accept
//!   loop for no gain, because path routing already separates extensions.
//! - **No free port degrades, never crashes.** A web UI is a convenience; the
//!   agent must not fail to start because a port collision happened. The
//!   capability reports unavailable and the session continues.
//! - **The token is shown, not logged.** `SessionHttp::notice` is the one
//!   renderer, and it is what the interface displays; nothing here writes the
//!   token to a file, a session record, or a diagnostic stream.

use std::collections::BTreeSet;
use std::sync::{Arc, Mutex};

use lca_protocol::http::ServeHttpNamespace;
use lca_tools::serve_http::{self, Listener, MountSource, SessionToken};

/// Collect the mounts from a registry's handles and start the session's
/// listener (gh #363, ADR-0049).
///
/// Lives here rather than inline in `tui/mod.rs` because that file is at the
/// 1,200-line ceiling and because this is the whole lifecycle in one place: the
/// caller gets a started-or-degraded listener plus the notice to show, and
/// nothing else has to know how the two are related.
#[must_use]
pub fn start_for_session(
    registry: Arc<Mutex<Arc<lca_core::ExtensionRegistry>>>,
    open_sessions: Arc<Mutex<BTreeSet<String>>>,
) -> SessionHttp {
    SessionHttp::start(Arc::new(LiveMounts {
        registry,
        sessions: open_sessions,
    }))
}

/// The mounts one registry offers one session: every enabled handle that
/// declared `serve-http`.
#[must_use]
pub fn mounts_for(
    registry: &lca_core::ExtensionRegistry,
    session: &str,
) -> Vec<Arc<dyn ServeHttpNamespace>> {
    registry
        .handles()
        .iter()
        .filter_map(|handle| handle.serve_http_mount(session))
        .collect()
}

/// The listener's **live** mount table (gh #626, gh #665).
///
/// The listener asks this on every request, so the table is never a snapshot:
/// `/reload` swaps the registry behind the same lock, `/ext` enable/disable
/// flips `handles()`' own filter, and the open-session set follows the tab
/// list - all visible on the next request, with no refresh call anyone could
/// forget to make. Every open tab's session id is mounted, so switching tabs
/// changes which screen is visible without revoking another tab's mirror URL.
/// A disabled extension or a closed tab is therefore **absent**, and its route
/// answers `404` rather than serving from a stale mount (which is what a
/// revoked capability reachable over HTTP looked like).
pub struct LiveMounts {
    /// The interface's registry cell: `/reload` replaces its contents.
    pub registry: Arc<Mutex<Arc<lca_core::ExtensionRegistry>>>,
    /// The session ids open in tabs right now (gh #665): Chat keeps this in
    /// step with its tab list.
    pub sessions: Arc<Mutex<BTreeSet<String>>>,
}

impl MountSource for LiveMounts {
    fn mounts(&self) -> Vec<Arc<dyn ServeHttpNamespace>> {
        let registry = crate::lock(&self.registry).clone();
        let sessions = crate::lock(&self.sessions).clone();
        sessions
            .iter()
            .flat_map(|session| mounts_for(&registry, session))
            .collect()
    }
}

/// Why the listener is not running, when it is not.
///
/// Both variants are *degradations*: the session runs either way, and the
/// difference is what the interface should say so a user who expected a web
/// view knows why there isn't one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Unavailable {
    /// No extension declared `serve-http`, so no listener was started at all.
    /// This is the normal case and deserves no message.
    NothingToServe,
    /// Every port in the fallback range was taken, or the bind failed.
    NoPort(String),
    /// The platform had no random source for a token. A predictable token
    /// would be worse than no listener, so this degrades rather than falls
    /// back to a counter.
    NoToken(String),
}

/// The running listener and the notice that tells the user how to reach it.
pub struct SessionHttp {
    listener: Option<Listener>,
    unavailable: Option<Unavailable>,
}

impl std::fmt::Debug for SessionHttp {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // Deliberately not `derive`: `Listener`'s own `Debug` redacts the
        // token, and a derived one here would be a second place to get wrong.
        f.debug_struct("SessionHttp")
            .field("running", &self.listener.is_some())
            .field("unavailable", &self.unavailable)
            .finish()
    }
}

impl SessionHttp {
    /// Start the session's listener, mounting every extension that declared
    /// `serve-http`.
    ///
    /// Never returns an error: a listener that cannot start is a capability
    /// that reports unavailable (ADR-0049's decision 5). A caller that wants
    /// the reason reads [`SessionHttp::unavailable`].
    /// The session id is carried by each mount (`WasmExtension::serve_http_mount`
    /// builds it), so it is not a parameter here: a listener that could disagree
    /// with its mounts about the session would route to a namespace that does
    /// not exist.
    #[must_use]
    pub fn start(source: Arc<dyn MountSource>) -> SessionHttp {
        // The one decision taken from the source's *current* answer: a session
        // with nothing mounted binds no port at all. Everything after this is
        // read live, so the listener never serves a stale table (gh #626).
        if source.mounts().is_empty() {
            return SessionHttp {
                listener: None,
                unavailable: Some(Unavailable::NothingToServe),
            };
        }
        let token = match SessionToken::generate() {
            Ok(token) => token,
            Err(err) => {
                return SessionHttp {
                    listener: None,
                    unavailable: Some(Unavailable::NoToken(err.to_string())),
                };
            }
        };
        match serve_http::bind(source, token) {
            Ok(listener) => SessionHttp {
                listener: Some(listener),
                unavailable: None,
            },
            Err(err) => SessionHttp {
                listener: None,
                unavailable: Some(Unavailable::NoPort(err.to_string())),
            },
        }
    }

    /// Start with nothing mounted, which is how a session with no `serve-http`
    /// extension begins: the same value [`SessionHttp::start`] returns for an
    /// empty mount list.
    #[must_use]
    pub fn inert() -> SessionHttp {
        SessionHttp::start(Arc::new(serve_http::StaticMounts::new(Vec::new())))
    }

    /// The listener, when it is running.
    #[must_use]
    pub fn listener(&self) -> Option<&Listener> {
        self.listener.as_ref()
    }

    /// Why it is not running, when it is not.
    #[must_use]
    pub fn unavailable(&self) -> Option<&Unavailable> {
        self.unavailable.as_ref()
    }

    /// The line the interface shows at session start, or `None` when there is
    /// nothing to say.
    ///
    /// `NothingToServe` is silent on purpose: a session with no web-serving
    /// extension is the normal case, and a notice about a capability nobody
    /// asked for is noise. The other two are degradations a user would
    /// otherwise be unable to explain.
    ///
    /// The URL carries the token because a browser navigation cannot set an
    /// `Authorization` header. This is the only place the token is rendered.
    #[must_use]
    pub fn notice(&self) -> Option<String> {
        match (&self.listener, &self.unavailable) {
            (Some(listener), _) => Some(format!(
                "Web interface on {} - any program on this machine can reach it",
                listener.browser_url()
            )),
            (None, Some(Unavailable::NoPort(reason))) => Some(format!(
                "Web interface unavailable: {reason} (the session continues)"
            )),
            (None, Some(Unavailable::NoToken(reason))) => Some(format!(
                "Web interface unavailable: {reason} (the session continues)"
            )),
            (None, Some(Unavailable::NothingToServe)) | (None, None) => None,
        }
    }

    /// Stop the listener. Idempotent, and also runs on drop, so a session
    /// that exits leaves no bound port.
    pub fn stop(&mut self) {
        if let Some(listener) = self.listener.as_mut() {
            listener.stop();
        }
        self.listener = None;
    }
}

impl Drop for SessionHttp {
    fn drop(&mut self) {
        self.stop();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use lca_protocol::CapabilityError;
    use lca_protocol::http::{HttpRequest, HttpResponse};

    /// A fixed-list listener, the shape the rows below need.
    fn start_static(mounts: Vec<Arc<dyn ServeHttpNamespace>>) -> SessionHttp {
        SessionHttp::start(Arc::new(serve_http::StaticMounts::new(mounts)))
    }

    struct Echo;
    impl ServeHttpNamespace for Echo {
        fn extension(&self) -> &str {
            "echo"
        }
        fn session(&self) -> &str {
            "s"
        }
        fn answer(
            &self,
            _base_url: &str,
            _request: HttpRequest,
        ) -> Result<HttpResponse, CapabilityError> {
            Ok(HttpResponse::text(200, "ok"))
        }
        fn record_refusal(&self, _parameter: &str, _reason: &str) {}
    }

    #[test]
    fn a_session_with_no_serving_extension_says_nothing_and_binds_nothing() {
        // The normal case: no notice, no listener, no port. A message here
        // would be a notice about a capability nobody asked for.
        let http = SessionHttp::inert();
        assert!(http.listener().is_none());
        assert_eq!(http.unavailable(), Some(&Unavailable::NothingToServe));
        assert!(http.notice().is_none());
    }

    #[test]
    fn a_started_listener_renders_one_notice_naming_the_token_and_the_port() {
        let http = start_static(vec![Arc::new(Echo) as Arc<dyn ServeHttpNamespace>]);
        let listener = http.listener().expect("the listener started");
        let notice = http.notice().expect("a running listener has a notice");
        assert!(notice.contains("127.0.0.1"), "got {notice}");
        assert!(
            notice.contains(listener.token().expose()),
            "the notice must carry the token a browser needs: {notice}"
        );
        // And the honesty the brief asks for: "on this machine" is not
        // "private to LCA".
        assert!(
            notice.contains("any program on this machine"),
            "got {notice}"
        );
    }

    #[test]
    fn the_notice_never_leaks_into_a_debug_rendering() {
        let http = start_static(vec![Arc::new(Echo) as Arc<dyn ServeHttpNamespace>]);
        let token = http
            .listener()
            .expect("started")
            .token()
            .expose()
            .to_string();
        let rendered = format!("{http:?}");
        assert!(
            !rendered.contains(&token),
            "debug leaked the token: {rendered}"
        );
    }

    #[test]
    fn stopping_is_idempotent_and_frees_the_port() {
        let mut http = start_static(vec![Arc::new(Echo) as Arc<dyn ServeHttpNamespace>]);
        let port = http.listener().expect("started").bound().addr.port();
        http.stop();
        http.stop();
        assert!(http.listener().is_none());
        let addr = std::net::SocketAddr::from(([127, 0, 0, 1], port));
        let mut rebound = None;
        for _ in 0..50 {
            if let Ok(listener) = std::net::TcpListener::bind(addr) {
                rebound = Some(listener);
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        assert!(rebound.is_some(), "port {port} stayed bound after stop");
    }
}
#[cfg(test)]
mod live_mount_rows {
    use super::*;
    use lca_protocol::CapabilityError;
    use lca_protocol::http::{HttpRequest, HttpResponse};

    // -----------------------------------------------------------------------
    // Gh #626: the mount table is read **live**, so a session switch and an
    // extension toggle land on the next request with no restart and no refresh
    // hook to forget. `LiveMounts` is the production source; the rows drive it
    // against the real listener over a real socket.
    // -----------------------------------------------------------------------

    /// A handle that mounts a namespace, without a WASM runtime.
    ///
    /// In production only a WASM handle implements `serve_http_mount` (the
    /// native traits' default is `None`), so a row that needed a real mount
    /// would need Wasmtime and a fixture. What is under test here is the
    /// *table*, not the guest call: the mount it builds records the session it
    /// was built for, which is exactly what the rows read back.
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

        fn command_specs(
            &self,
        ) -> Result<Vec<lca_protocol::CommandSpec>, lca_protocol::DispatchError> {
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

    /// The namespace a [`ServingHandle`] mounts: it answers with its own
    /// identity, so a row can assert *which* session's mount answered.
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

    /// One GET, the shape a browser sends; returns `(status, body)`.
    fn get(addr: std::net::SocketAddr, path: &str, token: &str) -> (u16, String) {
        use std::io::{Read as _, Write as _};
        let mut stream = std::net::TcpStream::connect(addr).expect("connect");
        stream
            .set_read_timeout(Some(std::time::Duration::from_secs(10)))
            .expect("timeout");
        let request = format!(
            "GET {path} HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nConnection: close\r\n\r\n",
            addr.port()
        );
        // The token rides the query, the way the notice's URL carries it.
        let request = if path.contains('?') {
            request
        } else {
            request.replacen(path, &format!("{path}?token={token}"), 1)
        };
        stream.write_all(request.as_bytes()).expect("write");
        stream.flush().expect("flush");
        let mut response = String::new();
        stream.read_to_string(&mut response).expect("read");
        let status = response
            .split_whitespace()
            .nth(1)
            .and_then(|code| code.parse::<u16>().ok())
            .unwrap_or(0);
        let body = response
            .split_once("\r\n\r\n")
            .map(|(_, body)| body.to_string())
            .unwrap_or_default();
        (status, body)
    }

    /// The interface's two cells, as the listener holds them.
    type RegistryCell = Arc<Mutex<Arc<lca_core::ExtensionRegistry>>>;
    type OpenSessions = Arc<Mutex<BTreeSet<String>>>;

    /// A registry cell, an open-session set holding the new session's id, and
    /// the id - the two cells the interface hands the listener.
    fn cells(handle: Arc<ServingHandle>) -> (RegistryCell, OpenSessions, String) {
        let root = lca_testkit::scratch_path("lca-626-http");
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).expect("mkdir");
        let mut registry = lca_core::ExtensionRegistry::new();
        registry.register(handle as Arc<dyn lca_ext_abi::ExtensionDispatch>);
        let store = lca_session::SessionStore::new(root.clone());
        let session = store.new_pending(&root, "gh-626");
        let id = session.id().to_string();
        let mut open = BTreeSet::new();
        open.insert(id.clone());
        (
            Arc::new(Mutex::new(Arc::new(registry))),
            Arc::new(Mutex::new(open)),
            id,
        )
    }

    // Verifies: gh #626 defect 4 - **a disabled extension's route is not
    // served.** The shipped listener mounted a snapshot taken at startup, so
    // `/ext` disable left the route answering from the old mount: a revoked
    // capability still reachable over HTTP. The source is read per request now,
    // so the route 404s the moment the handle is disabled - and comes back when
    // it is enabled again, which is the control that stops this row passing on a
    // mount that never worked.
    #[test]
    fn a_disabled_extension_route_is_not_served() {
        let handle = ServingHandle::new("probe");
        let (registry, open, session_id) = cells(handle);
        let http = start_for_session(Arc::clone(&registry), open);
        let listener = http.listener().expect("the listener mounted one handle");
        let addr = listener.bound().addr;
        let token = listener.token().expose().to_string();
        let path = format!("/{session_id}/probe/x");

        let (status, body) = get(addr, &path, &token);
        assert_eq!(status, 200, "the enabled extension serves: {body}");
        assert!(
            body.starts_with(&session_id),
            "the mount answered for this session: {body}"
        );

        crate::lock(&registry).set_enabled("probe", false);
        let (status, body) = get(addr, &path, &token);
        assert_eq!(
            status, 404,
            "a disabled extension's route is gone, not served: {body}"
        );

        crate::lock(&registry).set_enabled("probe", true);
        let (status, _) = get(addr, &path, &token);
        assert_eq!(status, 200, "and enabling it again restores the route");
    }

    // Verifies: gh #665 - **every open tab's route is served, and closing one
    // retires only that namespace.** The shipped source mounted only the single
    // current-session cell, so switching tabs 404ed the other tab's open mirror.
    // The open-session set now feeds `mounts_for` per id, so adding a tab serves
    // its mount immediately and closing it is the removal that answers 404.
    #[test]
    fn an_open_tabs_route_is_served_without_a_restart_and_closing_retires_it() {
        let handle = ServingHandle::new("probe");
        let (registry, open, first) = cells(handle);
        let store = lca_session::SessionStore::new(lca_testkit::scratch_path("lca-626-http"));
        let http = start_for_session(Arc::clone(&registry), Arc::clone(&open));
        let listener = http.listener().expect("the listener mounted one handle");
        let addr = listener.bound().addr;
        let token = listener.token().expose().to_string();

        let (status, body) = get(addr, &format!("/{first}/probe/"), &token);
        assert_eq!(status, 200, "the first session's route works: {body}");

        let next = store.new_pending(&lca_testkit::scratch_path("lca-626-http"), "second");
        let second = next.id().to_string();
        assert_ne!(first, second);
        crate::lock(&open).insert(second.clone());

        let (status, body) = get(addr, &format!("/{second}/probe/"), &token);
        assert_eq!(
            status, 200,
            "the new tab's route is served with no restart: {body}"
        );
        assert!(
            body.starts_with(&second),
            "and it is the new session's mount: {body}"
        );
        let (status, _) = get(addr, &format!("/{first}/probe/"), &token);
        assert_eq!(status, 200, "and the first tab stays mounted while open");

        crate::lock(&open).remove(&first);
        let (status, _) = get(addr, &format!("/{first}/probe/"), &token);
        assert_eq!(
            status, 404,
            "the closed tab's session is no longer served (a closed tab must not reach it)"
        );
        let (status, _) = get(addr, &format!("/{second}/probe/"), &token);
        assert_eq!(status, 200, "the open tab keeps serving");
    }
}
