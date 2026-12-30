//! Gh #771 (ADR-0062): the `browse` capability. A visit is one approved page;
//! the page's own files need no second answer, local targets are refused from
//! public pages, and a sealed visit asks before a new host.
//!
//! Verifies: FR-PERM-29, FR-PERM-30, FR-PERM-31.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code: a panic here is a failed assertion.
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use lca_permissions::{
    Decision, GrantStore, PermissionPrompt, ProposalDiff, RuleDecision, RuleScope, ScopeRoots,
};
use lca_tools::{BrowseError, BrowseRequest, BrowseResponse, Capabilities, CapabilityGrants};

const MAX_BROWSE_BODY_BYTES: u64 = 32 * 1024 * 1024;
const MAX_BROWSE_HELD_BYTES: u64 = 128 * 1024 * 1024;
const MAX_BROWSE_REQUESTS: usize = 256;
const MAX_BROWSE_TIMEOUT_MS: u64 = 60_000;
const MAX_BROWSE_VISITS: usize = 64;

struct Recording {
    answer: Decision,
    asked: Arc<Mutex<Vec<String>>>,
}

impl Recording {
    fn new(answer: Decision) -> (Recording, Arc<Mutex<Vec<String>>>) {
        let asked = Arc::new(Mutex::new(Vec::new()));
        (
            Recording {
                answer,
                asked: asked.clone(),
            },
            asked,
        )
    }
}

impl PermissionPrompt for Recording {
    fn ask(&mut self, action: &lca_permissions::Action) -> Decision {
        self.asked.lock().expect("asked").push(action.display());
        self.answer
    }
    fn review_proposals(&mut self, _: &ProposalDiff) -> bool {
        false
    }
}

struct Sandbox {
    root: PathBuf,
}

impl Sandbox {
    fn new(name: &str) -> Sandbox {
        let root = lca_testkit::scratch_path(&format!("lca-browse-{name}"));
        let _ = std::fs::remove_dir_all(&root);
        for dir in ["workspace", "private", "config", "data", "tmp"] {
            std::fs::create_dir_all(root.join(dir)).expect("mkdir");
        }
        Sandbox { root }
    }

    fn project(&self) -> PathBuf {
        self.root.join("workspace")
    }

    fn grants(&self) -> GrantStore {
        GrantStore::open(&self.root.join("grants.json")).expect("store")
    }

    fn caps_with(
        &self,
        grants: CapabilityGrants,
        prompt: Arc<Mutex<dyn PermissionPrompt>>,
        store: GrantStore,
    ) -> Capabilities {
        let caps = Capabilities::new(
            "browse-probe",
            grants,
            ScopeRoots {
                workspace: self.project(),
                private: self.root.join("private"),
                home_config: self.root.join("config"),
                temp: self.root.join("tmp"),
                state_dir: self.root.join("data"),
            },
            prompt,
            Arc::new(Mutex::new(store)),
            self.project(),
            None,
        );
        // Tests never reach the real DNS: public names resolve to a TEST-NET
        // address (never connected), and local names to loopback.
        caps.set_test_resolver(|host, _port| {
            if host == "localhost" || host.ends_with(".local") {
                Ok(vec!["127.0.0.1".parse().expect("loopback")])
            } else {
                Ok(vec!["203.0.113.10".parse().expect("test address")])
            }
        });
        caps
    }
}

fn browse_grants() -> CapabilityGrants {
    CapabilityGrants {
        browse: true,
        ..CapabilityGrants::default()
    }
}

fn granted(mut grants: CapabilityGrants, hosts: &[&str]) -> CapabilityGrants {
    grants.adhoc_net = hosts
        .iter()
        .map(|host| lca_permissions::parse_net_pattern(host).expect("pattern"))
        .collect();
    grants
}

fn request(url: &str) -> BrowseRequest {
    BrowseRequest {
        method: "GET".to_string(),
        url: url.to_string(),
        headers: Vec::new(),
        body: None,
        timeout_ms: 2_000,
        max_body_bytes: 1024 * 1024,
    }
}

fn wait_for(caps: &Capabilities, id: u32, window: Duration) -> Result<BrowseResponse, BrowseError> {
    let deadline = Instant::now() + window;
    loop {
        let done = caps.browse_wait(100).expect("wait");
        if done.contains(&id) {
            return caps.browse_take(id);
        }
        assert!(Instant::now() < deadline, "request {id} never finished");
    }
}

fn read_head(stream: &mut TcpStream) -> Vec<u8> {
    let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
    let mut bytes = Vec::new();
    let mut buf = [0u8; 4096];
    while !bytes.windows(4).any(|w| w == b"\r\n\r\n") {
        match stream.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => bytes.extend_from_slice(&buf[..n]),
            Err(err)
                if err.kind() == std::io::ErrorKind::WouldBlock
                    || err.kind() == std::io::ErrorKind::TimedOut =>
            {
                continue;
            }
            Err(_) => break,
        }
    }
    bytes
}

