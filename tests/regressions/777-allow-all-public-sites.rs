//! Gh #777: "allow all public sites" with one answer, for this project or
//! everywhere (ADR-0063, FR-PERM-32..34).
//!
//! These rows pin the cross-layer contract: the two answers cover only
//! public-site questions, local hosts and deny rules still win, the choice is
//! per scope and never read from project files, `--allow-host public-sites`
//! covers one run, the CLI lists and removes it, and the SDK's answer counts
//! only where it applies. The prompt rendering/keys live beside their widget
//! (`lca-ui` chat_modal_shell_tests), the store table beside its crate
//! (`lca-permissions` tests/public_sites.rs), and the `/permissions` and
//! `/grants` command rows in `lca-cli` unit tests.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code: a panic here is a failed assertion.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use lca_permissions::{
    Action, Decision, GrantStore, PUBLIC_SITES, PermissionPrompt, ProposalDiff, PublicSitesScope,
    RuleDecision, RuleScope,
};

struct Fixed {
    decision: Decision,
    asked: Vec<String>,
}

impl Fixed {
    fn new(decision: Decision) -> Self {
        Fixed {
            decision,
            asked: Vec::new(),
        }
    }
}

impl PermissionPrompt for Fixed {
    fn ask(&mut self, action: &Action) -> Decision {
        self.asked.push(action.display());
        self.decision
    }
    fn review_proposals(&mut self, _diff: &ProposalDiff) -> bool {
        false
    }
}

fn scratch(name: &str) -> (PathBuf, PathBuf, PathBuf) {
    let root = lca_testkit::scratch_path(&format!("reg777-{name}"));
    let _ = std::fs::remove_dir_all(&root);
    let project = root.join("project-a");
    let other = root.join("project-b");
    std::fs::create_dir_all(&project).expect("mkdir a");
    std::fs::create_dir_all(&other).expect("mkdir b");
    (root, project, other)
}

fn public(host: &str) -> Action {
    Action::Net {
        host: host.to_string(),
        public_site: true,
    }
}

// Verifies: FR-PERM-32, FR-PERM-33 (gh #777) - the project answer covers this
// project's public sites only; local hosts still ask, a deny rule still wins,
// and a non-public question gets a refusal.
#[test]
fn a_public_site_question_offers_allow_all_public_sites_for_the_project() {
    let (root, project, other) = scratch("project");
    let store = Mutex::new(GrantStore::open(&root.join("grants.json")).expect("open"));
    let action = public("docs.example.com");
    let mut prompt = Fixed::new(Decision::PublicSites(PublicSitesScope::Project));
    let outcome = lca_permissions::authorize(&store, &project, &action, None, &mut prompt, None)
        .expect("authorize");
    assert!(outcome.allowed && outcome.prompted);
    assert_eq!(outcome.stored_pattern.as_deref(), Some(PUBLIC_SITES));
    assert!(!outcome.denied_by_rule);
    {
        let guard = store.lock().unwrap();
        assert!(guard.is_allowed(&project, &action), "same project silent");
        assert!(
            !guard.is_allowed(&other, &action),
            "other project still asks"
        );
        assert_eq!(guard.public_sites(&project), vec![RuleScope::Project]);
    }

    // Local hosts are never covered: not localhost, an address, nor .local.
    for host in ["localhost", "127.0.0.1", "printer.local"] {
        let local = Action::Net {
            host: host.to_string(),
            public_site: false,
        };
        assert!(
            !store.lock().unwrap().is_allowed(&project, &local),
            "{host} still asks"
        );
    }

    // A non-public question sending the public-sites answer is a refusal.
    let shell = Action::Shell {
        command: "echo hi".to_string(),
        cwd: other.clone(),
    };
    let mut wrong = Fixed::new(Decision::PublicSites(PublicSitesScope::Project));
    let refused = lca_permissions::authorize(&store, &other, &shell, None, &mut wrong, None)
        .expect("authorize");
    assert!(!refused.allowed, "a non-public question ignores the answer");
    assert!(
        store.lock().unwrap().public_sites(&other).is_empty(),
        "and stores nothing for it"
    );

    // A deny rule beats the saved choice.
    store
        .lock()
        .unwrap()
        .add_rule(
            &project,
            RuleScope::Project,
            RuleDecision::Deny,
            "docs.example.com",
        )
        .expect("deny rule");
    let mut again = Fixed::new(Decision::PublicSites(PublicSitesScope::Project));
    let denied = lca_permissions::authorize(&store, &project, &action, None, &mut again, None)
        .expect("authorize");
    assert!(!denied.allowed && denied.denied_by_rule, "deny rule wins");
    let _ = std::fs::remove_dir_all(&root);
}

