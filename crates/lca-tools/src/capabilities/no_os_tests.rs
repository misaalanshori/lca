//! Gh #687: the no-operating-system refusals, exercised natively through the
//! thread-local `platform::without_os()` switch so the wasm path runs in the
//! ordinary test suite.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code: a panic here is a failed assertion.

use super::Capabilities;
use super::serve_http::{self, SessionToken, StaticMounts};
use crate::platform;
use lca_permissions::{
    Decision, FsMode, GrantStore, OAuthSettings, PermissionPrompt, ProposalDiff, ScopeGrant,
    ScopeRoots,
};
use lca_protocol::CapabilityError;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

struct Counting {
    asked: Arc<AtomicUsize>,
}

impl PermissionPrompt for Counting {
    fn ask(&mut self, _action: &lca_permissions::Action) -> Decision {
        self.asked.fetch_add(1, Ordering::SeqCst);
        Decision::Once
    }
    fn review_proposals(&mut self, _diff: &ProposalDiff) -> bool {
        false
    }
}

fn engine(name: &str, grants: crate::CapabilityGrants) -> (Capabilities, Arc<AtomicUsize>) {
    let root = lca_testkit::scratch_path(name);
    let _ = std::fs::remove_dir_all(&root);
    for dir in ["project", "private", "config", "data", "tmp"] {
        std::fs::create_dir_all(root.join(dir)).expect("mkdir");
    }
    let asked = Arc::new(AtomicUsize::new(0));
    let cap = Capabilities::new(
        "probe",
        grants,
        ScopeRoots {
            workspace: root.join("project"),
            private: root.join("private"),
            home_config: root.join("config"),
            temp: root.join("tmp"),
            state_dir: root.join("data"),
        },
        Arc::new(Mutex::new(Counting {
            asked: asked.clone(),
        })),
        Arc::new(Mutex::new(
            GrantStore::open(&root.join("grants.json")).expect("store"),
        )),
        root.join("project"),
        None,
    );
    (cap, asked)
}

fn granting() -> crate::CapabilityGrants {
    crate::CapabilityGrants {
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
        ..crate::CapabilityGrants::default()
    }
}

// Verifies: gh #687 - a granted spawn and pty are refused with the
// permission-shaped error before any prompt, and each refusal is recorded once.
#[test]
fn a_granted_spawn_is_refused_before_anyone_is_asked() {
    let (cap, asked) = engine("no-os-granted-spawn", granting());
    let _no_os = platform::without_os();

    let before = cap.denial_count();
    let err = cap
        .process_spawn("git", &["status".into()], "workspace")
        .expect_err("no OS: the process cannot run");
    match &err {
        CapabilityError::Permission(text) => {
            assert_eq!(
                text, "this build cannot start programs; `git` did not run",
                "the guest sees the permission-shaped cause"
            );
        }
        other => panic!("expected Permission, got {other:?}"),
    }
    assert_eq!(asked.load(Ordering::SeqCst), 0, "nobody was asked");
    assert_eq!(cap.denial_count(), before + 1, "one refusal recorded");

    let before = cap.denial_count();
    let err = cap
        .pty_spawn("git", &[], "workspace", 24, 80)
        .expect_err("no OS: the pty cannot run");
    assert!(
        matches!(&err, CapabilityError::Permission(text) if text.contains("cannot start programs") && text.contains("`git` did not run")),
        "{err:?}"
    );
    assert_eq!(
        asked.load(Ordering::SeqCst),
        0,
        "nobody was asked for the pty"
    );
    assert_eq!(cap.denial_count(), before + 1, "one pty refusal recorded");
}

// Verifies: gh #687 - an ungranted spawn is still a denial first, not the
// platform refusal, and nothing is asked.
#[test]
fn an_ungranted_spawn_is_still_a_denial_first() {
    let (cap, asked) = engine("no-os-ungranted-spawn", crate::CapabilityGrants::default());
    let _no_os = platform::without_os();

    let before = cap.denial_count();
    let err = cap
        .process_spawn("git", &[], "workspace")
        .expect_err("ungranted");
    assert!(
        matches!(err, CapabilityError::NotGranted(ref text) if text.contains("process")),
        "{err:?}"
    );
    assert_eq!(asked.load(Ordering::SeqCst), 0);
    assert_eq!(cap.denial_count(), before + 1);

    let err = cap
        .pty_spawn("git", &[], "workspace", 24, 80)
        .expect_err("ungranted");
    assert!(
        matches!(err, CapabilityError::NotGranted(ref text) if text.contains("pty")),
        "{err:?}"
    );
}

// Verifies: gh #687 - oauth_begin refuses after grant and path checks, names
// the missing listener, records one refusal, and leaves no flow to await.
#[test]
fn a_sign_in_that_cannot_listen_says_so() {
    let (cap, asked) = engine("no-os-oauth", granting());
    let _no_os = platform::without_os();

    let before = cap.denial_count();
    let err = cap
        .oauth_begin("/callback", "state")
        .expect_err("no listener can bind");
    assert!(
        matches!(&err, CapabilityError::Permission(text) if text == "this build cannot listen for a sign-in callback"),
        "{err:?}"
    );
    assert_eq!(cap.denial_count(), before + 1, "one refusal recorded");
    assert_eq!(
        asked.load(Ordering::SeqCst),
        0,
        "no prompt in a listener refusal"
    );
    assert!(cap.oauth_begun().is_empty(), "no flow was registered");
    let await_err = cap.oauth_await(0).expect_err("no flow exists");
    assert!(
        matches!(&await_err, CapabilityError::NotFound(text) if text.contains("unknown oauth flow")),
        "{await_err:?}"
    );
}

// Verifies: gh #687 - serve-http::bind refuses by name without binding or
// spawning an accept thread; its caller can report the degradation and keep
// running.
#[test]
fn a_listener_that_cannot_bind_leaves_the_session_running() {
    let _no_os = platform::without_os();
    let source = Arc::new(StaticMounts::new(Vec::new()));
    let token = SessionToken::from_known("test-token");
    let err = serve_http::bind(source, token).expect_err("no port can bind");
    assert!(
        matches!(&err, CapabilityError::Permission(text) if text == "this build cannot open a port"),
        "{err:?}"
    );
}

// Verifies: gh #687 - a page-installed browser opener still opens links when
// the host build cannot launch a browser itself; the fallback names the copy
// action.
#[test]
fn a_page_can_still_open_links_with_an_installed_opener() {
    let (cap, _asked) = engine("no-os-browser-opener", granting());
    let _no_os = platform::without_os();
    cap.set_browser_opener(Some(Arc::new(|_url| Ok(()))));
    cap.oauth_open("https://example.com/")
        .expect("the installed opener opens the link");
    cap.set_browser_opener(None);
    let err = cap
        .oauth_open("https://example.com/")
        .expect_err("no launcher exists on this build");
    assert!(
        matches!(&err, CapabilityError::Io(text) if text == "this build cannot open a browser; copy the link instead"),
        "{err:?}"
    );
}
