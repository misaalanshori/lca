//! Gh #733: an unusable proxy stops the request instead of silently connecting
//! directly, and encoded proxy passwords are decoded before they are sent.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code: a panic here is a failed assertion.

use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use lca_permissions::{
    Decision, GrantStore, PermissionPrompt, ProposalDiff, ScopeRoots, parse_local_pattern,
};
use lca_protocol::CapabilityError;
use lca_testkit::{LoopbackResponse, LoopbackServer};
use lca_tools::{Capabilities, CapabilityGrants, Proxies};

struct Allow;

impl PermissionPrompt for Allow {
    fn ask(&mut self, _action: &lca_permissions::Action) -> Decision {
        Decision::Always
    }
    fn review_proposals(&mut self, _diff: &ProposalDiff) -> bool {
        false
    }
}

struct Sandbox {
    root: PathBuf,
}

impl Sandbox {
    fn new(name: &str) -> Sandbox {
        let root = lca_testkit::scratch_path(&format!("regression-733-{name}"));
        let _ = std::fs::remove_dir_all(&root);
        for dir in ["workspace", "private", "config", "tmp", "data"] {
            std::fs::create_dir_all(root.join(dir)).expect("mkdir");
        }
        Sandbox { root }
    }

    fn caps(&self) -> Capabilities {
        Capabilities::new(
            "probe",
            CapabilityGrants {
                net_local: vec![parse_local_pattern("127.0.0.1").expect("loopback pattern")],
                ..CapabilityGrants::default()
            },
            ScopeRoots {
                workspace: self.root.join("workspace"),
                private: self.root.join("private"),
                home_config: self.root.join("config"),
                temp: self.root.join("tmp"),
                state_dir: self.root.join("data"),
            },
            Arc::new(Mutex::new(Allow)),
            Arc::new(Mutex::new(
                GrantStore::open(&self.root.join("grants.json")).expect("store"),
            )),
            self.root.join("workspace"),
            None,
        )
    }
}

fn lookup(pairs: Vec<(&'static str, String)>) -> Proxies {
    Proxies::from_lookup(move |name| {
        pairs
            .iter()
            .find(|(key, _)| *key == name)
            .map(|(_, value)| value.clone())
    })
}

fn read_body(caps: &Capabilities, handle: u32) -> String {
    let mut out = Vec::new();
    while let Some(chunk) = caps.net_read_body(handle, 4096).expect("body chunk") {
        out.extend_from_slice(&chunk);
    }
    String::from_utf8_lossy(&out).into_owned()
}

// Verifies: gh #733 - an unsupported or unreadable proxy never falls back to a
// direct connection; the error names the variable and the target is untouched.
#[test]
fn an_unsupported_proxy_never_falls_back_to_a_direct_connection() {
    let target = LoopbackServer::refusing();
    let url = format!("{}/probe", target.url());
    for value in [
        "https://proxy.example:8443",
        "socks5://proxy.example:1080",
        "proxy:80a",
    ] {
        let sandbox = Sandbox::new("unusable");
        let mut caps = sandbox.caps();
        caps.set_proxies(lookup(vec![("HTTP_PROXY", value.to_string())]));
        let err = caps
            .net_request("GET", &url, &[], None)
            .expect_err("an unusable proxy must stop the request");
        assert!(matches!(err, CapabilityError::Invalid(_)), "{err:?}");
        let text = err.to_string();
        assert!(text.contains("HTTP_PROXY"), "{value}: {text}");
        assert!(!text.contains("s3cret"), "{text}");
    }
    assert_eq!(target.hits(), 0, "nothing connected to the target");
}

// Verifies: gh #733 - a NO_PROXY host still connects even beside an unusable
// proxy variable.
#[test]
fn a_no_proxy_host_still_connects() {
    let target = LoopbackServer::start(|_| LoopbackResponse::text("direct"));
    let sandbox = Sandbox::new("bypass");
    let mut caps = sandbox.caps();
    caps.set_proxies(lookup(vec![
        (
            "HTTP_PROXY",
            "socks5://user:s3cret@proxy.example:1080".to_string(),
        ),
        ("NO_PROXY", "127.0.0.1".to_string()),
    ]));
    let handle = caps
        .net_request("GET", &format!("{}/probe", target.url()), &[], None)
        .expect("a NO_PROXY host reaches the target");
    assert_eq!(read_body(&caps, handle), "direct");
    caps.net_close_response(handle).expect("close");
    assert!(target.hits() >= 1, "the target was reached");
}

// Verifies: gh #733 - a percent-encoded password is decoded before the proxy
// sees the Proxy-Authorization header.
#[test]
fn an_encoded_proxy_password_is_decoded() {
    let proxy = LoopbackServer::start(|request| {
        if request.header("proxy-authorization") == Some("Basic dXNlcjpwQHNz") {
            LoopbackResponse::text("proxied")
        } else {
            LoopbackResponse::new(407, "text/plain", "proxy auth required")
        }
    });
    let sandbox = Sandbox::new("encoded-password");
    let mut caps = sandbox.caps();
    let proxy_url = format!("http://user:p%40ss@127.0.0.1:{}", proxy.port());
    caps.set_proxies(lookup(vec![("HTTP_PROXY", proxy_url)]));
    let handle = caps
        .net_request("GET", "http://127.0.0.1:1/archive", &[], None)
        .expect("the proxied request completes");
    assert_eq!(
        caps.net_response_status(handle).expect("status"),
        200,
        "the proxy accepted the decoded credentials"
    );
    assert_eq!(read_body(&caps, handle), "proxied");
    caps.net_close_response(handle).expect("close");
    let requests = proxy.requests();
    assert_eq!(requests.len(), 1);
    assert_eq!(
        requests[0].header("proxy-authorization"),
        Some("Basic dXNlcjpwQHNz")
    );
}

// Verifies: gh #733 - no error, Debug output or doctor line carries the
// password or the raw proxy value.
#[test]
fn no_text_contains_the_password() {
    let good = lookup(vec![(
        "HTTP_PROXY",
        "http://user:s3cret@proxy.example:3128".to_string(),
    )]);
    let described = good.describe("http");
    assert!(described.contains("with credentials"), "{described}");
    let debug = format!("{good:?}");
    assert!(
        debug.contains("<set>"),
        "Debug names the credential as set: {debug}"
    );
    assert!(!debug.contains("s3cret"), "{debug}");
    assert!(!described.contains("s3cret"));

    let bad = lookup(vec![(
        "HTTP_PROXY",
        "socks5://user:s3cret@proxy.example:1080".to_string(),
    )]);
    let err = bad
        .endpoint_for("http", "target.example", 80)
        .expect_err("the unusable value errors");
    let rendered = format!("{err} {bad:?} {}", bad.describe("http"));
    assert!(!rendered.contains("s3cret"), "{rendered}");
    assert!(!rendered.contains("proxy.example"), "{rendered}");
}
