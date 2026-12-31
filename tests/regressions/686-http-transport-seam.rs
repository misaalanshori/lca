//! Gh #686: outbound HTTP sits behind one transport trait, the capability gate
//! stays above it, and the registry no longer owns a second hyper stack.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code: a panic here is a failed assertion.

use std::path::Path;
use std::sync::{Arc, Mutex};

use lca_permissions::{
    Decision, GrantStore, PermissionPrompt, ProposalDiff, ScopeRoots, parse_net_pattern,
};
use lca_protocol::CapabilityError;
use lca_tools::transport::{
    AddressPolicy, BodySource, HttpTransport, OutboundRequest, OutboundResponse, TransportFuture,
};
use lca_tools::{Capabilities, CapabilityGrants};

struct Allow;
impl PermissionPrompt for Allow {
    fn ask(&mut self, _action: &lca_permissions::Action) -> Decision {
        Decision::Always
    }
    fn review_proposals(&mut self, _diff: &ProposalDiff) -> bool {
        false
    }
}

struct NoBody;
impl BodySource for NoBody {
    fn next_chunk(&mut self, _max: usize) -> TransportFuture<'_, Option<Vec<u8>>> {
        Box::pin(async { Ok(None) })
    }
}

struct CountingFake {
    starts: Mutex<usize>,
    policy: AddressPolicy,
}

impl HttpTransport for CountingFake {
    fn start(&self, _request: OutboundRequest) -> TransportFuture<'_, OutboundResponse> {
        *self.starts.lock().unwrap_or_else(|err| err.into_inner()) += 1;
        Box::pin(async {
            Ok(OutboundResponse {
                status: 200,
                headers: Default::default(),
                body: Box::new(NoBody),
            })
        })
    }

    fn address_policy(&self) -> AddressPolicy {
        self.policy
    }
}

fn engine(name: &str, grants: CapabilityGrants, fake: Arc<CountingFake>) -> Capabilities {
    let root = lca_testkit::scratch_path(&format!("regression-686-{name}"));
    let _ = std::fs::remove_dir_all(&root);
    for dir in ["workspace", "private", "config", "data", "tmp"] {
        std::fs::create_dir_all(root.join(dir)).expect("mkdir");
    }
    let mut caps = Capabilities::new(
        "probe",
        grants,
        ScopeRoots {
            workspace: root.join("workspace"),
            private: root.join("private"),
            home_config: root.join("config"),
            temp: root.join("tmp"),
            state_dir: root.join("data"),
        },
        Arc::new(Mutex::new(Allow)),
        Arc::new(Mutex::new(
            GrantStore::open(&root.join("grants.json")).expect("store"),
        )),
        root.join("workspace"),
        None,
    );
    caps.set_transport(fake);
    caps
}

// Verifies: gh #686 - the gate stays above the trait: a denied host reaches
// neither a counting fake's `start` nor a prompt in either request form.
#[test]
fn a_denied_host_never_reaches_the_transport_in_either_form() {
    let fake = Arc::new(CountingFake {
        starts: Mutex::new(0),
        policy: AddressPolicy::Pinned,
    });
    let grants = CapabilityGrants {
        net_declared: true,
        net: vec![parse_net_pattern("allowed.example").expect("pattern")],
        ..CapabilityGrants::default()
    };
    let caps = engine("denied", grants, fake.clone());
    let blocking = caps
        .net_request("GET", "https://denied.example/", &[], None)
        .expect_err("denied");
    assert!(
        matches!(blocking, CapabilityError::Permission(_)),
        "{blocking:?}"
    );
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("runtime");
    let awaited = runtime
        .block_on(caps.net_request_async(None, None, "GET", "https://denied.example/", &[], None))
        .expect_err("denied");
    assert!(
        matches!(awaited, CapabilityError::Permission(_)),
        "{awaited:?}"
    );
    assert_eq!(
        *fake.starts.lock().unwrap_or_else(|err| err.into_inner()),
        0,
        "no refused request reached the transport"
    );
}

// Verifies: gh #686 - the registry has no second hyper stack and the network
// path keeps one timer, so a port cannot quietly restore either.
#[test]
fn the_registry_has_no_hyper_client_and_the_network_path_has_one_timer() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    assert!(
        !root.join("crates/lca-registry/src/proxy.rs").exists(),
        "the registry's proxy copy is gone"
    );
    let manifest =
        std::fs::read_to_string(root.join("crates/lca-registry/Cargo.toml")).expect("cargo");
    for needle in ["hyper", "hyper-util", "hyper-rustls", "tower-service"] {
        assert!(
            !manifest.contains(needle),
            "lca-registry manifest still names {needle}"
        );
    }
    let mut timers = 0usize;
    let dir = root.join("crates/lca-tools/src/capabilities");
    fn walk(dir: &Path, timers: &mut usize) {
        for entry in std::fs::read_dir(dir).expect("read dir") {
            let path = entry.expect("entry").path();
            if path.is_dir() {
                walk(&path, timers);
            } else if path.extension().is_some_and(|ext| ext == "rs") {
                let text = std::fs::read_to_string(&path).expect("read");
                // Gh #688: the one timer helper now goes through `rt::timeout`.
                assert_eq!(
                    text.matches("tokio::time::timeout").count(),
                    0,
                    "{} still calls tokio's timer directly",
                    path.display()
                );
                *timers += text.matches("rt::timeout(").count();
            }
        }
    }
    walk(&dir, &mut timers);
    assert_eq!(timers, 1, "the network path has one timer helper");
}
