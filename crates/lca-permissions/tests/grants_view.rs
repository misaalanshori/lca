//! The grant store's *effect* surface (gh #415): every row here writes through
//! the public API and then reads the consequence back - after a reload where the
//! promise is persistence - rather than comparing a field to itself.
//!
//! The mutation baseline left 31 survivors in `store.lock().unwrap().rs`, and almost all of them
//! were accessors whose body was replaced by an empty value (`vec![]`,
//! `Ok(())`, `None`, `true`, `false`): with no row asserting *content*, "returns
//! nothing" is indistinguishable from "returns what was stored". A row that
//! asserts the content kills all of them at once, which is why these are grouped
//! by surface rather than one per mutant.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code: a panic here is a failed assertion.

use std::path::PathBuf;

use lca_permissions::{
    Action, Decision, GrantStore, PermissionMode, PermissionPrompt, ProposalDiff,
};

fn scratch(name: &str) -> PathBuf {
    let root = lca_testkit::scratch_path(name);
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).expect("mkdir");
    root
}

struct Deny;
impl PermissionPrompt for Deny {
    fn ask(&mut self, _action: &Action) -> Decision {
        Decision::Denied
    }
    fn review_proposals(&mut self, _diff: &ProposalDiff) -> bool {
        false
    }
}

// Verifies: gh #415 - the S8 grants view (`patterns`, `proposal_patterns`,
// `extensions`, `disabled_extensions`) reads back what was written. Each of
// these is `FnValue`-mutable into an empty value, and the baseline showed the
// suite cannot tell an empty view from a populated one.
#[test]
fn the_grants_view_reads_back_what_was_approved() {
    let root = scratch("lca-415-grants-view");
    let project = root.join("project");
    std::fs::create_dir_all(&project).expect("mkdir");
    let path = root.join("grants.json");

    let store = std::sync::Mutex::new(GrantStore::open(&path).expect("open"));
    store
        .lock()
        .unwrap()
        .approve_pattern(&project, "shell: cargo build")
        .expect("approve");
    store
        .lock()
        .unwrap()
        .approve_pattern(&project, "shell: git status")
        .expect("approve second");
    store
        .lock()
        .unwrap()
        .set_extension_enabled(&project, "skills", false)
        .expect("disable skills");
    store
        .lock()
        .unwrap()
        .set_extension_enabled(&project, "formatter", true)
        .expect("enable formatter");
    drop(store);

    let reopened = GrantStore::open(&path).expect("reopen");
    let mut patterns = reopened.patterns(&project);
    patterns.sort();
    assert_eq!(
        patterns,
        vec![
            "shell: cargo build".to_string(),
            "shell: git status".to_string()
        ],
        "both approved patterns come back, in the store's order"
    );
    assert!(
        reopened.proposal_patterns(&project).is_empty(),
        "nothing was copied in from a proposal set"
    );
    let mut extensions = reopened.extensions(&project);
    extensions.sort();
    assert_eq!(
        extensions,
        vec![
            ("formatter".to_string(), true),
            ("skills".to_string(), false)
        ],
        "the enablement decisions come back as pairs"
    );
    assert_eq!(
        reopened.disabled_extensions(&project),
        vec!["skills".to_string()],
        "the disabled list is the *disabled* ones - the enabled formatter is not in it"
    );
    let _ = std::fs::remove_dir_all(&root);
}

// Verifies: gh #415 - `revoke_pattern`/`revoke_net_pattern` remove the grant.
// Their `Ok(())` mutants leave the pattern in place, so the effect is the only
// observable: the pattern is gone from the view and stays gone across a reload.
#[test]
fn a_revoked_pattern_stops_being_granted() {
    let root = scratch("lca-415-revoke");
    let project = root.join("project");
    std::fs::create_dir_all(&project).expect("mkdir");
    let path = root.join("grants.json");

    let store = std::sync::Mutex::new(GrantStore::open(&path).expect("open"));
    store
        .lock()
        .unwrap()
        .approve_pattern(&project, "shell: make")
        .expect("approve");
    store
        .lock()
        .unwrap()
        .approve_net_pattern(&project, "api.example.com:443")
        .expect("net approve");
    assert_eq!(
        store.lock().unwrap().patterns(&project),
        vec!["shell: make".to_string()]
    );
    assert_eq!(
        store.lock().unwrap().net_patterns(&project),
        vec!["api.example.com:443".to_string()]
    );

    store
        .lock()
        .unwrap()
        .revoke_pattern(&project, "shell: make")
        .expect("revoke");
    store
        .lock()
        .unwrap()
        .revoke_net_pattern(&project, "api.example.com:443")
        .expect("net revoke");
    assert!(
        store.lock().unwrap().patterns(&project).is_empty(),
        "the revoked shell pattern is gone"
    );
    assert!(
        store.lock().unwrap().net_patterns(&project).is_empty(),
        "the revoked net pattern is gone"
    );
    drop(store);

    let reopened = GrantStore::open(&path).expect("reopen");
    assert!(reopened.patterns(&project).is_empty(), "and stayed gone");
    assert!(reopened.net_patterns(&project).is_empty());
    let _ = std::fs::remove_dir_all(&root);
}

