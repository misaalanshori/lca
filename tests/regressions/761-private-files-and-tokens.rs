//! Gh #761: private files are owner-only from creation, sessions are private,
//! the wire log masks form bodies and half JSON, the gateway token never
//! reaches a guest, and the MCP sign-in state is not the PKCE verifier.
//!
//! Verifies: gh #761.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code.

use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::sync::{Arc, Mutex};

#[cfg(unix)]
use lca_protocol::{FORMAT_VERSION, Record};
use lca_tools::serve_http::{
    self, HttpResponse, IncomingRequest, ServeHttpNamespace, SessionToken, StaticMounts,
};

fn scratch(name: &str) -> std::path::PathBuf {
    let root = lca_testkit::scratch_path(name);
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).unwrap();
    root
}

#[test]
#[cfg(unix)]
fn a_credential_file_is_private_before_it_holds_a_byte() {
    use std::os::unix::fs::PermissionsExt;
    let root = scratch("reg761-cred-birth");
    let path = root.join("cred.json");
    let mut file = lca_permissions::create_private(&path).expect("create private");
    let meta = std::fs::metadata(&path).expect("stat");
    assert_eq!(meta.len(), 0, "no byte has been written yet");
    assert_eq!(
        meta.permissions().mode() & 0o777,
        0o600,
        "owner-only from the moment it exists"
    );
    file.write_all(b"{}").expect("write");
}

#[test]
fn a_failed_credential_save_leaves_no_copy() {
    let root = scratch("reg761-failed-save");
    let target = root.join("cred.json");
    std::fs::create_dir_all(&target).unwrap();
    std::fs::write(target.join("inside"), b"x").unwrap();
    let err = lca_permissions::replace_private(&target, b"secret").expect_err("rename fails");
    assert!(!err.to_string().is_empty());
    let leftovers: Vec<String> = std::fs::read_dir(&root)
        .unwrap()
        .filter_map(|entry| entry.ok())
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .filter(|name| name.contains(".tmp"))
        .collect();
    assert!(leftovers.is_empty(), "no temp copy survives: {leftovers:?}");
}

#[cfg(unix)]
fn user_record(id: &str) -> Record {
    Record::User {
        v: FORMAT_VERSION,
        ts: lca_session::now_ms(),
        id: id.to_string(),
        parent: None,
        content: "hi".into(),
        attachments: Vec::new(),
        queue: None,
    }
}

#[test]
#[cfg(unix)]
fn a_new_session_is_readable_by_its_owner_only() {
    use std::os::unix::fs::PermissionsExt;
    let root = scratch("reg761-session-modes");
    let project = root.join("project");
    std::fs::create_dir_all(&project).unwrap();
    let data = root.join("data");
    let store = lca_session::SessionStore::new(data);
    let session = store.create_session(&project, "t").expect("create");
    // Gh #741: a listing (not creation) writes index.json, for an outside reader.
    let _ = store.list_sessions(&project).expect("listing writes index");
    let project_key = session.dir().parent().expect("project key");
    for (label, path, expected) in [
        ("session log", session.log_path(), 0o600),
        ("meta.json", session.meta_path(), 0o600),
        ("index.json", project_key.join("index.json"), 0o600),
        ("sessions dir", store.sessions_dir(), 0o700),
        ("project dir", project_key.to_path_buf(), 0o700),
        ("session dir", session.dir().to_path_buf(), 0o700),
    ] {
        let mode = std::fs::metadata(&path).expect(label).permissions().mode() & 0o777;
        assert_eq!(mode, expected, "{label} at {}", path.display());
    }
}

#[test]
#[cfg(unix)]
fn resuming_a_readable_session_tightens_it() {
    use std::os::unix::fs::PermissionsExt;
    let root = scratch("reg761-session-resume");
    let project = root.join("project");
    std::fs::create_dir_all(&project).unwrap();
    let data = root.join("data");
    let store = lca_session::SessionStore::new(data.clone());
    let session = store.create_session(&project, "t").expect("create");
    store.append(&session, user_record("u1")).expect("append");
    std::fs::set_permissions(session.log_path(), std::fs::Permissions::from_mode(0o644))
        .expect("chmod log");
    std::fs::set_permissions(session.dir(), std::fs::Permissions::from_mode(0o755))
        .expect("chmod folder");

    let reopened = lca_session::SessionStore::new(data);
    let handle = reopened
        .session(&project, session.id())
        .expect("reopen session");
    reopened
        .append(&handle, user_record("u2"))
        .expect("append after resume");
    let log_mode = std::fs::metadata(handle.log_path())
        .unwrap()
        .permissions()
        .mode()
        & 0o777;
    let dir_mode = std::fs::metadata(handle.dir())
        .unwrap()
        .permissions()
        .mode()
        & 0o777;
    assert_eq!(log_mode, 0o600, "the existing log is tightened on resume");
    assert_eq!(dir_mode, 0o700, "the session folder is tightened too");
}

