//! Gh #717: every approving answer lets the request it approved out.
//!
//! The "trust this folder" and 30-second countdown answers recorded an
//! approval but attached no host, so the retry was refused as "matches no
//! granted local range" and the server received nothing. Every approval is
//! now applied once in `authorize_until`, and the retry carries the approved
//! pattern for the one request.
//!
//! Verifies: FR-PERM-16/18, FR-UI-18, ADR-0039, ADR-0042. Every row starts
//! with `// Verifies: gh #717`.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code: a panic here is a failed assertion.

use std::net::TcpListener;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use lca_permissions::{
    Action, Decision, GrantStore, PermissionMode, PermissionPrompt, ProposalDiff, ScopeRoots,
};
use lca_tools::{Capabilities, CapabilityGrants};

struct Sandbox {
    root: PathBuf,
}

impl Sandbox {
    fn new(name: &str) -> Sandbox {
        let root = lca_testkit::scratch_path(&format!("regression-717-{name}"));
        let _ = std::fs::remove_dir_all(&root);
        for dir in ["workspace", "private", "config", "data", "tmp"] {
            std::fs::create_dir_all(root.join(dir)).expect("mkdir");
        }
        Sandbox { root }
    }

    fn project(&self) -> PathBuf {
        self.root.join("workspace")
    }

    fn grants_path(&self) -> PathBuf {
        self.root.join("grants.json")
    }

    fn roots(&self) -> ScopeRoots {
        ScopeRoots {
            workspace: self.project(),
            private: self.root.join("private"),
            home_config: self.root.join("config"),
            temp: self.root.join("tmp"),
            state_dir: self.root.join("data"),
        }
    }
}

fn declaration_only_grants() -> CapabilityGrants {
    CapabilityGrants {
        net_declared: true,
        ..CapabilityGrants::default()
    }
}

struct Recording {
    answer: Decision,
    asked: Arc<Mutex<Vec<String>>>,
    deny_during_ask: Option<(Arc<Mutex<GrantStore>>, PathBuf)>,
}

impl PermissionPrompt for Recording {
    fn ask(&mut self, action: &Action) -> Decision {
        self.asked.lock().expect("asked").push(action.display());
        if let Some((store, project)) = &self.deny_during_ask {
            store
                .lock()
                .expect("store")
                .add_rule(
                    project,
                    lca_permissions::RuleScope::Project,
                    lca_permissions::RuleDecision::Deny,
                    "127.0.0.1",
                )
                .expect("add deny during ask");
        }
        self.answer
    }
    fn review_proposals(&mut self, _: &ProposalDiff) -> bool {
        false
    }
}

fn engine(
    sandbox: &Sandbox,
    store: Arc<Mutex<GrantStore>>,
    prompt: Arc<Mutex<dyn PermissionPrompt>>,
) -> Capabilities {
    Capabilities::new(
        "webfetch",
        declaration_only_grants(),
        sandbox.roots(),
        prompt,
        store,
        sandbox.project(),
        None,
    )
}

/// A loopback server that counts every connection and answers one body.
struct CounterServer {
    url: String,
    hits: Arc<AtomicUsize>,
    stop: Arc<AtomicBool>,
    handle: Option<std::thread::JoinHandle<()>>,
}

impl CounterServer {
    fn new(body: &'static str) -> CounterServer {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        listener.set_nonblocking(true).expect("nonblocking");
        let addr = listener.local_addr().expect("addr");
        let hits = Arc::new(AtomicUsize::new(0));
        let stop = Arc::new(AtomicBool::new(false));
        let counted = Arc::clone(&hits);
        let stopping = Arc::clone(&stop);
        let handle = std::thread::spawn(move || {
            while !stopping.load(Ordering::Relaxed) {
                match listener.accept() {
                    Ok((mut stream, _)) => {
                        counted.fetch_add(1, Ordering::SeqCst);
                        let _ = stream.set_nonblocking(false);
                        let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
                        use std::io::{Read, Write};
                        let mut buf = [0u8; 4096];
                        let _ = stream.read(&mut buf);
                        let response = format!(
                            "HTTP/1.1 200 OK\r\ncontent-type: text/plain\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{}",
                            body.len(),
                            body
                        );
                        let _ = stream.write_all(response.as_bytes());
                    }
                    Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {
                        std::thread::sleep(Duration::from_millis(5));
                    }
                    Err(_) => break,
                }
            }
        });
        CounterServer {
            url: format!("http://{addr}"),
            hits,
            stop,
            handle: Some(handle),
        }
    }

