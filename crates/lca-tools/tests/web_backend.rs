#![allow(missing_docs)] // cfg-off on native leaves an empty test crate
#![cfg(target_arch = "wasm32")]
//! Gh #687: on wasm every unsupported surface refuses by name and never traps.
//! These rows run under wasmtime via `scripts/web-test.sh` once #688 adds
//! `lca-tools` to the portable test list.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code: a panic here is a failed assertion.

use std::sync::{Arc, Mutex};

use lca_permissions::{
    Decision, FsMode, GrantStore, OAuthSettings, PermissionPrompt, ProposalDiff, ScopeGrant,
    ScopeRoots,
};
use lca_protocol::CapabilityError;
use lca_tools::serve_http::{self, SessionToken, StaticMounts};
use lca_tools::{Capabilities, CapabilityGrants};

struct Ask;

impl PermissionPrompt for Ask {
    fn ask(&mut self, _action: &lca_permissions::Action) -> Decision {
        panic!("a build that cannot run the program must never ask about it");
    }
    fn review_proposals(&mut self, _diff: &ProposalDiff) -> bool {
        false
    }
}

fn engine(name: &str, grants: CapabilityGrants) -> Capabilities {
    let root =
        lca_protocol::temp_root().join(format!("lca-687-{name}-{}", lca_protocol::instance_id()));
    for dir in ["workspace", "private", "config", "data", "tmp"] {
        std::fs::create_dir_all(root.join(dir)).expect("mkdir");
    }
    Capabilities::new(
        "probe",
        grants,
        ScopeRoots {
            workspace: root.join("workspace"),
            private: root.join("private"),
            home_config: root.join("config"),
            temp: root.join("tmp"),
            state_dir: root.join("data"),
        },
        Arc::new(Mutex::new(Ask)),
        Arc::new(Mutex::new(
            GrantStore::open(&root.join("grants.json")).expect("store"),
        )),
        root.join("workspace"),
        None,
    )
}

fn granting() -> CapabilityGrants {
    CapabilityGrants {
        process: true,
        pty: true,
        oauth: Some(OAuthSettings {
            redirect_path: "/callback".to_string(),
            timeout_seconds: 30,
        }),
        fs_declared: true,
        fs: vec![ScopeGrant {
            scope: "workspace",
            mode: FsMode::ReadWrite,
        }],
        ..CapabilityGrants::default()
    }
}

// Verifies: gh #687 - a granted process spawn on wasm is refused by name with
// the permission-shaped error and never traps.
#[test]
fn a_granted_spawn_is_refused_by_name_and_never_traps() {
    let cap = engine("spawn", granting());
    let err = cap
        .process_spawn("git", &["status".into()], "workspace")
        .expect_err("no process can spawn on wasm");
    match err {
        CapabilityError::Permission(text) => {
            assert_eq!(text, "this build cannot start programs; `git` did not run");
        }
        other => panic!("expected Permission, got {other:?}"),
    }
}

// Verifies: gh #687 - pty, listener bind, link open and the OAuth listener all
// refuse by name on wasm, without spawning a thread or opening a port.
#[test]
fn a_pty_a_listener_and_a_link_are_refused_and_never_trap() {
    let cap = engine("surfaces", granting());
    let err = cap
        .pty_spawn("git", &[], "workspace", 24, 80)
        .expect_err("no pty on wasm");
    assert!(
        matches!(&err, CapabilityError::Permission(text) if text.contains("`git` did not run")),
        "{err:?}"
    );

    let err = serve_http::bind(
        Arc::new(StaticMounts::new(Vec::new())),
        SessionToken::from_known("wasm-token"),
    )
    .expect_err("no listener on wasm");
    assert!(
        matches!(&err, CapabilityError::Permission(text) if text == "this build cannot open a port"),
        "{err:?}"
    );

    let err = lca_tools::open_url("https://example.com/").expect_err("no browser on wasm");
    assert_eq!(
        err.to_string(),
        "this build cannot open a browser; copy the link instead"
    );

    let err = cap
        .oauth_begin("/callback", "state")
        .expect_err("no callback listener on wasm");
    assert!(
        matches!(&err, CapabilityError::Permission(text) if text == "this build cannot listen for a sign-in callback"),
        "{err:?}"
    );
}

// Verifies: gh #688 - the rt helpers the turn path uses (fs, sleep, timeout,
// blocking) work on wasm32-wasip2 through the single-thread executor.
#[test]
fn rt_fs_and_timers_work_on_wasm() {
    let root =
        lca_protocol::temp_root().join(format!("lca-688-rt-{}", lca_protocol::instance_id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).expect("mkdir");
    let path = root.join("file");
    let created = lca_tools::rt::block_on(lca_tools::rt::fs::create_new(&path, b"hi"));
    assert!(created.expect("create"));
    let created_again = lca_tools::rt::block_on(lca_tools::rt::fs::create_new(&path, b"no"));
    assert!(!created_again.expect("create again"));
    let bytes = lca_tools::rt::block_on(lca_tools::rt::fs::read(&path)).expect("read");
    assert_eq!(bytes, b"hi");
    let items = lca_tools::rt::block_on(lca_tools::rt::fs::read_dir(&root)).expect("list");
    assert_eq!(items.len(), 1);
    assert_eq!(items[0].name, "file");
    assert!(!items[0].is_dir);
    lca_tools::rt::block_on(lca_tools::rt::sleep(std::time::Duration::from_millis(1)));
    let timed = lca_tools::rt::block_on(lca_tools::rt::timeout(
        std::time::Duration::from_millis(2),
        std::future::pending::<()>(),
    ));
    assert_eq!(timed, Err(lca_tools::rt::Elapsed));
    let work = lca_tools::rt::block_on(lca_tools::rt::blocking(|| 3u8));
    assert_eq!(work.expect("blocking"), 3);
    let _ = std::fs::remove_dir_all(&root);
}