// Verifies: gh #415 - a session-only net grant (`--allow-host`) is readable, is
// *only* for this process, and never doubles up with a persisted grant of the
// same pattern. `session_net_pattern`'s `true`/`false` mutants make every
// pattern session-scoped or none, and the de-duplication guard in
// `net_patterns` is its own survivor.
#[test]
fn a_session_net_grant_reads_back_and_never_doubles_up() {
    let root = scratch("lca-415-session-net");
    let project = root.join("project");
    std::fs::create_dir_all(&project).expect("mkdir");
    let path = root.join("grants.json");

    let store = std::sync::Mutex::new(GrantStore::open(&path).expect("open"));
    store
        .lock()
        .unwrap()
        .attach_session_net_pattern(&project, "one.example.com:443")
        .expect("attach");
    assert!(
        store
            .lock()
            .unwrap()
            .session_net_pattern(&project, "one.example.com:443"),
        "the attached grant is session-scoped"
    );
    assert!(
        !store
            .lock()
            .unwrap()
            .session_net_pattern(&project, "two.example.com:443"),
        "and a pattern nobody attached is not"
    );
    assert_eq!(
        store.lock().unwrap().net_patterns(&project),
        vec!["one.example.com:443".to_string()],
        "it joins the view the capability engine reads"
    );

    // The same pattern, now persisted too: one entry, not two.
    store
        .lock()
        .unwrap()
        .approve_net_pattern(&project, "one.example.com:443")
        .expect("persist");
    assert_eq!(
        store.lock().unwrap().net_patterns(&project),
        vec!["one.example.com:443".to_string()],
        "a persisted grant of the same pattern is not listed twice"
    );
    drop(store);

    let reopened = GrantStore::open(&path).expect("reopen");
    assert!(
        !reopened.session_net_pattern(&project, "one.example.com:443"),
        "the session grant died with the process (`--allow-host` is one run)"
    );
    let _ = std::fs::remove_dir_all(&root);
}

// Verifies: gh #415 - a persisted net pattern that no longer parses is skipped
// on read rather than failing every request (the documented per-line tolerance),
// and the skip is the *parse* result, not the pattern's presence.
#[test]
fn a_persisted_net_pattern_that_no_longer_parses_is_skipped() {
    let root = scratch("lca-415-bad-net");
    let project = root.join("project");
    std::fs::create_dir_all(&project).expect("mkdir");
    let path = root.join("grants.json");
    // A store the user (or an older build) left with one good and one corrupt
    // pattern: the vocabulary is validated at approval, so this shape only
    // arrives from a hand-edited file.
    let project_key = std::fs::canonicalize(&project).expect("canonical");
    // Built as a value, not a `format!`: the key is a filesystem path, and a
    // Windows one carries backslashes that are not valid JSON escapes (this row
    // was red on the Windows leg for exactly that).
    let body = serde_json::json!({
        "version": 1,
        "rules": {"allow": [], "deny": []},
        "projects": {
            project_key.display().to_string(): {
                "trusted": false,
                "patterns": [],
                "proposal_patterns": [],
                "approved_proposals": {},
                "extensions": {},
                "net_patterns": ["api.example.com:443", "workspace"],
            }
        },
    })
    .to_string();
    std::fs::write(&path, body).expect("write store");

    let store = std::sync::Mutex::new(GrantStore::open(&path).expect("open"));
    assert_eq!(
        store.lock().unwrap().net_patterns(&project),
        vec!["api.example.com:443".to_string()],
        "the parseable pattern is kept and the fs-vocabulary one is skipped"
    );
    let _ = std::fs::remove_dir_all(&root);
}