fn respond(stream: &mut TcpStream, status: u16, headers: &[(&str, &str)], body: &[u8]) {
    let mut head = format!(
        "HTTP/1.1 {status} OK\r\ncontent-length: {}\r\nconnection: close\r\n",
        body.len()
    );
    for (name, value) in headers {
        head.push_str(&format!("{name}: {value}\r\n"));
    }
    head.push_str("\r\n");
    let _ = stream.write_all(head.as_bytes());
    let _ = stream.write_all(body);
    let _ = stream.flush();
}

fn closed_within(stream: &mut TcpStream, window: Duration) -> bool {
    let _ = stream.set_read_timeout(Some(Duration::from_millis(50)));
    let deadline = Instant::now() + window;
    while Instant::now() < deadline {
        let mut buf = [0u8; 64];
        match stream.read(&mut buf) {
            Ok(0) => return true,
            Ok(_) => {}
            Err(err)
                if err.kind() == std::io::ErrorKind::WouldBlock
                    || err.kind() == std::io::ErrorKind::TimedOut => {}
            Err(_) => return true,
        }
    }
    false
}

/// A loopback HTTP server spawning one handler thread per accepted connection.
struct LoopbackServer {
    addr: SocketAddr,
    stop: Arc<AtomicBool>,
    accept: Option<JoinHandle<()>>,
}

impl LoopbackServer {
    fn start<F>(handler: F) -> LoopbackServer
    where
        F: Fn(usize, TcpStream) + Send + Sync + 'static,
    {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        listener.set_nonblocking(true).expect("nonblocking");
        let addr = listener.local_addr().expect("addr");
        let stop = Arc::new(AtomicBool::new(false));
        let stop_thread = stop.clone();
        let handler = Arc::new(handler);
        let accept = std::thread::spawn(move || {
            let mut index = 0usize;
            while !stop_thread.load(Ordering::SeqCst) {
                match listener.accept() {
                    Ok((stream, _)) => {
                        // Some platforms (macOS/Windows) inherit the listener's
                        // non-blocking flag on accept; handlers need blocking I/O.
                        let _ = stream.set_nonblocking(false);
                        index += 1;
                        let handler = handler.clone();
                        std::thread::spawn(move || handler(index, stream));
                    }
                    Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {
                        std::thread::sleep(Duration::from_millis(5));
                    }
                    Err(_) => break,
                }
            }
        });
        LoopbackServer {
            addr,
            stop,
            accept: Some(accept),
        }
    }

    fn url(&self, path: &str) -> String {
        format!("http://{}{path}", self.addr)
    }
}

impl Drop for LoopbackServer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(accept) = self.accept.take() {
            let _ = accept.join();
        }
    }
}

// Verifies: FR-PERM-3 (gh #771) - an ungranted manifest gets a recorded
// `not-granted` refusal, never a socket or a question.
#[test]
fn an_ungranted_manifest_is_refused_and_recorded() {
    let sandbox = Sandbox::new("ungranted");
    let (prompt, asked) = Recording::new(Decision::Always);
    let caps = sandbox.caps_with(
        CapabilityGrants::default(),
        Arc::new(Mutex::new(prompt)) as Arc<Mutex<dyn PermissionPrompt>>,
        sandbox.grants(),
    );
    let err = caps
        .browse_open_visit("https://page.example/", 1000)
        .expect_err("not granted");
    assert!(matches!(err, BrowseError::NotGranted(_)), "{err:?}");
    assert!(asked.lock().expect("asked").is_empty(), "no question");
    let denials = caps.denials();
    assert!(
        denials
            .iter()
            .any(|denial| denial.capability == "browse" && denial.reason.contains("not granted")),
        "the refusal is recorded under browse: {denials:?}"
    );
    let journal = sandbox
        .root
        .join("data/extensions/browse-probe/denials.jsonl");
    let text = std::fs::read_to_string(journal).expect("journal written");
    assert!(text.contains("\"capability\":\"browse\""), "{text}");
}

// Verifies: FR-PERM-29 (gh #771) - one question for a page and every file it
// loads from other public hosts.
#[test]
fn a_page_and_its_files_need_one_answer() {
    let sandbox = Sandbox::new("one-answer");
    let (prompt, asked) = Recording::new(Decision::Always);
    let caps = sandbox.caps_with(
        browse_grants(),
        Arc::new(Mutex::new(prompt)) as Arc<Mutex<dyn PermissionPrompt>>,
        sandbox.grants(),
    );
    let visit = caps
        .browse_open_visit("https://page.example/", 1000)
        .expect("approved once");
    for url in [
        "https://page.example/app.js",
        "https://cdn.example/theme.css",
        "https://analytics.example/tag.js",
    ] {
        let id = caps
            .browse_start(visit, request(url))
            .expect("file allowed");
        caps.browse_cancel(id);
    }
    caps.browse_close_visit(visit);
    assert_eq!(
        asked.lock().expect("asked").len(),
        1,
        "the page's files never ask again: {:?}",
        asked.lock().expect("asked")
    );
}