#[test]
fn a_form_encoded_refresh_is_masked_in_the_wire_log() {
    let body = b"grant_type=refresh_token&refresh_token=FAKE-REFRESH-TOKEN-VALUE&code_verifier=FAKE-VERIFIER-VALUE";
    let out = lca_debug::redact::wire_body(Some("application/x-www-form-urlencoded"), body, true);
    assert!(
        !out.contains("FAKE-REFRESH-TOKEN-VALUE"),
        "refresh token masked: {out}"
    );
    assert!(
        !out.contains("FAKE-VERIFIER-VALUE"),
        "verifier masked: {out}"
    );
    assert!(
        out.contains("grant_type=refresh_token"),
        "non-sensitive fields stay: {out}"
    );
}

#[test]
fn half_a_json_reply_logs_only_its_length() {
    let half = br#"{"access_token":"FAKE-ACCESS-TOKEN-VALUE","tok"#;
    let out = lca_debug::redact::wire_body(Some("application/json"), half, false);
    assert_eq!(out, format!("[{} bytes, not logged]", half.len()));
    assert!(!out.contains("FAKE"), "{out}");
    let whole = br#"{"access_token":"FAKE-ACCESS-TOKEN-VALUE"}"#;
    let out = lca_debug::redact::wire_body(Some("application/json"), whole, false);
    assert!(!out.contains("FAKE-ACCESS-TOKEN-VALUE"), "{out}");
    assert!(out.contains("access_token"), "{out}");
}

type SeenRequest = (String, Vec<(String, String)>);

struct Capture {
    seen: Mutex<Vec<SeenRequest>>,
}

impl Capture {
    fn new() -> Arc<Capture> {
        Arc::new(Capture {
            seen: Mutex::new(Vec::new()),
        })
    }

    fn taken(&self) -> Vec<SeenRequest> {
        self.seen.lock().unwrap().clone()
    }
}

impl ServeHttpNamespace for Capture {
    fn extension(&self) -> &str {
        "ext"
    }

    fn session(&self) -> &str {
        "sess-1"
    }

    fn answer(
        &self,
        _base_url: &str,
        request: IncomingRequest,
    ) -> Result<HttpResponse, lca_protocol::CapabilityError> {
        self.seen
            .lock()
            .unwrap()
            .push((request.query.clone(), request.headers.clone()));
        Ok(HttpResponse::text(200, "ok"))
    }

    fn record_refusal(&self, _parameter: &str, _reason: &str) {}
}

fn start(capture: Arc<Capture>) -> serve_http::Listener {
    let token = SessionToken::from_known("gateway-secret-token-761");
    let mut attempt = 0;
    loop {
        let mounts = StaticMounts::new(vec![capture.clone() as Arc<dyn ServeHttpNamespace>]);
        match serve_http::bind(Arc::new(mounts), token.clone()) {
            Ok(listener) => return listener,
            Err(err) if attempt < 40 => {
                attempt += 1;
                assert!(
                    format!("{err}").contains("no free loopback port"),
                    "unexpected bind failure: {err}"
                );
                std::thread::sleep(std::time::Duration::from_millis(50));
            }
            Err(err) => panic!("listener never bound: {err}"),
        }
    }
}

fn raw(addr: SocketAddr, request: &str) -> String {
    let mut stream = TcpStream::connect(addr).expect("connect");
    stream
        .set_read_timeout(Some(std::time::Duration::from_secs(10)))
        .unwrap();
    stream.write_all(request.as_bytes()).unwrap();
    stream.flush().unwrap();
    let mut response = String::new();
    stream.read_to_string(&mut response).unwrap();
    response
}

const TOKEN: &str = "gateway-secret-token-761";