// Verifies: FR-PERM-32, FR-PERM-33 (gh #777) - the everywhere answer covers
// public sites in every project and survives a restart; local hosts still ask
// and a deny rule still wins.
#[test]
fn a_public_site_question_offers_allow_all_public_sites_everywhere() {
    let (root, project, other) = scratch("everywhere");
    let path = root.join("grants.json");
    let store = Mutex::new(GrantStore::open(&path).expect("open"));
    let action = public("docs.example.com");
    let mut prompt = Fixed::new(Decision::PublicSites(PublicSitesScope::Everywhere));
    let outcome = lca_permissions::authorize(&store, &project, &action, None, &mut prompt, None)
        .expect("authorize");
    assert!(outcome.allowed && outcome.prompted);
    assert_eq!(outcome.stored_pattern.as_deref(), Some(PUBLIC_SITES));
    {
        let guard = store.lock().unwrap();
        assert!(guard.is_allowed(&project, &action));
        assert!(
            guard.is_allowed(&other, &action),
            "every project is covered"
        );
        assert_eq!(guard.public_sites(&other), vec![RuleScope::Global]);
    }
    let reopened = GrantStore::open(&path).expect("reopen");
    assert!(
        reopened.is_allowed(&other, &action),
        "the everywhere choice persists across a restart"
    );
    for host in ["localhost", "192.168.1.1", "printer.local"] {
        let local = Action::Net {
            host: host.to_string(),
            public_site: false,
        };
        assert!(!reopened.is_allowed(&project, &local), "{host} still asks");
    }
    // A deny rule for the project's host still wins over the global choice.
    let mut scoped = reopened;
    scoped
        .add_rule(
            &project,
            RuleScope::Project,
            RuleDecision::Deny,
            "docs.example.com",
        )
        .expect("deny rule");
    assert!(!scoped.is_allowed(&project, &action));
    assert!(
        scoped.is_allowed(&other, &action),
        "the deny rule is project-scoped"
    );
    let _ = std::fs::remove_dir_all(&root);
}