// Verifies: FR-PERM-29 (gh #771) - an already approved host asks nothing.
#[test]
fn an_approved_host_is_not_asked_again() {
    let sandbox = Sandbox::new("approved-once");
    let (prompt, asked) = Recording::new(Decision::Always);
    let caps = sandbox.caps_with(
        browse_grants(),
        Arc::new(Mutex::new(prompt)) as Arc<Mutex<dyn PermissionPrompt>>,
        sandbox.grants(),
    );
    let first = caps
        .browse_open_visit("https://page.example/", 1000)
        .expect("first visit asks");
    let second = caps
        .browse_open_visit("https://page.example/other", 1000)
        .expect("second visit uses the saved host");
    caps.browse_close_visit(first);
    caps.browse_close_visit(second);
    assert_eq!(asked.lock().expect("asked").len(), 1);
}

// Verifies: FR-PERM-16 (gh #771) - `--allow-host` opens a visit with no question.
#[test]
fn allow_host_opens_a_visit_without_a_question() {
    let sandbox = Sandbox::new("allow-host");
    let mut store = sandbox.grants();
    store
        .attach_session_net_pattern(&sandbox.project(), "allowed.example")
        .expect("session grant");
    let (prompt, asked) = Recording::new(Decision::Denied);
    let caps = sandbox.caps_with(
        browse_grants(),
        Arc::new(Mutex::new(prompt)) as Arc<Mutex<dyn PermissionPrompt>>,
        store,
    );
    let visit = caps
        .browse_open_visit("https://allowed.example/", 1000)
        .expect("session grant covers the visit");
    caps.browse_close_visit(visit);
    assert!(asked.lock().expect("asked").is_empty());
}

// Verifies: gh #771 - `www.HOST` and `HOST` are one site in both directions.
#[test]
fn www_and_the_bare_name_are_one_site() {
    for (granted_host, visited) in [
        ("www.example.com", "https://example.com/"),
        ("example.com", "https://www.example.com/"),
    ] {
        let sandbox = Sandbox::new(&format!("www-{}", granted_host.trim_start_matches("www.")));
        let mut store = sandbox.grants();
        store
            .attach_session_net_pattern(&sandbox.project(), granted_host)
            .expect("session grant");
        let (prompt, asked) = Recording::new(Decision::Denied);
        let caps = sandbox.caps_with(
            browse_grants(),
            Arc::new(Mutex::new(prompt)) as Arc<Mutex<dyn PermissionPrompt>>,
            store,
        );
        let visit = caps
            .browse_open_visit(visited, 1000)
            .unwrap_or_else(|err| panic!("{granted_host} covers {visited}: {err}"));
        caps.browse_close_visit(visit);
        assert!(asked.lock().expect("asked").is_empty());
    }
}

// Verifies: FR-PERM-33 (gh #777, gh #771) - all public sites allowed covers a
// visit and its sealed request without a question; a local host still asks.
#[test]
fn a_visit_does_not_ask_when_public_sites_are_allowed() {
    let sandbox = Sandbox::new("public-sites");
    let mut store = sandbox.grants();
    store
        .allow_public_sites(&sandbox.project(), RuleScope::Global)
        .expect("allow public sites");
    let (prompt, asked) = Recording::new(Decision::Denied);
    let caps = sandbox.caps_with(
        browse_grants(),
        Arc::new(Mutex::new(prompt)) as Arc<Mutex<dyn PermissionPrompt>>,
        store,
    );
    let visit = caps
        .browse_open_visit("https://page.example/", 1000)
        .expect("public sites covers the page");
    caps.browse_seal_visit(visit).expect("seal");
    let id = caps
        .browse_start(visit, request("https://cdn.example/a.js"))
        .expect("public sites covers the sealed host");
    caps.browse_cancel(id);
    assert!(
        asked.lock().expect("asked").is_empty(),
        "no question for public sites: {:?}",
        asked.lock().expect("asked")
    );

    let err = caps
        .browse_open_visit("http://localhost:8080/", 1000)
        .expect_err("a local host still asks");
    assert!(matches!(err, BrowseError::Permission(_)), "{err:?}");
    assert!(
        asked
            .lock()
            .expect("asked")
            .iter()
            .any(|line| line.contains("localhost")),
        "the local host was asked about: {:?}",
        asked.lock().expect("asked")
    );
    caps.browse_close_visit(visit);
}

// Verifies: gh #771 - the visit-open order: not-granted, scheme invalid,
// plain-http refusal, deny rule, then consent, each refused by name.
#[test]
fn the_visit_open_order_refuses_each_case_by_name() {
    let sandbox = Sandbox::new("open-order");
    let mut store = sandbox.grants();
    store
        .add_rule(
            &sandbox.project(),
            RuleScope::Project,
            RuleDecision::Deny,
            "denied.example",
        )
        .expect("deny rule");
    let (prompt, asked) = Recording::new(Decision::Always);
    let caps = sandbox.caps_with(
        browse_grants(),
        Arc::new(Mutex::new(prompt)) as Arc<Mutex<dyn PermissionPrompt>>,
        store,
    );

    let invalid = caps
        .browse_open_visit("ftp://page.example/", 1000)
        .expect_err("scheme invalid");
    assert!(matches!(invalid, BrowseError::Invalid(_)), "{invalid:?}");

    let plain = caps
        .browse_open_visit("http://page.example/", 1000)
        .expect_err("plain http public");
    assert_eq!(
        plain.to_string(),
        "permission denied: plain http is refused for page.example; use https"
    );

    let denied = caps
        .browse_open_visit("https://denied.example/", 1000)
        .expect_err("deny rule");
    assert!(matches!(denied, BrowseError::Permission(_)), "{denied:?}");
    assert!(
        asked.lock().expect("asked").is_empty(),
        "a deny rule asks nothing"
    );

    let (prompt, asked) = Recording::new(Decision::Denied);
    let caps = sandbox.caps_with(
        browse_grants(),
        Arc::new(Mutex::new(prompt)) as Arc<Mutex<dyn PermissionPrompt>>,
        sandbox.grants(),
    );
    let refused = caps
        .browse_open_visit("https://page.example/", 1000)
        .expect_err("consent denied");
    assert_eq!(
        refused.to_string(),
        "permission denied: visiting page.example was not approved. Without an interface, pass --allow-host page.example"
    );
    assert_eq!(asked.lock().expect("asked").len(), 1);
    assert!(
        caps.denials()
            .iter()
            .all(|denial| denial.capability == "browse"),
        "every refusal is recorded under browse: {:?}",
        caps.denials()
    );
}

