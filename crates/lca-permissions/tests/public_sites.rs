//! "Allow all public sites" (gh #777, FR-PERM-32..34): the choice is kept per
//! scope and covers only public-site questions; a deny rule still wins, a
//! non-public question is not covered, and a store written by this version
//! keeps format number 2 so older builds ignore the field safely.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code: a panic here is a failed assertion.

use std::sync::Mutex;

use lca_permissions::{
    Action, Decision, GrantStore, PUBLIC_SITES, PermissionPrompt, ProposalDiff, PublicSitesScope,
    RuleDecision, RuleScope,
};

struct Answering(Decision);

impl PermissionPrompt for Answering {
    fn ask(&mut self, _action: &Action) -> Decision {
        self.0
    }

    fn review_proposals(&mut self, _diff: &ProposalDiff) -> bool {
        false
    }
}

fn scratch(name: &str) -> (std::path::PathBuf, std::path::PathBuf, std::path::PathBuf) {
    let root = lca_testkit::scratch_path(&format!("lca-public-sites-{name}"));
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

// Verifies: FR-PERM-32, FR-PERM-33 (gh #777) - the choice covers public sites
// in its own scope only; a second project asks until global is chosen, and
// only the global/project choices survive a reopen.
#[test]
fn the_choice_covers_public_sites_in_its_scope() {
    let (root, project, other) = scratch("scope");
    let path = root.join("grants.json");
    let mut store = GrantStore::open(&path).expect("open");
    let host = "docs.example.com";
    assert!(!store.is_allowed(&project, &public(host)));

    // Session: this project only, lost on reopen.
    store
        .allow_public_sites(&project, RuleScope::Session)
        .expect("session allow");
    assert!(store.is_allowed(&project, &public(host)));
    assert!(
        !store.is_allowed(&other, &public(host)),
        "other project asks"
    );
    assert_eq!(store.public_sites(&project), vec![RuleScope::Session]);
    let mut reopened = GrantStore::open(&path).expect("reopen");
    assert!(
        !reopened.is_allowed(&project, &public(host)),
        "a session choice does not persist"
    );
    assert!(reopened.public_sites(&project).is_empty());

    // Project: this project across a reopen, not the second project.
    reopened
        .allow_public_sites(&project, RuleScope::Project)
        .expect("project allow");
    assert!(reopened.is_allowed(&project, &public(host)));
    assert!(!reopened.is_allowed(&other, &public(host)));
    let mut reopened = GrantStore::open(&path).expect("reopen project");
    assert!(reopened.is_allowed(&project, &public(host)));
    assert_eq!(reopened.public_sites(&project), vec![RuleScope::Project]);
    assert!(reopened.public_sites(&other).is_empty());

    // Global: both projects, across a reopen.
    reopened
        .allow_public_sites(&project, RuleScope::Global)
        .expect("global allow");
    assert!(reopened.is_allowed(&other, &public(host)));
    let reopened = GrantStore::open(&path).expect("reopen global");
    assert!(reopened.is_allowed(&project, &public(host)));
    assert!(reopened.is_allowed(&other, &public(host)));
    assert_eq!(reopened.public_sites(&other), vec![RuleScope::Global]);

    // Removing per scope reports whether it was on there.
    let mut store = reopened;
    assert!(
        store
            .remove_public_sites(&project, RuleScope::Global)
            .expect("remove global")
    );
    assert!(
        !store
            .remove_public_sites(&project, RuleScope::Global)
            .expect("second remove")
    );
    assert!(store.is_allowed(&project, &public(host)), "project remains");
    assert!(!store.is_allowed(&other, &public(host)));
    let _ = std::fs::remove_dir_all(&root);
}

// Verifies: FR-PERM-33 (gh #777) - a deny rule for a host still wins over the
// open-ended choice, before and after the prompt.
#[test]
fn a_deny_rule_beats_the_choice() {
    let (root, project, _other) = scratch("deny");
    let store = Mutex::new(GrantStore::open(&root.join("grants.json")).expect("open"));
    store
        .lock()
        .unwrap()
        .allow_public_sites(&project, RuleScope::Global)
        .expect("allow");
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
    let action = public("docs.example.com");
    {
        let guard = store.lock().unwrap();
        assert!(guard.rule_denied(&project, &action));
        assert!(
            !guard.is_allowed(&project, &action),
            "a deny rule wins over public-sites"
        );
    }
    let mut prompt = Answering(Decision::PublicSites(PublicSitesScope::Project));
    let outcome = lca_permissions::authorize(&store, &project, &action, None, &mut prompt, None)
        .expect("authorize");
    assert!(!outcome.allowed);
    assert!(outcome.denied_by_rule);
    let _ = std::fs::remove_dir_all(&root);
}

// Verifies: FR-PERM-33 (gh #777) - the choice only covers questions marked
// public_site; a local host, a provider endpoint or a sign-in still asks.
#[test]
fn a_question_that_is_not_about_a_public_site_is_not_covered() {
    let (root, project, _other) = scratch("not-public");
    let mut store = GrantStore::open(&root.join("grants.json")).expect("open");
    store
        .allow_public_sites(&project, RuleScope::Global)
        .expect("allow");
    let action = Action::Net {
        host: "192.168.1.1".to_string(),
        public_site: false,
    };
    assert!(!store.is_allowed(&project, &action));
    let store = Mutex::new(store);
    let mut prompt = Answering(Decision::PublicSites(PublicSitesScope::Project));
    let outcome = lca_permissions::authorize(&store, &project, &action, None, &mut prompt, None)
        .expect("authorize");
    assert!(
        !outcome.allowed,
        "the public-sites answer is refused for a non-public question"
    );
    let _ = std::fs::remove_dir_all(&root);
}

// Verifies: gh #777 - the answer is a refusal when the question was about
// another kind of action (only a faulty caller sends it there).
#[test]
fn the_answer_for_another_kind_of_action_is_a_refusal() {
    let (root, project, _other) = scratch("wrong-kind");
    let store = Mutex::new(GrantStore::open(&root.join("grants.json")).expect("open"));
    let action = Action::Shell {
        command: "echo hi".to_string(),
        cwd: project.clone(),
    };
    let mut prompt = Answering(Decision::PublicSites(PublicSitesScope::Project));
    let outcome = lca_permissions::authorize(&store, &project, &action, None, &mut prompt, None)
        .expect("authorize");
    assert!(!outcome.allowed);
    assert!(
        store.lock().unwrap().public_sites(&project).is_empty(),
        "nothing was stored for a non-Net action"
    );
    let _ = std::fs::remove_dir_all(&root);
}

// Verifies: gh #777 acceptance - a store file written by this version keeps
// format 2 and still opens in v0.7.0 (which ignores the new top-level field
// and asks again); an older file without the field opens and means "off".
#[test]
fn an_older_file_opens_and_the_format_number_stays() {
    let (root, project, _other) = scratch("format");
    let path = root.join("grants.json");
    let project_key = lca_permissions::canonical_key(&project);
    let old = serde_json::json!({
        "version": 2,
        "rules": {"allow": [], "deny": []},
        "projects": {
            project_key.clone(): {
                "trusted": false,
                "net_patterns": ["api.example.com"]
            }
        }
    });
    std::fs::write(&path, serde_json::to_vec_pretty(&old).expect("json")).expect("write old");
    let mut store = GrantStore::open(&path).expect("old file opens");
    assert!(store.public_sites(&project).is_empty(), "absent means off");
    assert_eq!(
        store.net_patterns(&project),
        vec!["api.example.com".to_string()],
        "old host grants survive"
    );

    store
        .allow_public_sites(&project, RuleScope::Global)
        .expect("global allow");
    let written: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&path).expect("read")).expect("json");
    assert_eq!(written["version"], 2, "the format number stays 2");
    assert!(
        written["net_patterns"]
            .as_array()
            .is_some_and(|list| list.iter().any(|value| value == PUBLIC_SITES)),
        "global choice is a top-level net_patterns entry: {written}"
    );

    // A v0.7.0-shaped reader (no net_patterns on StoreData) still parses the
    // file: unknown fields are ignored and it asks again for public sites.
    #[derive(serde::Deserialize)]
    struct OlderStore {
        version: u32,
        #[serde(default)]
        projects: serde_json::Value,
    }
    let older: OlderStore =
        serde_json::from_slice(&std::fs::read(&path).expect("read")).expect("v0.7 parses");
    assert_eq!(older.version, 2);
    assert!(older.projects.is_object(), "projects still read");

    // A project row holding the word: `public_sites()` sees the project
    // scope while the host list (`net_patterns()`) leaves it out.
    let with_project_word = serde_json::json!({
        "version": 2,
        "projects": {
            project_key: {
                "trusted": false,
                "net_patterns": [PUBLIC_SITES, "api.example.com"]
            }
        }
    });
    std::fs::write(
        &path,
        serde_json::to_vec_pretty(&with_project_word).expect("json"),
    )
    .expect("write");
    let store = GrantStore::open(&path).expect("project word opens");
    assert_eq!(store.public_sites(&project), vec![RuleScope::Project]);
    assert_eq!(
        store.net_patterns(&project),
        vec!["api.example.com".to_string()],
        "the word is not a host pattern"
    );

    // clear_session_rules removes a session choice too.
    let mut store = store;
    store
        .allow_public_sites(&project, RuleScope::Session)
        .expect("session");
    assert!(store.public_sites(&project).contains(&RuleScope::Session));
    store.clear_session_rules();
    assert!(!store.public_sites(&project).contains(&RuleScope::Session));
    assert_eq!(store.public_sites(&project), vec![RuleScope::Project]);
    let _ = std::fs::remove_dir_all(&root);
}

// Verifies: FR-PERM-32 (gh #777) - a denied answer for a non-public action
// still returns `Denied`; the new answer is a refusal, never an allowance.
#[test]
fn a_public_sites_answer_never_allows_a_non_public_question() {
    let (root, project, _other) = scratch("never-allows");
    let store = Mutex::new(GrantStore::open(&root.join("grants.json")).expect("open"));
    for action in [
        Action::Net {
            host: "printer.local".to_string(),
            public_site: false,
        },
        Action::Shell {
            command: "echo hi".to_string(),
            cwd: project.clone(),
        },
    ] {
        let mut prompt = Answering(Decision::PublicSites(PublicSitesScope::Everywhere));
        let outcome =
            lca_permissions::authorize(&store, &project, &action, None, &mut prompt, None)
                .expect("authorize");
        assert!(!outcome.allowed, "{action:?}");
        assert!(
            store.lock().unwrap().public_sites(&project).is_empty(),
            "no scope was switched on"
        );
    }
    let _ = std::fs::remove_dir_all(&root);
}