// Verifies: gh #415 - `remove_rule` reports whether the rule existed, removes
// it, and *persists* the removal for a project-scoped rule (the session scope is
// the one that must not write). Its `Ok(true)`/`Ok(false)` and `delete !`
// mutants all pass a suite that never checks the return value or reloads.
#[test]
fn removing_a_rule_reports_it_and_persists_the_removal() {
    let root = scratch("lca-415-remove-rule");
    let project = root.join("project");
    std::fs::create_dir_all(&project).expect("mkdir");
    let path = root.join("grants.json");

    let store = std::sync::Mutex::new(GrantStore::open(&path).expect("open"));
    store
        .lock()
        .unwrap()
        .add_rule(
            &project,
            lca_permissions::RuleScope::Project,
            lca_permissions::RuleDecision::Deny,
            "rm -rf *",
        )
        .expect("add");
    assert!(
        store
            .lock()
            .unwrap()
            .remove_rule(
                &project,
                lca_permissions::RuleScope::Project,
                lca_permissions::RuleDecision::Deny,
                "rm -rf *",
            )
            .expect("remove"),
        "removing a rule that existed reports true"
    );
    assert!(
        !store
            .lock()
            .unwrap()
            .remove_rule(
                &project,
                lca_permissions::RuleScope::Project,
                lca_permissions::RuleDecision::Deny,
                "rm -rf *",
            )
            .expect("remove twice"),
        "a second removal reports false"
    );
    drop(store);

    let reopened = GrantStore::open(&path).expect("reopen");
    assert!(
        !reopened.rule_denied(
            &project,
            &Action::Shell {
                command: "rm -rf src".to_string(),
                cwd: project.clone(),
            }
        ),
        "the deny rule is gone after the reload"
    );
    let _ = std::fs::remove_dir_all(&root);
}

// Verifies: gh #415 - opening a store path that exists but cannot be *read* is
// an error, not an empty store.lock().unwrap(). The `open` guard treated every error as
// `NotFound`; a directory in the file's place is the portable way to reach that
// branch (EISDIR), and swallowing it would silently discard every grant.
#[test]
fn a_store_path_that_is_a_directory_is_an_error_not_an_empty_store() {
    let root = scratch("lca-415-open-dir");
    let path = root.join("grants.json");
    std::fs::create_dir_all(&path).expect("mkdir in the store's place");
    let text = match GrantStore::open(&path) {
        Ok(_) => panic!("a directory is not a store"),
        Err(err) => format!("{err}"),
    };
    assert!(
        text.contains("grants.json"),
        "the error names the path the user has to fix: {text}"
    );
    // A genuinely missing store is still created lazily, not an error.
    let missing = root.join("absent.json");
    let store = std::sync::Mutex::new(GrantStore::open(&missing).expect("a missing store is fine"));
    assert!(
        store
            .lock()
            .unwrap()
            .patterns(&PathBuf::from(&root))
            .is_empty()
    );
    let _ = std::fs::remove_dir_all(&root);
}

// Verifies: gh #415, gh #630 - a fresh store persists the current version. The
// version is the migration key (`store_version`), and a body replaced by `0`
// would make every store look like an older format. Gh #630 moved it to 2 when
// a stored rule gained its verb; the row follows the key rather than pinning a
// number, so a later format change renames it once instead of failing everywhere.
#[test]
fn a_new_store_persists_the_current_version() {
    let root = scratch("lca-415-version");
    let project = root.join("project");
    std::fs::create_dir_all(&project).expect("mkdir");
    let path = root.join("grants.json");
    let store = std::sync::Mutex::new(GrantStore::open(&path).expect("open"));
    store
        .lock()
        .unwrap()
        .approve_pattern(&project, "shell: make")
        .expect("approve");
    let body = std::fs::read_to_string(&path).expect("the store was written");
    let value: serde_json::Value = serde_json::from_str(&body).expect("the store is JSON");
    assert_eq!(
        value["version"], 2,
        "the persisted format carries the current version (gh #630 moved it to \
         2 when a rule gained its verb): {body}"
    );
    let _ = std::fs::remove_dir_all(&root);
}

// Verifies: gh #415 - `ProposalDiff::is_empty` answers for the *whole* diff.
// Its `false` mutant makes "nothing changed" indistinguishable from "the set
// changed", which is what decides whether the user is asked to re-approve.
#[test]
fn a_proposal_diff_is_empty_only_when_nothing_changed() {
    let empty = ProposalDiff::default();
    assert!(empty.is_empty());
    let added = ProposalDiff {
        added: [("shell: make".to_string(), "allow".to_string())]
            .into_iter()
            .collect(),
        removed: Default::default(),
    };
    assert!(!added.is_empty(), "an addition is a change");
    let removed = ProposalDiff {
        added: Default::default(),
        removed: [("shell: make".to_string(), "allow".to_string())]
            .into_iter()
            .collect(),
    };
    assert!(!removed.is_empty(), "a removal is a change");
}