// Verifies: FR-PERM-30 (gh #771) - every row of the request table: the visit
// decides what it may reach, local targets are refused from public visits,
// rebinding is refused, and `.local` may not resolve public.
#[test]
fn the_visit_decides_what_a_request_may_reach() {
    let sandbox = Sandbox::new("request-table");
    let (prompt, _asked) = Recording::new(Decision::Denied);
    let caps = sandbox.caps_with(
        granted(
            browse_grants(),
            &["page.example", "127.0.0.1", "localhost", "foo.local"],
        ),
        Arc::new(Mutex::new(prompt)) as Arc<Mutex<dyn PermissionPrompt>>,
        sandbox.grants(),
    );

    let public = caps
        .browse_open_visit("https://page.example/", 1000)
        .expect("public visit");
    let local = caps
        .browse_open_visit("http://127.0.0.1:8080/", 1000)
        .expect("local visit");
    let loopback = caps
        .browse_open_visit("http://localhost:8080/", 1000)
        .expect("loopback visit");
    let mdns = caps
        .browse_open_visit("http://foo.local/", 1000)
        .expect("mDNS visit");

    // Public visit: its own host and other public hosts over https are allowed.
    for url in ["https://page.example/app.js", "https://cdn.example/app.js"] {
        let id = caps
            .browse_start(public, request(url))
            .expect("public https allowed");
        caps.browse_cancel(id);
    }
    // Public visit: public plain http is refused.
    let err = caps
        .browse_start(public, request("http://cdn.example/"))
        .expect_err("public http refused");
    assert!(matches!(err, BrowseError::Permission(_)), "{err:?}");
    assert!(
        err.to_string()
            .contains("plain http is refused for cdn.example"),
        "{err}"
    );
    // Public visit: local names and addresses are refused with the table's text.
    for target in ["http://localhost/x", "https://192.168.1.1/x"] {
        let err = caps
            .browse_start(public, request(target))
            .expect_err("public page may not reach a local target");
        assert!(
            matches!(err, BrowseError::Permission(_)),
            "{target}: {err:?}"
        );
        let host = target
            .split("://")
            .nth(1)
            .and_then(|rest| rest.split('/').next())
            .expect("host");
        assert!(
            err.to_string().contains(&format!(
                "a page on page.example may not reach {host} on your network"
            )),
            "{target}: {err}"
        );
    }
    // Local visit: the same local host on another port, and another name of
    // this computer when the visited host is also this computer, are allowed.
    let id = caps
        .browse_start(local, request("http://127.0.0.1:9999/x"))
        .expect("same local host any port");
    caps.browse_cancel(id);
    let id = caps
        .browse_start(local, request("http://localhost:7777/x"))
        .expect("another name of this computer");
    caps.browse_cancel(id);
    let id = caps
        .browse_start(loopback, request("http://127.0.0.1:9999/x"))
        .expect("loopback alias of the visited host");
    caps.browse_cancel(id);
    let id = caps
        .browse_start(local, request("https://cdn.example/x"))
        .expect("a local page may load a public file");
    caps.browse_cancel(id);
    // Local visit: any other local address is refused.
    let err = caps
        .browse_start(local, request("http://192.168.1.1/x"))
        .expect_err("other local address refused");
    assert!(matches!(err, BrowseError::Permission(_)), "{err:?}");
    assert!(
        err.to_string()
            .contains("a page on 127.0.0.1 may not reach 192.168.1.1 on your network"),
        "{err}"
    );

    // A public name resolving to a local address is refused as rebinding.
    caps.set_test_resolver(|host, _port| {
        if host == "rebind.example" {
            Ok(vec!["127.0.0.1".parse().expect("loopback")])
        } else {
            Ok(vec!["203.0.113.10".parse().expect("public")])
        }
    });
    let id = caps
        .browse_start(public, request("https://rebind.example/"))
        .expect("policy allows the public name; resolution refuses it");
    let err = wait_for(&caps, id, Duration::from_secs(5)).expect_err("rebinding refused");
    assert!(matches!(err, BrowseError::Permission(_)), "{err:?}");
    assert!(err.to_string().contains("rebinding"), "{err}");
    assert!(
        caps.denials()
            .iter()
            .any(|denial| denial.capability == "browse" && denial.reason.contains("rebinding")),
        "rebinding is recorded under browse: {:?}",
        caps.denials()
    );

    // A `.local` name that resolves to a public address is refused.
    let id = caps
        .browse_start(mdns, request("http://foo.local/"))
        .expect("resolution decides");
    let err = wait_for(&caps, id, Duration::from_secs(5)).expect_err(".local public refused");
    assert!(matches!(err, BrowseError::Permission(_)), "{err:?}");
    assert!(
        err.to_string().contains("resolves to a public address"),
        "{err}"
    );

    for visit in [public, local, loopback, mdns] {
        caps.browse_close_visit(visit);
    }
}

