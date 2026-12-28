//! Rules, folder trust, and session grants (ADR-0039).

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code

use lca_permissions::rule_entry::RuleVerb;
use lca_permissions::{Action, GrantStore, RuleDecision, RuleScope, ScopedRule};
use std::path::Path;
use std::path::PathBuf;

fn scratch(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("lca-rules-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("create scratch");
    dir
}

fn shell(project: &Path, command: &str) -> Action {
    Action::Shell {
        command: command.to_string(),
        cwd: project.to_path_buf(),
    }
}

// Verifies: FR-PERM-21 (a deny rule refuses without a prompt and beats allow)
#[test]
fn a_deny_rule_refuses_without_a_prompt_and_beats_allow() {
    let root = scratch("deny");
    let project = root.join("proj");
    std::fs::create_dir_all(&project).unwrap();
    let path = root.join("grants.json");
    let mut store = GrantStore::open(&path).unwrap();
    store
        .add_rule(
            &project,
            RuleScope::Global,
            RuleDecision::Allow,
            ScopedRule::new(RuleVerb::Shell, "git *"),
        )
        .unwrap();
    store
        .add_rule(&project, RuleScope::Global, RuleDecision::Deny, "git push*")
        .unwrap();
    assert!(!store.is_allowed(&project, &shell(&project, "git push origin main")));
    assert!(store.rule_denied(&project, &shell(&project, "git push origin main")));
    // The allow rule still covers a different git command.
    assert!(store.is_allowed(&project, &shell(&project, "git status")));
    assert!(!store.rule_denied(&project, &shell(&project, "git status")));
    let _ = std::fs::remove_dir_all(&root);
}

// Verifies: FR-PERM-20 (trust auto-approves only in-workspace commands)
#[test]
fn folder_trust_auto_approves_only_workspace_scoped_commands() {
    let root = scratch("trust");
    let project = root.join("proj");
    std::fs::create_dir_all(&project).unwrap();
    let mut store = GrantStore::open(&root.join("grants.json")).unwrap();
    // Without trust, nothing is auto-approved.
    assert!(!store.is_allowed(&project, &shell(&project, "cargo build")));
    store.trust_for_session(&project);
    assert!(store.is_allowed(&project, &shell(&project, "cargo build")));
    assert!(store.is_allowed(&project, &shell(&project, "rm -rf target")));
    // Outside the workspace, the analyzer reviews it.
    assert!(!store.is_allowed(&project, &shell(&project, "rm -rf /tmp/x")));
    assert!(!store.is_allowed(&project, &shell(&project, "git push")));
    let _ = std::fs::remove_dir_all(&root);
}

// Verifies: FR-PERM-22 (session grants do not persist)
#[test]
fn session_grants_do_not_persist() {
    let root = scratch("session");
    let project = root.join("proj");
    std::fs::create_dir_all(&project).unwrap();
    let path = root.join("grants.json");
    {
        let mut store = GrantStore::open(&path).unwrap();
        store.trust_for_session(&project);
        store
            .add_rule(
                &project,
                RuleScope::Session,
                RuleDecision::Allow,
                ScopedRule::new(RuleVerb::Shell, "cat *"),
            )
            .unwrap();
        store
            .add_rule(
                &project,
                RuleScope::Project,
                RuleDecision::Allow,
                ScopedRule::new(RuleVerb::Shell, "ls *"),
            )
            .unwrap();
        assert!(store.is_trusted_for_session(&project));
    }
    // A fresh store (a restart) keeps the project rule but not the session
    // trust or the session rule.
    let store = GrantStore::open(&path).unwrap();
    assert!(!store.is_trusted_for_session(&project));
    assert!(!store.is_allowed(&project, &shell(&project, "cat x")));
    assert!(store.is_allowed(&project, &shell(&project, "ls x")));
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn rules_are_listed_by_scope() {
    let root = scratch("list");
    let project = root.join("proj");
    std::fs::create_dir_all(&project).unwrap();
    let mut store = GrantStore::open(&root.join("grants.json")).unwrap();
    store
        .add_rule(&project, RuleScope::Global, RuleDecision::Deny, "rm -rf /")
        .unwrap();
    store
        .add_rule(
            &project,
            RuleScope::Session,
            RuleDecision::Allow,
            ScopedRule::new(RuleVerb::Shell, "cargo *"),
        )
        .unwrap();
    let rules = store.rules(&project);
    assert_eq!(rules.len(), 2);
    assert!(
        rules
            .iter()
            .any(|r| r.scope == RuleScope::Global && r.decision == RuleDecision::Deny)
    );
    assert!(
        rules
            .iter()
            .any(|r| r.scope == RuleScope::Session && r.decision == RuleDecision::Allow)
    );
    store.clear_session_rules();
    assert_eq!(store.rules(&project).len(), 1);
    let _ = std::fs::remove_dir_all(&root);
}

// Verifies: FR-PERM-28 (`-na` treats the project as untrusted for the
// process, ignoring stored trust until lifted)
#[test]
fn forced_distrust_ignores_stored_trust_until_lifted() {
    let root = scratch("force");
    let project = root.join("proj");
    std::fs::create_dir_all(&project).unwrap();
    let mut store = GrantStore::open(&root.join("grants.json")).unwrap();
    store.set_trusted(&project, true).unwrap();
    assert!(store.is_trusted_here(&project));
    store.set_force_untrusted(true);
    assert!(!store.is_trust_stored(&project), "stored trust ignored");
    assert!(!store.is_trusted_here(&project), "session view too");
    assert!(
        !store.is_allowed(&project, &shell(&project, "cargo build")),
        "workspace commands review again"
    );
    store.set_force_untrusted(false);
    assert!(store.is_trusted_here(&project), "lifting restores trust");
    let _ = std::fs::remove_dir_all(&root);
}

// Verifies: FR-PERM-28 (a session refusal suppresses the ask without
// touching stored state)
#[test]
fn a_session_refusal_suppresses_the_ask() {
    let root = scratch("refuse");
    let project = root.join("proj");
    let other = root.join("other");
    std::fs::create_dir_all(&project).unwrap();
    std::fs::create_dir_all(&other).unwrap();
    let mut store = GrantStore::open(&root.join("grants.json")).unwrap();
    assert!(!store.is_refused_for_session(&project));
    store.distrust_for_session(&project);
    assert!(store.is_refused_for_session(&project));
    assert!(
        !store.is_refused_for_session(&other),
        "scoped to the project"
    );
    assert!(!store.is_trusted_here(&project), "still untrusted");
    let _ = std::fs::remove_dir_all(&root);
}

// Verifies: gh #458 - the four measured forms review **through the real store**
// in a trusted folder, not just at the predicate.
//
// This is the wiring guard. The analyzer's own unit rows call
// `program_valued_flag` directly, so they would all still pass if the call were
// removed from `segment_ok`; these rows go through `GrantStore::is_allowed`,
// which is what a turn actually asks. Deleting the wiring turns every one of
// them red.
#[test]
fn program_valued_flags_review_in_a_trusted_folder() {
    let root = scratch("gh458-trust");
    let project = root.join("proj");
    std::fs::create_dir_all(&project).unwrap();
    let mut store = GrantStore::open(&root.join("grants.json")).unwrap();
    store.trust_for_session(&project);
    for command in [
        // Form 1: an editor command flag runs an ex command.
        "vim -c ':!id' f",
        "vim --cmd ':!id' f",
        "vim '+!id' f",
        "vim -c ':r !id' f",
        "ex -c '!id' f",
        // Form 2: `ed`'s whole language arrives on stdin.
        "ed f.txt",
        "ed -s f.txt",
        // Form 3: `tar --to-command` and the four siblings the enumeration
        // found - all of them a program in a flag's value.
        "tar xf a.tar --to-command=id",
        "tar xf a.tar --to-command id",
        "tar cf b.tar dir -I gzip",
        "tar cf b.tar dir --use-compress-program=gzip",
        "tar xf a.tar -F id",
        "tar xf a.tar --rsh-command=id",
        "tar cf b.tar dir --checkpoint=1 --checkpoint-action=exec=id",
    ] {
        assert!(
            !store.is_allowed(&project, &shell(&project, command)),
            "a trusted folder must review: {command}"
        );
    }
    // The benign neighbours still auto-approve in the same trusted folder. This
    // is the false-positive cost, and it is zero for the ordinary case: opening
    // a file, and archiving without a program-valued flag.
    for command in [
        "vim file.txt",
        "vim",
        "vim -R file.txt",
        "vim -S script.vim file.txt",
        "ex file.txt",
        "tar xf a.tar",
        "tar czf b.tgz dir",
        "tar tvf a.tar",
        "tar xf a.tar --exclude=target",
        "tar cf b.tar dir",
    ] {
        assert!(
            store.is_allowed(&project, &shell(&project, command)),
            "a trusted folder keeps auto-approving: {command}"
        );
    }
    let _ = std::fs::remove_dir_all(&root);
}

// Verifies: gh #415 - the glob backtracks through a star one character at a
// time: `a*b` matches `acb` and `axxb`, `*b` matches `aab`, and `git *` does not
// match `git status` by accident of a shared prefix. (The `pi = s + 1` step's
// `*` mutant is *equivalent* - re-entering the star branch answers the same
// pattern position one iteration later, measured - so this row protects the
// behaviour rather than that mutant.)
#[test]
fn a_star_backtracks_one_character_at_a_time() {
    assert!(lca_permissions::wildcard_match("a*b", "acb"));
    assert!(lca_permissions::wildcard_match("a*b", "axxb"));
    assert!(lca_permissions::wildcard_match("*b", "aab"));
    assert!(lca_permissions::wildcard_match("a*", "a"));
    assert!(lca_permissions::wildcard_match("*", "anything"));
    assert!(!lca_permissions::wildcard_match("a*b", "ac"));
    assert!(!lca_permissions::wildcard_match("git status", "git push"));
    assert!(lca_permissions::wildcard_match("git *", "git push"));
}

// Verifies: gh #716 - session trust and stored trust answer the same general
// question, and refusal or `-na` makes both false.
#[test]
fn session_trust_and_stored_trust_answer_the_same_general_question() {
    let root = scratch("trust-general");
    let stored_project = root.join("stored");
    let session_project = root.join("session");
    std::fs::create_dir_all(&stored_project).unwrap();
    std::fs::create_dir_all(&session_project).unwrap();
    let mut stored = GrantStore::open(&root.join("stored.json")).unwrap();
    stored.set_trusted(&stored_project, true).unwrap();
    let mut session = GrantStore::open(&root.join("session.json")).unwrap();
    session.trust_for_session(&session_project);
    assert!(stored.is_trusted_here(&stored_project));
    assert!(session.is_trusted_here(&session_project));
    assert!(stored.is_trust_stored(&stored_project));
    assert!(!session.is_trust_stored(&session_project));

    stored.distrust_for_session(&stored_project);
    session.distrust_for_session(&session_project);
    assert!(!stored.is_trusted_here(&stored_project));
    assert!(!session.is_trusted_here(&session_project));
    assert!(!stored.is_trust_stored(&stored_project));
    assert!(!session.is_trust_stored(&session_project));

    stored.trust_for_session(&stored_project);
    session.trust_for_session(&session_project);
    stored.set_force_untrusted(true);
    session.set_force_untrusted(true);
    assert!(!stored.is_trusted_here(&stored_project));
    assert!(!session.is_trusted_here(&session_project));
    assert!(!stored.is_trust_stored(&stored_project));
    assert!(!session.is_trust_stored(&session_project));
    let _ = std::fs::remove_dir_all(&root);
}