// Verifies: FR-PERM-32/34 (gh #777) - session/project/global storage, the old
// file shape still opens (format 2), `clear_session_rules`, the flag attaches
// the word to the session, and no project config key can switch it on.
#[test]
fn the_public_sites_choice_is_kept_per_scope_and_never_read_from_project_files() {
    let (root, project, other) = scratch("scopes");
    let path = root.join("grants.json");
    // An older file without the top-level net_patterns field opens as "off".
    let project_key = lca_permissions::canonical_key(&project);
    let old = serde_json::json!({
        "version": 2,
        "rules": {"allow": [], "deny": []},
        "projects": { project_key: { "trusted": false, "net_patterns": [] } }
    });
    std::fs::write(&path, serde_json::to_vec_pretty(&old).expect("json")).expect("write old");
    let mut store = GrantStore::open(&path).expect("old store opens");
    assert!(store.public_sites(&project).is_empty());
    let action = public("docs.example.com");

    // Session scope: this project only, lost on reopen.
    store
        .allow_public_sites(&project, RuleScope::Session)
        .expect("session");
    assert!(store.is_allowed(&project, &action));
    assert!(!store.is_allowed(&other, &action));
    let reopened = GrantStore::open(&path).expect("reopen");
    assert!(
        reopened.public_sites(&project).is_empty(),
        "session never persists"
    );

    // Project scope survives reopen, stays in this project; global covers both.
    store
        .allow_public_sites(&project, RuleScope::Project)
        .expect("project");
    let mut reopened = GrantStore::open(&path).expect("reopen");
    assert!(reopened.is_allowed(&project, &action));
    assert!(!reopened.is_allowed(&other, &action));
    reopened
        .allow_public_sites(&project, RuleScope::Global)
        .expect("global");
    let written: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&path).expect("read")).expect("json");
    assert_eq!(written["version"], 2, "the format number stays 2");
    assert!(
        written["net_patterns"]
            .as_array()
            .is_some_and(|rows| rows.iter().any(|row| row == PUBLIC_SITES)),
        "global choice lives in the top-level net_patterns: {written}"
    );
    #[derive(serde::Deserialize)]
    struct OlderStore {
        version: u32,
    }
    let older: OlderStore =
        serde_json::from_slice(&std::fs::read(&path).expect("read")).expect("v0.7-shaped parse");
    assert_eq!(older.version, 2);

    // clear_session_rules drops the session choice too.
    let mut store = GrantStore::open(&path).expect("reopen");
    store
        .allow_public_sites(&project, RuleScope::Session)
        .expect("session");
    assert!(store.public_sites(&project).contains(&RuleScope::Session));
    store.clear_session_rules();
    assert!(!store.public_sites(&project).contains(&RuleScope::Session));

    // The flag's word attaches to the session set (delegates inherit it).
    let mut fresh = GrantStore::open(&root.join("other.json")).expect("open");
    fresh
        .attach_session_net_pattern(&project, PUBLIC_SITES)
        .expect("the word is accepted by attach_session_net_pattern");
    assert!(fresh.is_allowed(&project, &action));
    assert!(
        !fresh.is_allowed(&other, &action),
        "session keyed by project"
    );
    assert_eq!(
        fresh.public_sites(&project),
        vec![RuleScope::Session],
        "the word is not stored as a host pattern"
    );
    assert!(fresh.net_patterns(&project).is_empty());

    // A project file has no key for it: a trusted project config naming one
    // is refused, an untrusted project config is inert.
    assert!(
        lca_config::KNOWN_KEYS
            .iter()
            .all(|key| !key.contains("public_sites") && !key.contains("public-sites")),
        "no config key exists for the choice"
    );
    let config_path = root.join("project-config.toml");
    std::fs::write(&config_path, "permissions.public_sites = true\n").expect("write");
    let err = lca_config::Config::load(&lca_config::LoadInput {
        project_file: Some(config_path.clone()),
        trusted: true,
        user_file: None,
        flags: BTreeMap::new(),
        env: BTreeMap::new(),
        headless: false,
    })
    .expect_err("a trusted project file cannot set a nonexistent key");
    assert!(
        err.to_string().contains("permissions.public_sites"),
        "the refusal names the key: {err}"
    );
    let _ = lca_config::Config::load(&lca_config::LoadInput {
        project_file: Some(config_path),
        trusted: false,
        ..Default::default()
    })
    .expect("an untrusted project file is ignored");
    let _ = std::fs::remove_dir_all(&root);
}

fn binary() -> Option<PathBuf> {
    let manifest = Path::new(env!("CARGO_MANIFEST_DIR"));
    ["target/debug/lca", "target/release/lca"]
        .iter()
        .map(|relative| manifest.join(relative))
        .find(|path| path.is_file())
}