// Verifies: FR-PERM-31 (gh #771) - a sealed visit asks before a new host, and
// a yes remembers that host for the visit.
#[test]
fn a_sealed_visit_asks_before_a_new_host() {
    let sandbox = Sandbox::new("sealed-denied");
    let (prompt, asked) = Recording::new(Decision::Denied);
    let caps = sandbox.caps_with(
        granted(browse_grants(), &["127.0.0.1"]),
        Arc::new(Mutex::new(prompt)) as Arc<Mutex<dyn PermissionPrompt>>,
        sandbox.grants(),
    );
    let visit = caps
        .browse_open_visit("http://127.0.0.1:8080/", 1000)
        .expect("local visit");
    let id = caps
        .browse_start(visit, request("http://127.0.0.1:8080/before"))
        .expect("visited host before sealing");
    caps.browse_cancel(id);
    caps.browse_seal_visit(visit).expect("seal");
    let id = caps
        .browse_start(visit, request("http://127.0.0.1:8080/again"))
        .expect("already contacted host needs no approval");
    caps.browse_cancel(id);
    let err = caps
        .browse_start(visit, request("https://new.example/script.js"))
        .expect_err("sealed visit asks for a new host");
    assert!(matches!(err, BrowseError::Permission(_)), "{err:?}");
    assert!(
        asked
            .lock()
            .expect("asked")
            .iter()
            .any(|line| line.contains("new.example")),
        "the new host was asked about: {:?}",
        asked.lock().expect("asked")
    );
    assert!(
        caps.denials()
            .iter()
            .any(|denial| denial.capability == "browse"),
        "the refusal is recorded under browse"
    );
    caps.browse_close_visit(visit);

    // A yes adds the new host to the visit's contacted set.
    let sandbox = Sandbox::new("sealed-allowed");
    let (prompt, asked) = Recording::new(Decision::Always);
    let caps = sandbox.caps_with(
        granted(browse_grants(), &["127.0.0.1"]),
        Arc::new(Mutex::new(prompt)) as Arc<Mutex<dyn PermissionPrompt>>,
        sandbox.grants(),
    );
    let visit = caps
        .browse_open_visit("http://127.0.0.1:8080/", 1000)
        .expect("local visit");
    caps.browse_seal_visit(visit).expect("seal");
    let id = caps
        .browse_start(visit, request("https://new.example/script.js"))
        .expect("asked and allowed");
    caps.browse_cancel(id);
    assert_eq!(asked.lock().expect("asked").len(), 1);
    let id = caps
        .browse_start(visit, request("https://new.example/second.js"))
        .expect("contacted host needs no second question");
    caps.browse_cancel(id);
    assert_eq!(
        asked.lock().expect("asked").len(),
        1,
        "the yes is remembered by the visit"
    );
    caps.browse_close_visit(visit);
}

// Verifies: gh #771 - a deny rule beats an approval and a public-sites choice,
// on both the visit open and a request inside a visit.
#[test]
fn a_deny_rule_beats_everything() {
    let sandbox = Sandbox::new("deny-rule");
    let mut store = sandbox.grants();
    store
        .allow_public_sites(&sandbox.project(), RuleScope::Global)
        .expect("public sites");
    store
        .add_rule(
            &sandbox.project(),
            RuleScope::Project,
            RuleDecision::Deny,
            "denied.example",
        )
        .expect("deny rule");
    let (prompt, asked) = Recording::new(Decision::Always);
    let caps = sandbox.caps_with(
        granted(browse_grants(), &["page.example"]),
        Arc::new(Mutex::new(prompt)) as Arc<Mutex<dyn PermissionPrompt>>,
        store,
    );
    let err = caps
        .browse_open_visit("https://denied.example/", 1000)
        .expect_err("deny rule on open");
    assert!(matches!(err, BrowseError::Permission(_)), "{err:?}");
    assert!(err.to_string().contains("denied by a rule"), "{err}");
    let visit = caps
        .browse_open_visit("https://page.example/", 1000)
        .expect("allowed visit");
    let err = caps
        .browse_start(visit, request("https://denied.example/x"))
        .expect_err("deny rule on request");
    assert!(matches!(err, BrowseError::Permission(_)), "{err:?}");
    assert!(err.to_string().contains("denied by a rule"), "{err}");
    assert!(
        asked.lock().expect("asked").is_empty(),
        "a deny rule never asks"
    );
    caps.browse_close_visit(visit);
}