// Verifies: gh #415 - forced distrust (`-na`/`--no-approve`) reads back through
// its getter. The `true`/`false` body mutants make the flag unreadable while
// `is_trusted_here` (which reads the field directly) stays correct, so the
// getter needs its own row - `lca-cli` branches on it.
#[test]
fn forced_distrust_reads_back_through_its_getter() {
    let root = scratch("lca-415-force");
    let project = root.join("project");
    std::fs::create_dir_all(&project).expect("mkdir");
    let store = std::sync::Mutex::new(GrantStore::open(&root.join("grants.json")).expect("open"));
    assert!(
        !store.lock().unwrap().is_force_untrusted(),
        "off by default"
    );
    store.lock().unwrap().set_force_untrusted(true);
    assert!(
        store.lock().unwrap().is_force_untrusted(),
        "on after the flag"
    );
    store.lock().unwrap().set_force_untrusted(false);
    assert!(!store.lock().unwrap().is_force_untrusted(), "and off again");
    let _ = std::fs::remove_dir_all(&root);
}

// Verifies: gh #415 - a **trusted** folder auto-approves a write inside a
// subdirectory, and still asks for one outside it. The containment closure
// (`path == root || path.starts_with(root)`) had both clauses mutated: `&&`
// would prompt for every subdirectory write, `!=` would approve everything.
// The untrusted case is covered by `writes_outside_the_workspace_still_prompt_in_ask_mode`;
// this row is the trusted one, which is where the closure actually runs.
#[test]
fn trust_covers_a_subdirectory_write_and_not_an_outside_one() {
    let root = scratch("lca-415-trust-inside");
    let project = root.join("project");
    std::fs::create_dir_all(project.join("src")).expect("mkdir");
    std::fs::write(project.join("src/main.rs"), "fn main() {}\n").expect("seed");
    let store = std::sync::Mutex::new(GrantStore::open(&root.join("grants.json")).expect("open"));
    store
        .lock()
        .unwrap()
        .set_trusted(&project, true)
        .expect("trust");
    let mut prompt = Deny;

    let inside = Action::WritePath {
        path: project.join("src/main.rs"),
    };
    let outcome = lca_permissions::authorize(&store, &project, &inside, None, &mut prompt, None)
        .expect("authorize inside");
    assert!(
        outcome.allowed() && !outcome.prompted,
        "a write inside a trusted folder does not ask"
    );

    // The workspace root itself is inside too (`==` is a real case, not a
    // redundant one: `starts_with` covers it as well, so this half pins the
    // closure's intent rather than a branch).
    let at_root = Action::WritePath {
        path: project.clone(),
    };
    let outcome = lca_permissions::authorize(&store, &project, &at_root, None, &mut prompt, None)
        .expect("authorize root");
    assert!(outcome.allowed(), "the root itself is inside");

    let outside = Action::WritePath {
        path: PathBuf::from("/etc/hosts"),
    };
    let outcome = lca_permissions::authorize(&store, &project, &outside, None, &mut prompt, None)
        .expect("authorize outside");
    assert!(
        !outcome.allowed() && outcome.prompted,
        "a write outside a trusted folder still asks"
    );
    let _ = std::fs::remove_dir_all(&root);
}

// Verifies: gh #415 / gh #757 - yolo's approval of a `net` action lands in the
// session **net** group, never the shell-pattern list.
#[test]
fn yolo_records_a_net_approval_in_the_net_group() {
    let root = scratch("lca-415-yolo-net");
    let project = root.join("project");
    std::fs::create_dir_all(&project).expect("mkdir");
    let store = std::sync::Mutex::new(GrantStore::open(&root.join("grants.json")).expect("open"));
    store
        .lock()
        .unwrap()
        .set_permission_mode(PermissionMode::Yolo);
    let mut prompt = Deny;
    let action = Action::Net {
        host: "api.example.com:443".to_string(),
        public_site: false,
    };
    let outcome = lca_permissions::authorize(&store, &project, &action, None, &mut prompt, None)
        .expect("authorize");
    assert!(outcome.allowed(), "yolo approves");
    assert_eq!(
        store.lock().unwrap().net_patterns(&project),
        vec!["api.example.com:443".to_string()],
        "the net grant is in the net group"
    );
    assert!(
        store.lock().unwrap().patterns(&project).is_empty(),
        "and not in the shell-pattern group"
    );
    let _ = std::fs::remove_dir_all(&root);
}