// Verifies: FR-PERM-32 (gh #777) - `lca permissions list` shows
// `[scope] allow public-sites` and `remove` removes it; the store removal per
// scope is what `/grants`, `/permissions` and the CLI share.
#[test]
fn the_public_sites_choice_is_removable_from_grants_permissions_and_the_cli() {
    let (root, project, _other) = scratch("cli");
    let grants_path = root.join("home/.lca/grants.json");
    std::fs::create_dir_all(grants_path.parent().expect("parent")).expect("mkdir");
    let mut store = GrantStore::open(&grants_path).expect("open");
    store
        .allow_public_sites(&project, RuleScope::Project)
        .expect("project");
    store
        .allow_public_sites(&project, RuleScope::Global)
        .expect("global");
    drop(store);

    // The store-level removal (`/grants` rows and `/permissions` share it).
    let mut store = GrantStore::open(&grants_path).expect("reopen");
    assert!(
        store
            .remove_public_sites(&project, RuleScope::Project)
            .expect("remove project")
    );
    assert!(
        !store
            .remove_public_sites(&project, RuleScope::Project)
            .expect("already gone")
    );
    assert_eq!(store.public_sites(&project), vec![RuleScope::Global]);

    let Some(binary) = binary() else {
        eprintln!("skip: the lca binary is not built in this run (harness-absence rule)");
        let _ = std::fs::remove_dir_all(&root);
        return;
    };
    let run = |args: &[&str]| {
        let out = std::process::Command::new(&binary)
            .args(args)
            .current_dir(&project)
            .env("HOME", root.join("home"))
            .env("USERPROFILE", root.join("home"))
            .env("XDG_DATA_HOME", root.join("home/.lca"))
            .env("APPDATA", root.join("home/.lca"))
            .env("LOCALAPPDATA", root.join("home/.lca"))
            .env("LCA_UPDATE_CHECK", "false")
            .output()
            .expect("run lca");
        (
            String::from_utf8_lossy(&out.stdout).into_owned(),
            String::from_utf8_lossy(&out.stderr).into_owned(),
            out.status.code().unwrap_or(-1),
        )
    };
    let (stdout, stderr, code) = run(&["permissions", "list"]);
    assert_eq!(code, 0, "stdout: {stdout}\nstderr: {stderr}");
    assert!(
        stdout.contains("[global] allow public-sites"),
        "global row listed: {stdout}"
    );
    let (stdout, stderr, code) = run(&[
        "permissions",
        "remove",
        "--scope",
        "global",
        "allow",
        "public-sites",
    ]);
    assert_eq!(code, 0, "stdout: {stdout}\nstderr: {stderr}");
    assert!(
        stdout.contains("removed") && stdout.contains("public-sites"),
        "removal reported: {stdout}"
    );
    let (stdout, _, code) = run(&["permissions", "list"]);
    assert_eq!(code, 0);
    assert!(
        !stdout.contains("public-sites"),
        "the removed choice is gone: {stdout}"
    );
    let (_, stderr, code) = run(&[
        "permissions",
        "remove",
        "--scope",
        "project",
        "deny",
        "public-sites",
    ]);
    assert_eq!(code, 2, "deny public-sites is refused: {stderr}");
    assert!(
        stderr.contains("public-sites can be allowed or removed"),
        "the named refusal: {stderr}"
    );
    let _ = std::fs::remove_dir_all(&root);
}

struct Recording {
    answer: Decision,
    asked: Arc<Mutex<Vec<String>>>,
}

impl PermissionPrompt for Recording {
    fn ask(&mut self, action: &Action) -> Decision {
        self.asked.lock().expect("asked").push(action.display());
        self.answer
    }
    fn review_proposals(&mut self, _diff: &ProposalDiff) -> bool {
        false
    }
}