// Verifies: gh #771 acceptance 3 - 64 requests to a server answering after
// 100 ms finish in under a second, with at least 16 open at once.
#[test]
fn many_requests_run_at_once() {
    let in_flight = Arc::new(AtomicUsize::new(0));
    let max_in_flight = Arc::new(AtomicUsize::new(0));
    let seen_in_flight = in_flight.clone();
    let seen_max = max_in_flight.clone();
    let server = LoopbackServer::start(move |_, mut stream| {
        let head = read_head(&mut stream);
        assert!(!head.is_empty());
        let active = seen_in_flight.fetch_add(1, Ordering::SeqCst) + 1;
        seen_max.fetch_max(active, Ordering::SeqCst);
        std::thread::sleep(Duration::from_millis(100));
        respond(&mut stream, 200, &[], b"ok");
        seen_in_flight.fetch_sub(1, Ordering::SeqCst);
    });
    let sandbox = Sandbox::new("many");
    let (prompt, _asked) = Recording::new(Decision::Denied);
    let caps = sandbox.caps_with(
        granted(browse_grants(), &["127.0.0.1"]),
        Arc::new(Mutex::new(prompt)) as Arc<Mutex<dyn PermissionPrompt>>,
        sandbox.grants(),
    );
    let url = server.url("/file");
    let visit = caps
        .browse_open_visit(&url, 1000)
        .expect("local visit approved");
    let started = Instant::now();
    let mut ids = Vec::new();
    for _ in 0..64 {
        ids.push(
            caps.browse_start(visit, request(&url))
                .expect("request started"),
        );
    }
    let mut done = std::collections::HashSet::new();
    let deadline = Instant::now() + Duration::from_secs(5);
    while done.len() < ids.len() {
        for id in caps.browse_wait(1000).expect("wait") {
            done.insert(id);
        }
        assert!(Instant::now() < deadline, "64 requests never finished");
    }
    let elapsed = started.elapsed();
    for id in ids {
        let response = caps.browse_take(id).expect("take");
        assert_eq!(response.status, 200);
        assert_eq!(response.body, b"ok");
    }
    assert!(
        elapsed < Duration::from_secs(1),
        "64 pipelined requests took {elapsed:?}"
    );
    assert!(
        max_in_flight.load(Ordering::SeqCst) >= 16,
        "the server saw only {} concurrent requests",
        max_in_flight.load(Ordering::SeqCst)
    );
    caps.browse_close_visit(visit);
}

// Verifies: gh #771 - a response body over max-body-bytes is refused by name.
#[test]
fn a_body_over_the_limit_is_refused() {
    let server = LoopbackServer::start(|_, mut stream| {
        let _ = read_head(&mut stream);
        respond(&mut stream, 200, &[], &[b'x'; 64]);
    });
    let sandbox = Sandbox::new("body-limit");
    let (prompt, _) = Recording::new(Decision::Denied);
    let caps = sandbox.caps_with(
        granted(browse_grants(), &["127.0.0.1"]),
        Arc::new(Mutex::new(prompt)) as Arc<Mutex<dyn PermissionPrompt>>,
        sandbox.grants(),
    );
    let url = server.url("/big");
    let visit = caps.browse_open_visit(&url, 1000).expect("visit");
    let mut req = request(&url);
    req.max_body_bytes = 32;
    let id = caps.browse_start(visit, req).expect("started");
    let err = wait_for(&caps, id, Duration::from_secs(5)).expect_err("too large");
    assert!(matches!(err, BrowseError::Limit(_)), "{err:?}");
    assert!(
        err.to_string().contains("exceeds the 32 byte limit"),
        "{err}"
    );
    assert!(
        caps.denials()
            .iter()
            .any(|denial| denial.capability == "browse" && denial.reason.contains("limit")),
        "the limit refusal is recorded under browse: {:?}",
        caps.denials()
    );

    // Request declarations beyond the protocol limits are refused by name.
    let mut over = request(&url);
    over.max_body_bytes = MAX_BROWSE_BODY_BYTES + 1;
    let err = caps
        .browse_start(visit, over)
        .expect_err("max body over 32 MiB");
    assert!(matches!(err, BrowseError::Limit(_)), "{err:?}");
    let mut timeout = request(&url);
    timeout.timeout_ms = MAX_BROWSE_TIMEOUT_MS + 1;
    let err = caps
        .browse_start(visit, timeout)
        .expect_err("timeout over 60000");
    assert!(matches!(err, BrowseError::Invalid(_)), "{err:?}");
    caps.browse_close_visit(visit);
}