    fn hits(&self) -> usize {
        self.hits.load(Ordering::SeqCst)
    }
}

impl Drop for CounterServer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

fn drain(caps: &Capabilities, handle: u32) -> String {
    let mut out = Vec::new();
    while let Some(chunk) = caps.net_read_body(handle, 4096).expect("body chunk") {
        out.extend_from_slice(&chunk);
    }
    String::from_utf8_lossy(&out).into_owned()
}

// Verifies: gh #717 - Once, Always, AutoOnce, TrustFolder and yolo each let
// the approved request reach the server; every prompted answer asked once and
// yolo asked nobody.
#[test]
fn every_approval_lets_the_request_out() {
    for (name, answer, yolo) in [
        ("once", Decision::Once, false),
        ("always", Decision::Always, false),
        ("auto-once", Decision::AutoOnce, false),
        ("trust-folder", Decision::TrustFolder, false),
        ("yolo", Decision::Denied, true),
    ] {
        let sandbox = Sandbox::new(name);
        let store = Arc::new(Mutex::new(
            GrantStore::open(&sandbox.grants_path()).expect("store"),
        ));
        if yolo {
            store
                .lock()
                .expect("store")
                .set_permission_mode(PermissionMode::Yolo);
        }
        let asked = Arc::new(Mutex::new(Vec::new()));
        let prompt: Arc<Mutex<dyn PermissionPrompt>> = Arc::new(Mutex::new(Recording {
            answer,
            asked: Arc::clone(&asked),
            deny_during_ask: None,
        }));
        let caps = engine(&sandbox, Arc::clone(&store), prompt);
        let server = CounterServer::new("approved-body");
        let handle = caps
            .net_request_asking("GET", &server.url, &[], None)
            .unwrap_or_else(|err| panic!("{name}: approved request refused: {err}"));
        assert_eq!(drain(&caps, handle), "approved-body", "{name}");
        caps.net_close_response(handle).expect("close");
        assert_eq!(server.hits(), 1, "{name}: the server received the request");
        let count = asked.lock().expect("asked").len();
        if yolo {
            assert_eq!(count, 0, "yolo answers without asking");
        } else {
            assert_eq!(count, 1, "{name}: asked exactly once");
        }
    }
}

// Verifies: gh #717 - an automatic approval covers one request only; the next
// request asks again and nothing is stored.
#[test]
fn an_automatic_approval_covers_one_request_only() {
    let sandbox = Sandbox::new("auto-one");
    let store = Arc::new(Mutex::new(
        GrantStore::open(&sandbox.grants_path()).expect("store"),
    ));
    let asked = Arc::new(Mutex::new(Vec::new()));
    let prompt: Arc<Mutex<dyn PermissionPrompt>> = Arc::new(Mutex::new(Recording {
        answer: Decision::AutoOnce,
        asked: Arc::clone(&asked),
        deny_during_ask: None,
    }));
    let caps = engine(&sandbox, Arc::clone(&store), prompt);
    let server = CounterServer::new("auto-body");
    for request in 0..2 {
        let handle = caps
            .net_request_asking("GET", &server.url, &[], None)
            .unwrap_or_else(|err| panic!("request {request}: {err}"));
        assert_eq!(drain(&caps, handle), "auto-body");
        caps.net_close_response(handle).expect("close");
        assert!(
            store
                .lock()
                .expect("store")
                .net_patterns(&sandbox.project())
                .is_empty(),
            "request {request}: the automatic approval stored nothing"
        );
    }
    assert_eq!(
        asked.lock().expect("asked").len(),
        2,
        "the second request asked again"
    );
}