#[test]
fn an_extension_never_receives_the_gateway_token() {
    let capture = Capture::new();
    let listener = start(capture.clone());
    let addr = listener.bound().addr;
    let port = addr.port();
    let host = format!("127.0.0.1:{port}");
    let requests = [
        format!(
            "GET /sess-1/ext/index.html?token={TOKEN} HTTP/1.1\r\nHost: {host}\r\nConnection: close\r\n\r\n"
        ),
        format!(
            "GET /sess-1/ext/index.html HTTP/1.1\r\nHost: {host}\r\nAuthorization: Bearer {TOKEN}\r\nConnection: close\r\n\r\n"
        ),
        format!(
            "GET /sess-1/ext/index.html HTTP/1.1\r\nHost: {host}\r\nCookie: lca_token={TOKEN}; mine=keep\r\nConnection: close\r\n\r\n"
        ),
        format!(
            "GET /sess-1/ext/index.html?x=1 HTTP/1.1\r\nHost: {host}\r\nCookie: lca_token={TOKEN}\r\nReferer: http://{host}/sess-1/ext/?token={TOKEN}\r\nConnection: close\r\n\r\n"
        ),
    ];
    for request in &requests {
        let response = raw(addr, request);
        assert!(response.contains(" 200 "), "response: {response}");
    }
    drop(listener);
    let seen = capture.taken();
    assert_eq!(seen.len(), 4, "every request reached the guest");
    for (index, (query, headers)) in seen.iter().enumerate() {
        let rendered = format!("{query} {headers:?}");
        assert!(
            !rendered.contains(TOKEN),
            "request {index} leaked the gateway token to the guest: {rendered}"
        );
    }
    // The guest's own cookie value survives.
    assert!(
        seen[2]
            .1
            .iter()
            .any(|(name, value)| name == "cookie" && value == "mine=keep"),
        "the guest's cookie pair stays: {:?}",
        seen[2].1
    );
    // The referer token and the dangling `?` are gone; other query params stay.
    assert_eq!(seen[3].0, "x=1", "other query params stay");
    let referer = seen[3]
        .1
        .iter()
        .find(|(name, _)| name == "referer")
        .map(|(_, value)| value.as_str());
    assert_eq!(referer, Some(format!("http://{host}/sess-1/ext/").as_str()));
}

#[test]
fn an_extensions_own_token_parameter_survives() {
    let capture = Capture::new();
    let listener = start(capture.clone());
    let addr = listener.bound().addr;
    let port = addr.port();
    let request = format!(
        "GET /sess-1/ext/index.html?token={TOKEN}&token=mine HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nAuthorization: Bearer mine\r\nReferer: http://127.0.0.1:{port}/page?token=mine\r\nConnection: close\r\n\r\n"
    );
    let response = raw(addr, &request);
    assert!(response.contains(" 200 "), "response: {response}");
    drop(listener);
    let seen = capture.taken();
    assert_eq!(seen.len(), 1);
    let (query, headers) = &seen[0];
    assert_eq!(query, "token=mine", "the gateway token pair is dropped");
    assert!(
        headers
            .iter()
            .any(|(name, value)| name == "authorization" && value == "Bearer mine"),
        "the guest's own bearer value survives: {headers:?}"
    );
    assert!(
        headers.iter().any(|(name, value)| name == "referer"
            && value == &format!("http://127.0.0.1:{port}/page?token=mine")),
        "the guest's own referer value survives: {headers:?}"
    );
}

#[test]
#[cfg(unix)]
fn a_user_named_export_folder_keeps_the_umask() {
    use std::os::unix::fs::PermissionsExt;
    let root = scratch("reg761-export-mode");
    let project = root.join("project");
    std::fs::create_dir_all(&project).unwrap();
    let store = lca_session::SessionStore::new(root.join("data"));
    let session = store.create_session(&project, "t").expect("create");
    store.append(&session, user_record("u1")).expect("append");
    let out = root.join("handoff");
    std::fs::create_dir_all(&out).unwrap();
    // A reference file created with the same process umask: the user-named
    // export must match it, not be forced to 0600.
    let reference = out.join("reference");
    std::fs::write(&reference, b"x").unwrap();
    let exported = store
        .export_to(&session, lca_session::ExportOptions::default(), &out)
        .expect("export");
    let expected = std::fs::metadata(&reference).unwrap().permissions().mode() & 0o777;
    let actual = std::fs::metadata(&exported).unwrap().permissions().mode() & 0o777;
    assert_eq!(actual, expected, "export follows the process umask");
    // The default export beside the session log is private.
    let beside = store
        .export(&session, lca_session::ExportOptions::default())
        .expect("export");
    let mode = std::fs::metadata(&beside).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode, 0o600, "a session-owned export stays private");
}