// Verifies: gh #771 - finished bodies nobody takes are bounded at 128 MiB.
#[test]
fn finished_bodies_that_nobody_takes_are_limited() {
    let chunk = vec![b'a'; 1024 * 1024];
    let server = LoopbackServer::start(move |_, mut stream| {
        let head = read_head(&mut stream);
        let text = String::from_utf8_lossy(&head);
        if text.contains("GET /small ") {
            respond(&mut stream, 200, &[], b"x");
            return;
        }
        let size = MAX_BROWSE_BODY_BYTES;
        let head =
            format!("HTTP/1.1 200 OK\r\ncontent-length: {size}\r\nconnection: close\r\n\r\n");
        let _ = stream.write_all(head.as_bytes());
        for _ in 0..32 {
            if stream.write_all(&chunk).is_err() {
                break;
            }
        }
        let _ = stream.flush();
    });
    let sandbox = Sandbox::new("held-bytes");
    let (prompt, _) = Recording::new(Decision::Denied);
    let caps = sandbox.caps_with(
        granted(browse_grants(), &["127.0.0.1"]),
        Arc::new(Mutex::new(prompt)) as Arc<Mutex<dyn PermissionPrompt>>,
        sandbox.grants(),
    );
    let url = server.url("/big");
    let small = server.url("/small");
    let visit = caps.browse_open_visit(&url, 1000).expect("visit");
    let mut ids = Vec::new();
    for _ in 0..4 {
        let mut req = request(&url);
        req.max_body_bytes = MAX_BROWSE_BODY_BYTES;
        ids.push(caps.browse_start(visit, req).expect("big request"));
    }
    let mut finished = std::collections::HashSet::new();
    let deadline = Instant::now() + Duration::from_secs(30);
    while finished.len() < ids.len() {
        for id in caps.browse_wait(1000).expect("wait") {
            if ids.contains(&id) {
                finished.insert(id);
            }
        }
        assert!(
            Instant::now() < deadline,
            "the four big responses never finished"
        );
    }
    assert_eq!(
        4 * MAX_BROWSE_BODY_BYTES,
        MAX_BROWSE_HELD_BYTES,
        "the four untaken bodies fill the held budget exactly"
    );
    let id = caps
        .browse_start(visit, request(&small))
        .expect("small request");
    let err = wait_for(&caps, id, Duration::from_secs(5)).expect_err("held budget full");
    assert!(matches!(err, BrowseError::Limit(_)), "{err:?}");
    for id in ids {
        caps.browse_cancel(id);
    }
    caps.browse_close_visit(visit);
}

// Verifies: gh #771 - request and response header bytes survive both ways
// exactly (0xE9), forbidden request headers are dropped, and a custom
// User-Agent is kept while a missing one gets LCA's.
#[test]
fn header_bytes_survive_both_ways() {
    let heads = Arc::new(Mutex::new(Vec::<Vec<u8>>::new()));
    let seen = heads.clone();
    let server = LoopbackServer::start(move |_, mut stream| {
        let head = read_head(&mut stream);
        seen.lock().expect("heads").push(head);
        let mut response = Vec::new();
        response.extend_from_slice(
            b"HTTP/1.1 200 OK\r\ncontent-length: 2\r\nconnection: close\r\nx-raw: ",
        );
        response.push(0xE9);
        response.extend_from_slice(b"\r\n\r\nok");
        let _ = stream.write_all(&response);
        let _ = stream.flush();
    });
    let sandbox = Sandbox::new("header-bytes");
    let (prompt, _) = Recording::new(Decision::Denied);
    let caps = sandbox.caps_with(
        granted(browse_grants(), &["127.0.0.1"]),
        Arc::new(Mutex::new(prompt)) as Arc<Mutex<dyn PermissionPrompt>>,
        sandbox.grants(),
    );
    let url = server.url("/headers");
    let visit = caps.browse_open_visit(&url, 1000).expect("visit");
    let mut req = request(&url);
    req.headers = vec![
        ("x-raw".to_string(), "\u{e9}".to_string()),
        ("host".to_string(), "evil.example".to_string()),
        ("connection".to_string(), "keep-alive".to_string()),
        (
            "proxy-authorization".to_string(),
            "Basic secret".to_string(),
        ),
        ("user-agent".to_string(), "Custom/1".to_string()),
    ];
    let id = caps.browse_start(visit, req).expect("started");
    let response = wait_for(&caps, id, Duration::from_secs(5)).expect("response");
    assert_eq!(response.status, 200);
    let raw = response
        .headers
        .iter()
        .find(|(name, _)| name == "x-raw")
        .map(|(_, value)| value.clone())
        .expect("x-raw survives");
    assert_eq!(raw, "\u{e9}", "the response header byte 0xE9 is preserved");
    let head = heads
        .lock()
        .expect("heads")
        .first()
        .cloned()
        .expect("request seen");
    assert!(
        head.windows(8)
            .any(|w| w == [b'x', b'-', b'r', b'a', b'w', b':', b' ', 0xE9]),
        "the request header byte 0xE9 reached the server: {:?}",
        String::from_utf8_lossy(&head)
    );
    let text = String::from_utf8_lossy(&head);
    assert!(!text.contains("evil.example"), "host is dropped: {text}");
    assert!(
        !text.to_ascii_lowercase().contains("proxy-authorization"),
        "proxy-authorization is dropped: {text}"
    );
    assert!(
        text.contains("user-agent: Custom/1"),
        "custom UA kept: {text}"
    );

    let id = caps.browse_start(visit, request(&url)).expect("second");
    wait_for(&caps, id, Duration::from_secs(5)).expect("second response");
    let second = heads
        .lock()
        .expect("heads")
        .get(1)
        .cloned()
        .expect("second head");
    let text = String::from_utf8_lossy(&second).to_ascii_lowercase();
    assert!(
        text.contains("user-agent: lca/"),
        "default UA added: {text}"
    );
    caps.browse_close_visit(visit);
}