// Verifies: gh #717 - trusting the folder grants that host for this session;
// a second request does not ask, and a reopened store asks again.
#[test]
fn trusting_the_folder_grants_the_host_for_this_session() {
    let sandbox = Sandbox::new("trust-folder");
    let path = sandbox.grants_path();
    let store = Arc::new(Mutex::new(GrantStore::open(&path).expect("store")));
    let asked = Arc::new(Mutex::new(Vec::new()));
    let prompt: Arc<Mutex<dyn PermissionPrompt>> = Arc::new(Mutex::new(Recording {
        answer: Decision::TrustFolder,
        asked: Arc::clone(&asked),
        deny_during_ask: None,
    }));
    let caps = engine(&sandbox, Arc::clone(&store), prompt);
    let server = CounterServer::new("folder-body");
    let handle = caps
        .net_request_asking("GET", &server.url, &[], None)
        .expect("trust folder allows the first request");
    assert_eq!(drain(&caps, handle), "folder-body");
    caps.net_close_response(handle).expect("close");
    let handle = caps
        .net_request_asking("GET", &server.url, &[], None)
        .expect("the session host is granted");
    assert_eq!(drain(&caps, handle), "folder-body");
    caps.net_close_response(handle).expect("close");
    assert_eq!(
        asked.lock().expect("asked").len(),
        1,
        "one question covers the second request"
    );
    let reopened = GrantStore::open(&path).expect("reopen");
    assert!(
        reopened.net_patterns(&sandbox.project()).is_empty(),
        "trust folder persisted no host"
    );
    drop(reopened);

    // A fresh process over the same file asks again.
    let fresh_store = Arc::new(Mutex::new(GrantStore::open(&path).expect("fresh store")));
    let fresh_asked = Arc::new(Mutex::new(Vec::new()));
    let fresh_prompt: Arc<Mutex<dyn PermissionPrompt>> = Arc::new(Mutex::new(Recording {
        answer: Decision::Once,
        asked: Arc::clone(&fresh_asked),
        deny_during_ask: None,
    }));
    let fresh = engine(&sandbox, fresh_store, fresh_prompt);
    let handle = fresh
        .net_request_asking("GET", &server.url, &[], None)
        .expect("a fresh process asks and allows");
    assert_eq!(drain(&fresh, handle), "folder-body");
    fresh.net_close_response(handle).expect("close");
    assert_eq!(
        fresh_asked.lock().expect("asked").len(),
        1,
        "the fresh process asked"
    );
}

// Verifies: gh #717 - a deny rule added while the question is open wins for
// every answer, sets `denied_by_rule`, and the server gets nothing.
#[test]
fn a_deny_rule_added_during_the_question_beats_every_answer() {
    for (name, answer) in [
        ("once", Decision::Once),
        ("auto-once", Decision::AutoOnce),
        ("trust-folder", Decision::TrustFolder),
        ("always", Decision::Always),
    ] {
        let sandbox = Sandbox::new(&format!("deny-{name}"));
        let server = CounterServer::new("never");
        let store = Arc::new(Mutex::new(
            GrantStore::open(&sandbox.grants_path()).expect("store"),
        ));
        let asked = Arc::new(Mutex::new(Vec::new()));
        let prompt: Arc<Mutex<dyn PermissionPrompt>> = Arc::new(Mutex::new(Recording {
            answer,
            asked: Arc::clone(&asked),
            deny_during_ask: Some((Arc::clone(&store), sandbox.project())),
        }));
        let caps = engine(&sandbox, Arc::clone(&store), prompt);
        caps.net_request_asking("GET", &server.url, &[], None)
            .expect_err("the deny rule added during the ask refuses");
        std::thread::sleep(Duration::from_millis(50));
        assert_eq!(server.hits(), 0, "{name}: the server received nothing");

        // The outcome field itself, through the permission seam.
        let direct_store = Arc::new(Mutex::new(
            GrantStore::open(&sandbox.root.join("direct.json")).expect("direct store"),
        ));
        let direct_asked = Arc::new(Mutex::new(Vec::new()));
        let mut direct_prompt = Recording {
            answer,
            asked: direct_asked,
            deny_during_ask: Some((Arc::clone(&direct_store), sandbox.project())),
        };
        let outcome = lca_permissions::authorize_until(
            &direct_store,
            &sandbox.project(),
            &Action::Net {
                host: "127.0.0.1".to_string(),
                public_site: false,
            },
            None,
            &mut direct_prompt,
            None,
            None,
        )
        .expect("authorize returns a refusal outcome");
        assert!(!outcome.allowed, "{name}: refused");
        assert!(outcome.denied_by_rule, "{name}: denied_by_rule is set");
    }
}