// Verifies: FR-PERM-32/33 (gh #777) - `--allow-host public-sites` is the
// session choice: a public fetch goes through with no question and is not
// persisted, while a fresh run (and another project) asks again.
#[test]
fn allow_host_public_sites_covers_public_sites_for_the_run_only() {
    let (root, project, other) = scratch("allow-host");
    for dir in ["private", "config", "data", "tmp"] {
        std::fs::create_dir_all(root.join(dir)).expect("mkdir");
    }
    let mut store = GrantStore::open(&root.join("grants.json")).expect("store");
    store
        .attach_session_net_pattern(&project, PUBLIC_SITES)
        .expect("flag word attaches");
    let asked = Arc::new(Mutex::new(Vec::new()));
    let prompt = Arc::new(Mutex::new(Recording {
        answer: Decision::Denied,
        asked: asked.clone(),
    }));
    let launch = |store: GrantStore, project: &Path| {
        let caps = lca_tools::Capabilities::new(
            "webfetch",
            lca_tools::CapabilityGrants {
                net_declared: true,
                ..Default::default()
            },
            lca_permissions::ScopeRoots {
                workspace: project.to_path_buf(),
                private: root.join("private"),
                home_config: root.join("config"),
                temp: root.join("tmp"),
                state_dir: root.join("data"),
            },
            prompt.clone(),
            Arc::new(Mutex::new(store)),
            project.to_path_buf(),
            None,
        );
        caps
    };
    let caps = launch(store, &project);
    let err = caps
        .net_request_asking("GET", "https://docs.invalid/", &[], None)
        .expect_err("the reserved name does not resolve");
    assert!(
        asked.lock().unwrap().is_empty(),
        "no question while the session choice is on"
    );
    assert!(
        err.to_string().contains("cannot resolve"),
        "the fetch got past consent to the name lookup: {err}"
    );

    // A fresh store (the next run) has no session choice: the same question
    // asks again, and the project-keyed session choice does not cover another.
    let fresh = launch(
        GrantStore::open(&root.join("grants.json")).expect("fresh store"),
        &project,
    );
    let refused = fresh
        .net_request_asking("GET", "https://docs.invalid/", &[], None)
        .expect_err("a new run asks again");
    assert!(
        refused.to_string().contains("matches no granted"),
        "the new run reaches the question and is denied: {refused}"
    );
    assert_eq!(
        asked.lock().unwrap().len(),
        1,
        "the new run asked once for the public host"
    );
    let _ = other;
    let _ = std::fs::remove_dir_all(&root);
}

// Verifies: gh #777 - the SDK callback returning `PublicSites` for a
// non-public question is a refusal (nothing runs, nothing is granted).
#[tokio::test]
async fn the_sdk_callback_public_sites_answer_counts_only_for_a_public_site() {
    let seen = Arc::new(Mutex::new(Vec::new()));
    let sink = seen.clone();
    let provider = lca_testkit::FakeProvider::builder()
        .turn(|t| {
            t.tool_call("shell", r#"{"command":"echo hi"}"#)
                .usage(lca_testkit::fake_usage(10, 10, 0, 10))
        })
        .turn(|t| t.text("done").usage(lca_testkit::fake_usage(20, 5, 10, 0)))
        .build();
    let root = lca_testkit::scratch_path("reg777-sdk");
    let _ = std::fs::remove_dir_all(&root);
    let cwd = root.join("project");
    let data = root.join("data");
    std::fs::create_dir_all(&cwd).expect("mkdir");
    std::fs::create_dir_all(&data).expect("mkdir");
    let session = lca_sdk::Session::create(cwd.clone(), data.clone(), Arc::new(provider), "")
        .expect("session")
        .with_permission_prompt(move |action: String| {
            sink.lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .push(action);
            Decision::PublicSites(PublicSitesScope::Project)
        });
    let mut events = session.subscribe();
    let outcome = session.send("run it").await;
    assert_eq!(outcome.status, lca_protocol::TurnStatus::Ok);
    assert!(
        seen.lock()
            .unwrap()
            .iter()
            .any(|action| action.contains("echo hi")),
        "the callback saw the shell question: {:?}",
        seen.lock().unwrap()
    );
    let mut denied = false;
    let mut ran = false;
    while let Ok(event) = events.try_recv() {
        if let lca_protocol::TurnEvent::ToolFinished(result) = event {
            if result.status == lca_protocol::ToolResultStatus::Denied {
                denied = true;
            }
            if result.status == lca_protocol::ToolResultStatus::Ok {
                ran = true;
            }
        }
    }
    assert!(denied && !ran, "the non-public question refused the answer");
    let store = GrantStore::open(&data.join("grants.json")).expect("store");
    assert!(
        store.public_sites(&cwd).is_empty(),
        "the SDK answer stored nothing for a non-public question"
    );
    let _ = std::fs::remove_dir_all(&root);
}