// Verifies: gh #771 - closing a visit stops its running request and forgets it.
#[test]
fn closing_a_visit_stops_its_requests() {
    let (accepted_tx, accepted_rx) = std::sync::mpsc::channel();
    let (closed_tx, closed_rx) = std::sync::mpsc::channel();
    let server = LoopbackServer::start(move |_, mut stream| {
        let _ = read_head(&mut stream);
        let _ = accepted_tx.send(());
        let closed = closed_within(&mut stream, Duration::from_secs(3));
        let _ = closed_tx.send(closed);
    });
    let sandbox = Sandbox::new("close-visit");
    let (prompt, _) = Recording::new(Decision::Denied);
    let caps = sandbox.caps_with(
        granted(browse_grants(), &["127.0.0.1"]),
        Arc::new(Mutex::new(prompt)) as Arc<Mutex<dyn PermissionPrompt>>,
        sandbox.grants(),
    );
    let url = server.url("/hang");
    let visit = caps.browse_open_visit(&url, 1000).expect("visit");
    let mut hanging = request(&url);
    hanging.timeout_ms = 30_000;
    let id = caps.browse_start(visit, hanging).expect("started");
    accepted_rx
        .recv_timeout(Duration::from_secs(5))
        .expect("server saw the request");
    caps.browse_close_visit(visit);
    let err = caps.browse_take(id).expect_err("the request was forgotten");
    assert!(matches!(err, BrowseError::Invalid(_)), "{err:?}");
    let done = caps.browse_wait(100).expect("wait");
    assert!(
        done.is_empty(),
        "a closed visit leaves nothing finished: {done:?}"
    );
    assert!(
        closed_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("the server reports closure"),
        "the closed visit stopped its running request"
    );
}

// Verifies: gh #771 acceptance 4 - Esc ends a wait with `cancelled`, and a
// wait with nothing running is a sleep Esc can end.
#[test]
fn cancelling_the_turn_ends_a_wait() {
    let sandbox = Sandbox::new("cancel-wait");
    let (prompt, _) = Recording::new(Decision::Denied);
    let caps = Arc::new(sandbox.caps_with(
        browse_grants(),
        Arc::new(Mutex::new(prompt)) as Arc<Mutex<dyn PermissionPrompt>>,
        sandbox.grants(),
    ));
    let waiter = caps.clone();
    let waiting = std::thread::spawn(move || waiter.browse_wait(1000));
    std::thread::sleep(Duration::from_millis(100));
    let started = Instant::now();
    caps.cancel();
    let err = waiting
        .join()
        .expect("wait returns")
        .expect_err("cancelled wait");
    assert_eq!(err, BrowseError::Cancelled);
    assert!(
        started.elapsed() < Duration::from_millis(500),
        "the cancel reached the wait promptly: {:?}",
        started.elapsed()
    );
}

// Verifies: gh #771 - limits refuse by name: visits, unfinished requests, and
// wait caps at 1000 ms.
#[test]
fn visits_and_requests_are_limited_by_name() {
    let sandbox = Sandbox::new("limits");
    let (prompt, _) = Recording::new(Decision::Denied);
    let caps = sandbox.caps_with(
        granted(browse_grants(), &["page.example"]),
        Arc::new(Mutex::new(prompt)) as Arc<Mutex<dyn PermissionPrompt>>,
        sandbox.grants(),
    );
    let mut visits = Vec::new();
    for _ in 0..MAX_BROWSE_VISITS {
        visits.push(
            caps.browse_open_visit("https://page.example/", 1000)
                .expect("visit under the cap"),
        );
    }
    let err = caps
        .browse_open_visit("https://page.example/", 1000)
        .expect_err("visit cap");
    assert!(matches!(err, BrowseError::Limit(_)), "{err:?}");
    caps.browse_close_visit(visits[0]);
    let visit = caps
        .browse_open_visit("https://page.example/", 1000)
        .expect("a closed visit frees a slot");

    // Hold the one runtime thread busy with a request that never completes,
    // then fill the slot table: 256 unfinished/not-taken requests.
    let mut ids = Vec::new();
    for index in 0..MAX_BROWSE_REQUESTS {
        let url = format!("https://page.example/{index}");
        ids.push(caps.browse_start(visit, request(&url)).expect("under cap"));
    }
    let err = caps
        .browse_start(visit, request("https://page.example/over"))
        .expect_err("request cap");
    assert!(matches!(err, BrowseError::Limit(_)), "{err:?}");
    for id in ids {
        caps.browse_cancel(id);
    }
    let started = Instant::now();
    assert!(caps.browse_wait(5_000).expect("wait capped").is_empty());
    assert!(
        started.elapsed() < Duration::from_secs(3),
        "wait clamps a long timeout to its 1000 ms cap: {:?}",
        started.elapsed()
    );
    caps.browse_close_visit(visit);
    for visit in visits.into_iter().skip(1) {
        caps.browse_close_visit(visit);
    }
}