// Verifies: gh #415 - the permission-mode spellings are the config file's and
// the log's shared vocabulary. The `as_str` body and both `parse` arms were
// mutable individually, so the round trip needs both directions for both modes
// and a rejection of everything else (the config parser stores the string).
#[test]
fn the_permission_mode_spellings_round_trip() {
    for (mode, text) in [(PermissionMode::Ask, "ask"), (PermissionMode::Yolo, "yolo")] {
        assert_eq!(mode.as_str(), text);
        assert_eq!(PermissionMode::parse(text), Some(mode));
    }
    for bad in ["", "yolo!", "ASK", "always", "ask yolo"] {
        assert_eq!(PermissionMode::parse(bad), None, "`{bad}` is not a mode");
    }
}

// Verifies: gh #415 - `Outcome::denied` is the inverse of `allowed`, in both
// directions. Its `true` mutant makes an allowed outcome read as denied, which
// is what the interface and the log show.
#[test]
fn an_outcome_reads_as_denied_only_when_it_is() {
    let root = scratch("lca-415-outcome");
    let project = root.join("project");
    std::fs::create_dir_all(&project).expect("mkdir");
    let store = std::sync::Mutex::new(GrantStore::open(&root.join("grants.json")).expect("open"));
    let mut prompt = Deny;
    let read = Action::ReadPath {
        path: PathBuf::from("/etc/hostname"),
    };
    let allowed = lca_permissions::authorize(&store, &project, &read, None, &mut prompt, None)
        .expect("authorize");
    assert!(allowed.allowed());
    assert!(!allowed.denied(), "an allowed outcome is not denied");

    let write = Action::WritePath {
        path: PathBuf::from("/etc/hosts"),
    };
    let denied = lca_permissions::authorize(&store, &project, &write, None, &mut prompt, None)
        .expect("authorize");
    assert!(!denied.allowed());
    assert!(denied.denied());
    let _ = std::fs::remove_dir_all(&root);
}

// Verifies: gh #415 - an approved proposal set is what `proposal_patterns`
// returns. Its body was replaceable by `vec![]`, and the difference matters: the
// install-consent group edits these only by re-approving the whole set, so an
// empty view shows a project with no consent.
#[test]
fn the_approved_proposal_set_is_the_proposal_patterns_view() {
    let root = scratch("lca-415-proposal-view");
    let project = root.join("project");
    std::fs::create_dir_all(&project).expect("mkdir");
    let path = root.join("grants.json");
    let store = std::sync::Mutex::new(GrantStore::open(&path).expect("open"));
    let proposals = [
        ("shell: make".to_string(), "allow".to_string()),
        ("shell: ./build".to_string(), "allow".to_string()),
    ]
    .into_iter()
    .collect();
    store
        .lock()
        .unwrap()
        .apply_proposals(&project, &proposals)
        .expect("approve the set");
    let mut copied = store.lock().unwrap().proposal_patterns(&project);
    copied.sort();
    assert_eq!(
        copied,
        vec!["shell: ./build".to_string(), "shell: make".to_string()],
        "the proposal patterns are the approved set"
    );
    assert!(
        store.lock().unwrap().patterns(&project).is_empty(),
        "and they are not in the directly-approved group"
    );
    let _ = std::fs::remove_dir_all(&root);
}

// Verifies: gh #717 - removing a session host in `/grants` ends it at once.
#[test]
fn revoking_a_session_host_ends_it_at_once() {
    let root = scratch("lca-717-session-revoke");
    let project = root.join("project");
    std::fs::create_dir_all(&project).expect("mkdir");
    let path = root.join("grants.json");
    let store = std::sync::Mutex::new(GrantStore::open(&path).expect("open"));
    store
        .lock()
        .unwrap()
        .attach_session_net_pattern(&project, "session.example.com")
        .expect("attach");
    assert_eq!(
        store.lock().unwrap().net_patterns(&project),
        vec!["session.example.com".to_string()]
    );
    store
        .lock()
        .unwrap()
        .revoke_net_pattern(&project, "session.example.com")
        .expect("revoke");
    assert!(
        !store
            .lock()
            .unwrap()
            .session_net_pattern(&project, "session.example.com"),
        "the session entry is gone"
    );
    assert!(
        store.lock().unwrap().net_patterns(&project).is_empty(),
        "and the capability layer no longer sees it"
    );
    let _ = std::fs::remove_dir_all(&root);
}
