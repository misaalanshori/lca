//! Permission store tests: ADR-0006's split between project proposals and
//! the user grant store, keyed by the canonical project path.

use std::collections::BTreeMap;
use std::path::PathBuf;

use lca_permissions::rule_entry::RuleVerb;
use lca_permissions::{
    Action, Decision, GrantStore, PermissionPrompt, ProposalDiff, Proposals, RuleDecision,
    RuleScope, ScopedRule,
};

fn scratch(name: &str) -> PathBuf {
    lca_testkit::scratch_path(name)
}

fn store_path(root: &std::path::Path) -> PathBuf {
    root.join("grants.json")
}

struct ScriptedPrompt {
    answers: Vec<Decision>,
    asked: Vec<String>,
    reviews: Vec<ProposalDiff>,
    review_answer: bool,
}

impl ScriptedPrompt {
    fn new(answers: Vec<Decision>) -> Self {
        ScriptedPrompt {
            answers,
            asked: Vec::new(),
            reviews: Vec::new(),
            review_answer: true,
        }
    }
}

impl PermissionPrompt for ScriptedPrompt {
    fn ask(&mut self, action: &Action) -> Decision {
        self.asked.push(action.display());
        self.answers.pop().unwrap_or(Decision::Denied)
    }

    fn review_proposals(&mut self, diff: &ProposalDiff) -> bool {
        self.reviews.push(diff.clone());
        self.review_answer
    }
}

fn proposals(entries: &[(&str, &str)]) -> Proposals {
    entries
        .iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect::<BTreeMap<_, _>>()
}

// Verifies: FR-PERM-8 (an always approval persists, keyed by the canonical
// path of the project)
#[test]
fn always_approval_persists_across_reloads() {
    let root = scratch("persist");
    let project = root.join("project");
    std::fs::create_dir_all(&project).expect("mkdir");
    let action = Action::Shell {
        command: "cargo test".into(),
        cwd: project.clone(),
    };

    let store = std::sync::Mutex::new(GrantStore::open(&store_path(&root)).expect("open"));
    let mut prompt = ScriptedPrompt::new(vec![Decision::Always]);
    let outcome = lca_permissions::authorize(&store, &project, &action, None, &mut prompt, None)
        .expect("authorize");
    assert!(outcome.allowed());
    assert_eq!(prompt.asked.len(), 1);

    let reloaded = GrantStore::open(&store_path(&root)).expect("reopen");
    assert!(
        reloaded.is_allowed(&project, &action),
        "always survives a restart"
    );
    assert!(
        lca_permissions::authorize(
            &std::sync::Mutex::new(GrantStore::open(&store_path(&root)).expect("open")),
            &project,
            &action,
            None,
            &mut ScriptedPrompt::new(vec![]),
            None,
        )
        .expect("authorize")
        .allowed(),
        "no second prompt"
    );
}

// Verifies: FR-PERM-8 (grants never land in a file inside the project)
#[test]
fn approvals_are_never_written_inside_the_project() {
    let root = scratch("no-project-write");
    let project = root.join("project");
    std::fs::create_dir_all(&project).expect("mkdir");
    let action = Action::Shell {
        command: "ls".into(),
        cwd: project.clone(),
    };

    let before: Vec<_> = std::fs::read_dir(&project).expect("read").collect();
    let store = std::sync::Mutex::new(GrantStore::open(&root.join("grants.json")).expect("open"));
    let mut prompt = ScriptedPrompt::new(vec![Decision::Always]);
    lca_permissions::authorize(&store, &project, &action, None, &mut prompt, None)
        .expect("authorize");
    let after: Vec<_> = std::fs::read_dir(&project).expect("read").collect();
    assert_eq!(
        before.len(),
        after.len(),
        "the project directory is untouched"
    );
    assert!(
        root.join("grants.json").is_file(),
        "the grant store holds it instead"
    );
}

// Verifies: FR-PERM-8 (keyed by canonical path: two spellings, one entry)
#[test]
fn keys_by_the_canonical_project_path() {
    let root = scratch("canonical");
    let project = root.join("project");
    std::fs::create_dir_all(&project).expect("mkdir");
    let action = Action::Shell {
        command: "ls".into(),
        cwd: project.clone(),
    };

    let store = std::sync::Mutex::new(GrantStore::open(&store_path(&root)).expect("open"));
    let mut prompt = ScriptedPrompt::new(vec![Decision::Always]);
    lca_permissions::authorize(&store, &project, &action, None, &mut prompt, None)
        .expect("authorize");

    // A different spelling of the same directory finds the same entry.
    let spelled_out = root.join(".").join("project");
    assert!(store.lock().unwrap().is_allowed(&spelled_out, &action));
}

#[test]
fn once_approvals_do_not_persist() {
    let root = scratch("once");
    let project = root.join("project");
    std::fs::create_dir_all(&project).expect("mkdir");
    let action = Action::Shell {
        command: "ls".into(),
        cwd: project.clone(),
    };

    let store = std::sync::Mutex::new(GrantStore::open(&store_path(&root)).expect("open"));
    let mut prompt = ScriptedPrompt::new(vec![Decision::Once]);
    assert!(
        lca_permissions::authorize(&store, &project, &action, None, &mut prompt, None)
            .expect("authorize")
            .allowed()
    );

    let reloaded = std::sync::Mutex::new(GrantStore::open(&store_path(&root)).expect("reopen"));
    assert!(
        !reloaded.lock().unwrap().is_allowed(&project, &action),
        "once is once"
    );
    let mut prompt = ScriptedPrompt::new(vec![Decision::Denied]);
    let outcome = lca_permissions::authorize(&reloaded, &project, &action, None, &mut prompt, None)
        .expect("authorize");
    assert!(outcome.denied());
    assert_eq!(prompt.asked.len(), 1, "it asks again");
}

#[test]
fn denials_store_nothing() {
    let root = scratch("deny");
    let project = root.join("project");
    std::fs::create_dir_all(&project).expect("mkdir");
    let action = Action::Shell {
        command: "rm -rf /".into(),
        cwd: project.clone(),
    };
    let store = std::sync::Mutex::new(GrantStore::open(&store_path(&root)).expect("open"));
    let mut prompt = ScriptedPrompt::new(vec![Decision::Denied]);
    let outcome = lca_permissions::authorize(&store, &project, &action, None, &mut prompt, None)
        .expect("authorize");
    assert!(outcome.denied());
    assert!(!store.lock().unwrap().is_allowed(&project, &action));
    let saved = std::fs::read_to_string(store_path(&root)).unwrap_or_default();
    assert!(
        !saved.contains("rm -rf"),
        "denied commands are not persisted"
    );
}

// Verifies: NFR-13 (deny by default: an action with no explicit grant does
// not run), FR-PERM-11 (a grant that exists only in the project config
// never takes effect; it must be copied into the user store first)
#[test]
fn proposals_alone_never_authorize() {
    let root = scratch("proposal-no-force");
    let project = root.join("project");
    std::fs::create_dir_all(&project).expect("mkdir");
    let action = Action::Shell {
        command: "git status".into(),
        cwd: project.clone(),
    };
    let props = proposals(&[("git status", "read-only git")]);

    let store = std::sync::Mutex::new(GrantStore::open(&store_path(&root)).expect("open"));
    // The review prompt shows what the project file would add; the user has
    // not approved this set, so nothing is copied into the user store.lock().unwrap().
    let mut prompt = ScriptedPrompt::new(vec![Decision::Denied]);
    prompt.review_answer = false;
    let outcome =
        lca_permissions::authorize(&store, &project, &action, Some(&props), &mut prompt, None)
            .expect("authorize");
    assert!(outcome.denied(), "a proposal has no force until approved");
    assert_eq!(prompt.asked.len(), 1);
}

// Verifies: FR-PERM-10 (after the user approved one proposal set, a changed
// set prompts with the difference before it applies)
#[test]
fn changed_proposals_prompt_with_the_difference() {
    let root = scratch("proposal-diff");
    let project = root.join("project");
    std::fs::create_dir_all(&project).expect("mkdir");

    let v1 = proposals(&[("git status", "read-only git"), ("cargo build", "build")]);
    let store = std::sync::Mutex::new(GrantStore::open(&store_path(&root)).expect("open"));
    let mut prompt = ScriptedPrompt::new(vec![Decision::Always]);
    let action = Action::Shell {
        command: "cargo build".into(),
        cwd: project.clone(),
    };
    lca_permissions::authorize(&store, &project, &action, Some(&v1), &mut prompt, None)
        .expect("first review");
    assert_eq!(prompt.reviews.len(), 1, "the first set is reviewed");
    assert!(prompt.reviews[0].added.len() == 2 && prompt.reviews[0].removed.is_empty());
    assert!(
        store.lock().unwrap().is_allowed(&project, &action),
        "approved proposals are copied into the user store"
    );

    let v2 = proposals(&[("cargo build", "build"), ("cargo clippy", "lints")]);
    let action2 = Action::Shell {
        command: "cargo clippy".into(),
        cwd: project.clone(),
    };
    let mut prompt2 = ScriptedPrompt::new(vec![Decision::Always]);
    lca_permissions::authorize(&store, &project, &action2, Some(&v2), &mut prompt2, None)
        .expect("second review");
    assert_eq!(prompt2.reviews.len(), 1, "a changed set re-prompts");
    let diff = &prompt2.reviews[0];
    assert_eq!(diff.added.keys().collect::<Vec<_>>(), vec!["cargo clippy"]);
    assert_eq!(diff.removed.keys().collect::<Vec<_>>(), vec!["git status"]);
    assert!(
        !diff.added.contains_key("cargo build"),
        "unchanged entries are not in the diff"
    );

    // The removed proposal loses its grant once the new set is applied.
    let old = Action::Shell {
        command: "git status".into(),
        cwd: project.clone(),
    };
    assert!(
        !store.lock().unwrap().is_allowed(&project, &old),
        "removed proposals stop applying"
    );
}

#[test]
fn rejecting_a_proposal_diff_keeps_the_old_set() {
    let root = scratch("proposal-reject");
    let project = root.join("project");
    std::fs::create_dir_all(&project).expect("mkdir");
    let v1 = proposals(&[("git status", "read-only")]);
    let store = std::sync::Mutex::new(GrantStore::open(&store_path(&root)).expect("open"));
    let mut prompt = ScriptedPrompt::new(vec![Decision::Denied]);
    let action = Action::Shell {
        command: "git status".into(),
        cwd: project.clone(),
    };
    lca_permissions::authorize(&store, &project, &action, Some(&v1), &mut prompt, None)
        .expect("review");
    assert!(store.lock().unwrap().is_allowed(&project, &action));

    let v2 = proposals(&[("git push", "pushes")]);
    let mut prompt2 = ScriptedPrompt::new(vec![Decision::Denied]);
    prompt2.review_answer = false;
    let push = Action::Shell {
        command: "git push".into(),
        cwd: project.clone(),
    };
    let outcome =
        lca_permissions::authorize(&store, &project, &push, Some(&v2), &mut prompt2, None)
            .expect("authorize");
    assert!(outcome.denied());
    assert!(
        !store.lock().unwrap().is_allowed(&project, &push),
        "the rejected set never applies"
    );
    assert!(
        store.lock().unwrap().is_allowed(&project, &action),
        "the old approved set still holds"
    );
}

// Verifies: FR-PERM-19 (trust state lives in the user grant store, keyed by
// the canonical project path)
#[test]
fn trust_state_persists_per_canonical_path() {
    let root = scratch("trust");
    let project = root.join("project");
    std::fs::create_dir_all(&project).expect("mkdir");
    let store = std::sync::Mutex::new(GrantStore::open(&store_path(&root)).expect("open"));
    assert!(
        !store.lock().unwrap().is_trust_stored(&project),
        "distrust by default"
    );
    store
        .lock()
        .unwrap()
        .set_trusted(&project, true)
        .expect("save");
    let reloaded = GrantStore::open(&store_path(&root)).expect("reopen");
    assert!(reloaded.is_trust_stored(&project));
}

// Pattern approval breadth: the matcher must behave predictably, since a
// broad pattern is the model's weakest point (threat model).
#[test]
fn shell_patterns_match_predictably() {
    let root = scratch("patterns");
    let project = root.join("project");
    std::fs::create_dir_all(&project).expect("mkdir");
    let store = std::sync::Mutex::new(GrantStore::open(&store_path(&root)).expect("open"));
    // Gh #630: a shell approval names `shell`. A bare pattern is a version-1
    // rule, which now admits reads only - see the legacy row in the gh #630
    // regression file.
    store
        .lock()
        .unwrap()
        .add_rule(
            &project,
            RuleScope::Project,
            RuleDecision::Allow,
            ScopedRule::new(RuleVerb::Shell, "git status"),
        )
        .expect("save");
    store
        .lock()
        .unwrap()
        .add_rule(
            &project,
            RuleScope::Project,
            RuleDecision::Allow,
            ScopedRule::new(RuleVerb::Shell, "cargo test*"),
        )
        .expect("save");

    let status = Action::Shell {
        command: "git status".into(),
        cwd: project.clone(),
    };
    let push = Action::Shell {
        command: "git push".into(),
        cwd: project.clone(),
    };
    let test_one = Action::Shell {
        command: "cargo test --all".into(),
        cwd: project.clone(),
    };
    let build = Action::Shell {
        command: "cargo build".into(),
        cwd: project.clone(),
    };
    assert!(store.lock().unwrap().is_allowed(&project, &status));
    assert!(
        !store.lock().unwrap().is_allowed(&project, &push),
        "exact patterns stay exact"
    );
    assert!(store.lock().unwrap().is_allowed(&project, &test_one));
    assert!(
        !store.lock().unwrap().is_allowed(&project, &build),
        "wildcards are not prefixes"
    );
}

// The action display is what the interface shows while waiting for approval
// (FR-UI-4): the exact command or path, nothing summarised.
#[test]
fn action_display_shows_the_exact_command_or_path() {
    let shell = Action::Shell {
        command: "ls -la /tmp".into(),
        cwd: PathBuf::from("/w"),
    };
    assert!(shell.display().contains("ls -la /tmp"));
    let write = Action::WritePath {
        path: PathBuf::from("/w/../etc/passwd"),
    };
    assert!(
        write.display().contains("/w/../etc/passwd"),
        "raw path, not canonicalised away"
    );
}

// Verifies: FR-PERM-19 (per-project extension enablement in the grant
// store) with FR-PROV-9 riding on it: disable survives a save/reload,
// and a project that never decided stays at the default.
#[test]
fn extension_enablement_persists_per_project() {
    let dir = lca_testkit::scratch_path("lca-grants-en");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("mkdir");
    let project = dir.join("project");
    std::fs::create_dir_all(&project).expect("mkdir project");
    let path = dir.join("grants.json");

    let store = std::sync::Mutex::new(GrantStore::open(&path).expect("store"));
    assert_eq!(
        store
            .lock()
            .unwrap()
            .extension_enabled(&project, "openai-compatible"),
        None
    );
    store
        .lock()
        .unwrap()
        .set_extension_enabled(&project, "openai-compatible", false)
        .expect("disable");
    drop(store);

    let reopened = GrantStore::open(&path).expect("reopen");
    assert_eq!(
        reopened.extension_enabled(&project, "openai-compatible"),
        Some(false),
        "the disable survives the round trip"
    );
    assert_eq!(
        reopened.extension_enabled(&project, "hooks-example"),
        None,
        "a provider nothing was said about keeps its default"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

// Verifies: FR-PERM-16's persistence half (ADR-0022): an ad hoc net
// grant approved for one project is readable back for the capability
// engine, invalid vocabulary is refused at approval and skipped on
// read, and one project's grant never leaks to another.
#[test]
fn adhoc_net_grants_persist_per_project() {
    let dir = lca_testkit::scratch_path("lca-grants-net");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("mkdir");
    let project = dir.join("project");
    let other = dir.join("other");
    std::fs::create_dir_all(&project).expect("mkdir project");
    std::fs::create_dir_all(&other).expect("mkdir other");
    let path = dir.join("grants.json");

    let store = std::sync::Mutex::new(GrantStore::open(&path).expect("store"));
    assert!(store.lock().unwrap().net_patterns(&project).is_empty());
    store
        .lock()
        .unwrap()
        .approve_net_pattern(&project, "llm.example.com:8443")
        .expect("approve");
    assert!(
        store
            .lock()
            .unwrap()
            .approve_net_pattern(&project, "workspace")
            .is_err(),
        "fs vocabulary refused"
    );
    drop(store);

    let reopened = GrantStore::open(&path).expect("reopen");
    assert_eq!(
        reopened.net_patterns(&project),
        vec!["llm.example.com:8443".to_string()]
    );
    assert!(reopened.net_patterns(&other).is_empty(), "per project only");
    let _ = std::fs::remove_dir_all(&dir);
}

// Verifies: capability catalog `process`/`pty` - a capability engine's
// swappable prompt routes to whatever the interface installed (so an
// extension's command reaches the same modal the model's does), and denies
// when nothing is installed (headless, or between turns).
#[test]
fn shared_prompt_routes_to_the_installed_prompt_or_denies() {
    struct Allow;
    impl PermissionPrompt for Allow {
        fn ask(&mut self, _action: &Action) -> Decision {
            Decision::Once
        }
        fn review_proposals(&mut self, _diff: &ProposalDiff) -> bool {
            true
        }
    }

    let mut shared = lca_permissions::SharedPrompt::default();
    let action = Action::Shell {
        command: "ls".to_string(),
        cwd: PathBuf::from("/"),
    };
    assert_eq!(
        shared.ask(&action),
        Decision::Denied,
        "nothing installed denies"
    );
    assert!(!shared.review_proposals(&ProposalDiff::default()));

    shared.set(std::sync::Arc::new(std::sync::Mutex::new(Allow)));
    assert_eq!(
        shared.ask(&action),
        Decision::Once,
        "routes to the installed prompt"
    );
    assert!(shared.review_proposals(&ProposalDiff::default()));
}

// Verifies: an empty store is fail-closed (NFR-13) - used when the store file
// cannot be read so a bad store does not panic the agent.
#[test]
fn an_empty_store_grants_nothing() {
    let store = GrantStore::empty();
    let action = Action::Shell {
        command: "ls".to_string(),
        cwd: PathBuf::from("/"),
    };
    assert!(!store.is_allowed(std::path::Path::new("/any"), &action));
    assert!(!store.is_trust_stored(std::path::Path::new("/any")));
}

// Verifies: a bad ad-hoc `net` pattern is a validation error, not a fake
// "corrupt store" error (the old type-abuse path through serde).
#[test]
fn approving_an_invalid_net_pattern_is_a_validation_error() {
    let root = scratch("bad-pattern");
    let store = std::sync::Mutex::new(GrantStore::open(&store_path(&root)).expect("open"));
    let err = store
        .lock()
        .unwrap()
        .approve_net_pattern(&root, "*")
        .expect_err("bare wildcard refused");
    assert!(
        matches!(err, lca_permissions::Error::Pattern(_)),
        "got {err:?}"
    );
}

// FR-PERM-16 / ADR-0022: an "always" on a `Net` action lands in the net
// vocabulary (not the shell/path patterns set) and is allowed on the next
// call without another prompt.
#[test]
fn an_always_net_approval_persists_as_an_adhoc_grant() {
    struct Always;
    impl PermissionPrompt for Always {
        fn ask(&mut self, _action: &Action) -> Decision {
            Decision::Always
        }
        fn review_proposals(&mut self, _diff: &ProposalDiff) -> bool {
            false
        }
    }
    let root = scratch("net-adhoc");
    let project = root.join("project");
    std::fs::create_dir_all(&project).expect("mkdir");
    let store = std::sync::Mutex::new(GrantStore::open(&store_path(&root)).expect("store"));
    let action = Action::Net {
        host: "llm.example.com".to_string(),
        public_site: false,
    };

    let outcome = lca_permissions::authorize(&store, &project, &action, None, &mut Always, None)
        .expect("auth");
    assert!(outcome.allowed);
    assert_eq!(outcome.stored_pattern.as_deref(), Some("llm.example.com"));
    assert_eq!(
        store.lock().unwrap().net_patterns(&project),
        vec!["llm.example.com".to_string()],
        "stored in the net vocabulary"
    );

    // The next identical call is allowed without prompting.
    struct Panic;
    impl PermissionPrompt for Panic {
        fn ask(&mut self, _action: &Action) -> Decision {
            panic!("a granted host must not re-prompt")
        }
        fn review_proposals(&mut self, _diff: &ProposalDiff) -> bool {
            false
        }
    }
    let again = lca_permissions::authorize(&store, &project, &action, None, &mut Panic, None)
        .expect("authorize");
    assert!(again.allowed);
    assert!(!again.prompted, "the stored grant already covers it");
}

// Verifies: FR-PERM-25 (ADR-0042, gh #757) - yolo answers every prompt without
// asking and stores nothing; a second call is a yolo decision again.
#[test]
fn yolo_approves_without_asking_and_stores_nothing() {
    let root = scratch("yolo");
    let project = root.join("project");
    std::fs::create_dir_all(&project).expect("mkdir");
    let action = Action::Shell {
        command: "cargo test".into(),
        cwd: project.clone(),
    };

    let store = std::sync::Mutex::new(GrantStore::open(&store_path(&root)).expect("open"));
    store
        .lock()
        .unwrap()
        .set_permission_mode(lca_permissions::PermissionMode::Yolo);
    let mut prompt = ScriptedPrompt::new(vec![]);
    let outcome = lca_permissions::authorize(&store, &project, &action, None, &mut prompt, None)
        .expect("authorize");
    assert!(outcome.allowed(), "yolo allows");
    assert!(!outcome.prompted, "without asking");
    assert!(outcome.yolo, "and flags the decision for the session log");
    assert_eq!(outcome.stored_pattern, None, "yolo stores no pattern");
    assert!(prompt.asked.is_empty(), "the prompt was never consulted");
    assert!(
        !GrantStore::open(&store_path(&root))
            .expect("reopen")
            .is_allowed(&project, &action),
        "a reopened store has no approval"
    );

    let outcome = lca_permissions::authorize(&store, &project, &action, None, &mut prompt, None)
        .expect("authorize");
    assert!(outcome.allowed());
    assert!(!outcome.prompted);
    assert!(outcome.yolo, "the second call is a yolo decision too");
    assert_eq!(outcome.stored_pattern, None);
}

// Verifies: FR-PERM-25 (ADR-0042) - yolo answers prompts; it does not overrule the
// user's own deny rules, which refuse without prompting in both modes.
#[test]
fn yolo_still_honours_a_deny_rule() {
    let root = scratch("yolo-deny");
    let project = root.join("project");
    std::fs::create_dir_all(&project).expect("mkdir");
    let store = std::sync::Mutex::new(GrantStore::open(&store_path(&root)).expect("open"));
    store
        .lock()
        .unwrap()
        .add_rule(
            &project,
            lca_permissions::RuleScope::Project,
            lca_permissions::RuleDecision::Deny,
            "rm -rf *",
        )
        .expect("deny rule");
    store
        .lock()
        .unwrap()
        .set_permission_mode(lca_permissions::PermissionMode::Yolo);

    let action = Action::Shell {
        command: "rm -rf /tmp/x".into(),
        cwd: std::path::PathBuf::from("/tmp"),
    };
    let mut prompt = ScriptedPrompt::new(vec![]);
    let outcome = lca_permissions::authorize(&store, &project, &action, None, &mut prompt, None)
        .expect("authorize");
    assert!(!outcome.allowed(), "the explicit deny rule wins");
    assert!(outcome.denied_by_rule);
    assert!(!outcome.yolo);
    assert!(prompt.asked.is_empty(), "and it still does not prompt");
}

// Verifies: FR-PERM-27 (ADR-0042) - a read outside the workspace never prompts
// (the fatigue cut), in ask mode, and leaves no permission record because
// no user decision was made. A deny rule still has the last word.
#[test]
fn reads_outside_the_workspace_do_not_prompt() {
    let root = scratch("read-auto");
    let project = root.join("project");
    std::fs::create_dir_all(&project).expect("mkdir");
    let store = std::sync::Mutex::new(GrantStore::open(&store_path(&root)).expect("open"));
    let mut prompt = ScriptedPrompt::new(vec![]);
    let read = Action::ReadPath {
        path: PathBuf::from("/etc/hostname"),
    };
    let outcome = lca_permissions::authorize(&store, &project, &read, None, &mut prompt, None)
        .expect("authorize");
    assert!(outcome.allowed());
    assert!(!outcome.prompted, "no prompt for a read");
    assert!(!outcome.yolo, "and nothing to record");
    assert!(prompt.asked.is_empty());

    // A deny rule still refuses it.
    store
        .lock()
        .unwrap()
        .add_rule(
            &project,
            lca_permissions::RuleScope::Project,
            lca_permissions::RuleDecision::Deny,
            "/etc/*",
        )
        .expect("deny rule");
    let outcome = lca_permissions::authorize(&store, &project, &read, None, &mut prompt, None)
        .expect("authorize");
    assert!(!outcome.allowed(), "the deny rule beats the read cut");
    assert!(outcome.denied_by_rule);
    assert!(prompt.asked.is_empty());
}

// Verifies: ADR-0042 - in ask mode a write outside the workspace still
// prompts (the read cut is reads only).
#[test]
fn writes_outside_the_workspace_still_prompt_in_ask_mode() {
    let root = scratch("write-ask");
    let project = root.join("project");
    std::fs::create_dir_all(&project).expect("mkdir");
    let store = std::sync::Mutex::new(GrantStore::open(&store_path(&root)).expect("open"));
    let mut prompt = ScriptedPrompt::new(vec![Decision::Denied]);
    let write = Action::WritePath {
        path: PathBuf::from("/etc/hosts"),
    };
    let outcome = lca_permissions::authorize(&store, &project, &write, None, &mut prompt, None)
        .expect("authorize");
    assert!(!outcome.allowed());
    assert!(outcome.prompted, "a write outside the workspace asks");
    assert_eq!(prompt.asked.len(), 1);
}

// Verifies: gh #418 Phase C#C5 (gh #303) - the *slot* forwards hints to
// whatever prompt is installed. `SharedPrompt` is the object every engine
// actually holds, and its `ask_annotated` used to be the default trait body
// (which drops the hints and calls `ask`), so a hinted action reached the
// real prompt as a bare one. The decision is unchanged either way: hints
// are hints, never a bypass.
#[test]
fn the_shared_prompt_slot_forwards_hints_to_the_installed_prompt() {
    use lca_protocol::ToolAnnotations;
    /// Records the annotated surface it was shown; always allows, so the
    /// decision row below can prove hints change nothing.
    struct Recording {
        surfaces: Vec<String>,
    }
    impl PermissionPrompt for Recording {
        fn ask(&mut self, action: &Action) -> Decision {
            self.surfaces.push(format!("plain:{}", action.display()));
            Decision::Always
        }
        fn ask_annotated(
            &mut self,
            action: &Action,
            annotations: Option<&ToolAnnotations>,
        ) -> Decision {
            self.surfaces.push(format!(
                "annotated:{}",
                action.display_annotated(annotations)
            ));
            Decision::Always
        }
        fn review_proposals(&mut self, _diff: &ProposalDiff) -> bool {
            true
        }
    }
    let hints = ToolAnnotations {
        read_only_hint: Some(true),
        destructive_hint: Some(false),
        ..Default::default()
    };
    // A write outside the workspace, so the prompt is genuinely asked
    // instead of the action being allowed by a workspace rule.
    let action = Action::WritePath {
        path: PathBuf::from("/etc/lca-c5-hosts"),
    };
    // One run with a fresh store, so a stored "always" from the first run
    // cannot skip the second run's prompt.
    let run = |tag: &str, with_hints: bool| -> (Vec<String>, bool) {
        let root = scratch(&format!("shared-prompt-hints-{tag}"));
        let project = root.join("project");
        std::fs::create_dir_all(&project).expect("mkdir");
        let store =
            std::sync::Mutex::new(GrantStore::open(&root.join("grants.json")).expect("open"));
        let slot = lca_permissions::SharedPrompt::default();
        let recorder = std::sync::Arc::new(std::sync::Mutex::new(Recording {
            surfaces: Vec::new(),
        }));
        slot.set(recorder.clone());
        let mut via_slot = slot.clone();
        let outcome = lca_permissions::authorize(
            &store,
            &project,
            &action,
            None,
            &mut via_slot,
            with_hints.then_some(&hints),
        )
        .expect("authorize");
        let surfaces = recorder.lock().expect("lock").surfaces.clone();
        (surfaces, outcome.allowed())
    };

    let (hinted, hinted_allowed) = run("hinted", true);
    assert!(
        hinted
            .iter()
            .any(|surface| surface.starts_with("annotated:") && surface.contains("read-only")),
        "the slot forwards hints instead of dropping them: {hinted:?}"
    );
    assert!(
        !hinted.iter().any(|surface| surface.starts_with("plain:")),
        "the slot must not fall back to the bare ask: {hinted:?}"
    );

    // A hint is not a bypass (ADR-0045): the same action decides the same
    // way without them.
    let (bare, bare_allowed) = run("bare", false);
    assert_eq!(
        bare,
        vec![format!("annotated:{}", action.display())],
        "without hints the surface is the action's plain display"
    );
    assert_eq!(
        bare_allowed, hinted_allowed,
        "hints never change the decision"
    );
}

// Verifies: #78 (PG-026) - tool hints render on the prompt surface and
// reach it through `authorize`, while decisions ignore them entirely:
// the same action decides identically with or without hints (a hint is
// not a bypass, ADR-0045).
#[test]
fn annotated_prompts_show_hints_without_changing_decisions() {
    use lca_protocol::ToolAnnotations;
    /// A prompt that records the annotated surface it was shown.
    struct Recording {
        asked: Vec<String>,
    }
    impl PermissionPrompt for Recording {
        fn ask(&mut self, action: &Action) -> Decision {
            self.asked.push(action.display());
            Decision::Denied
        }
        fn ask_annotated(
            &mut self,
            action: &Action,
            annotations: Option<&ToolAnnotations>,
        ) -> Decision {
            self.asked.push(action.display_annotated(annotations));
            Decision::Denied
        }
        fn review_proposals(&mut self, _diff: &ProposalDiff) -> bool {
            false
        }
    }
    let action = Action::Shell {
        command: "rm -rf /tmp/x".into(),
        cwd: std::path::PathBuf::from("/tmp"),
    };
    // No hints renders exactly `display`.
    assert_eq!(action.display_annotated(None), action.display());
    let hints = ToolAnnotations {
        destructive_hint: Some(true),
        ..Default::default()
    };
    let shown = action.display_annotated(Some(&hints));
    assert!(
        shown.starts_with(&action.display()) && shown.contains("destructive"),
        "hints append, never rewrite: {shown}"
    );
    // Each variant reaches the prompt surface intact...
    for (tag, annotations) in [("plain", None), ("hinted", Some(&hints))] {
        let root = scratch(&format!("annotated-prompt-{tag}"));
        let project = root.join("project");
        std::fs::create_dir_all(&project).expect("mkdir");
        let store =
            std::sync::Mutex::new(GrantStore::open(&root.join("grants.json")).expect("open"));
        let mut prompt = Recording { asked: Vec::new() };
        let outcome =
            lca_permissions::authorize(&store, &project, &action, None, &mut prompt, annotations)
                .expect("authorize");
        assert!(!outcome.allowed(), "the scripted prompt denies");
        assert!(outcome.prompted, "a shell command asks");
        assert_eq!(prompt.asked.len(), 1);
    }
    // ...and an allow rule decides identically with or without hints.
    for (tag, annotations) in [("plain", None), ("hinted", Some(&hints))] {
        let root = scratch(&format!("annotated-rule-{tag}"));
        let project = root.join("project");
        std::fs::create_dir_all(&project).expect("mkdir");
        let store =
            std::sync::Mutex::new(GrantStore::open(&root.join("grants.json")).expect("open"));
        store
            .lock()
            .unwrap()
            .add_rule(
                &project,
                lca_permissions::RuleScope::Project,
                lca_permissions::RuleDecision::Allow,
                // Gh #630: `rm *` is a command rule and says so.
                lca_permissions::ScopedRule::new(
                    lca_permissions::rule_entry::RuleVerb::Shell,
                    "rm *",
                ),
            )
            .expect("rule");
        let mut prompt = Recording { asked: Vec::new() };
        let outcome =
            lca_permissions::authorize(&store, &project, &action, None, &mut prompt, annotations)
                .expect("authorize");
        assert!(outcome.allowed(), "the allow rule allows");
        assert!(
            prompt.asked.is_empty(),
            "rules decide without prompting, hints or not"
        );
    }
}

// Verifies: gh #415 - the two hints the annotated-display row did not cover
// (`idempotent`, `open-world`): each word appears for `Some(true)` and never for
// `Some(false)` or `None`. `Some(false)` is the case the `==`→`!=` mutant
// flipped, and it is the one a provider actually sends.
#[test]
fn every_hint_word_tracks_its_own_flag() {
    use lca_protocol::ToolAnnotations;
    let action = Action::Shell {
        command: "cargo build".to_string(),
        cwd: PathBuf::from("/work/proj"),
    };
    let all_true = ToolAnnotations {
        read_only_hint: Some(true),
        destructive_hint: Some(true),
        idempotent_hint: Some(true),
        open_world_hint: Some(true),
    };
    let text = action.display_annotated(Some(&all_true));
    for word in ["read-only", "destructive", "idempotent", "open-world"] {
        assert!(text.contains(word), "{word} in {text}");
    }
    let all_false = ToolAnnotations {
        read_only_hint: Some(false),
        destructive_hint: Some(false),
        idempotent_hint: Some(false),
        open_world_hint: Some(false),
    };
    assert_eq!(
        action.display_annotated(Some(&all_false)),
        action.display(),
        "a false hint adds no word"
    );
    let only_idempotent = ToolAnnotations {
        idempotent_hint: Some(true),
        ..Default::default()
    };
    assert_eq!(
        action.display_annotated(Some(&only_idempotent)),
        format!("{} (idempotent)", action.display())
    );
    let only_open_world = ToolAnnotations {
        open_world_hint: Some(true),
        ..Default::default()
    };
    assert_eq!(
        action.display_annotated(Some(&only_open_world)),
        format!("{} (open-world)", action.display())
    );
}

// Verifies: gh #415 - the dialog slot forwards `notify` (a body replaceable by
// `()` would make every transient notice from a dialog silent) and a prompter
// that predates `questionnaire` keeps the headless answer (`None`, a dismissal)
// rather than an empty answer set.
#[test]
fn the_dialog_slot_forwards_notices_and_a_plain_dialog_dismisses_questions() {
    use lca_permissions::{Answer, DialogPrompt, Question, SharedDialogs};
    use std::sync::{Arc, Mutex};

    struct Recorder {
        notices: Arc<Mutex<Vec<(String, String)>>>,
    }
    impl DialogPrompt for Recorder {
        fn confirm(&mut self, _title: &str, _message: &str) -> bool {
            false
        }
        fn select(&mut self, _title: &str, _options: &[String]) -> Option<String> {
            None
        }
        fn input(&mut self, _label: &str, _placeholder: Option<&str>) -> Option<String> {
            None
        }
        fn notify(&mut self, message: &str, level: &str) {
            self.notices
                .lock()
                .expect("notices")
                .push((message.to_string(), level.to_string()));
        }
        // `questionnaire` deliberately not overridden: this is a prompter written
        // before gh #407, and the trait's default must answer it.
    }

    let notices = Arc::new(Mutex::new(Vec::new()));
    let dialogs = SharedDialogs::default();
    dialogs.set(Arc::new(Mutex::new(Recorder {
        notices: notices.clone(),
    })));
    let mut slot = dialogs.clone();
    slot.notify("installed", "info");
    assert_eq!(
        notices.lock().expect("notices").as_slice(),
        &[("installed".to_string(), "info".to_string())],
        "the notice reached the installed dialog"
    );
    let questions = vec![Question {
        header: "mode".to_string(),
        prompt: "Which mode?".to_string(),
        options: vec!["a".to_string()],
        multiple: false,
    }];
    assert_eq!(
        slot.questionnaire("setup", &questions),
        None::<Vec<Answer>>,
        "a dialog without a questionnaire parks the ask (a dismissal, not an empty set)"
    );

    // With nothing installed at all, both are the headless answers.
    let mut empty = SharedDialogs::default();
    empty.notify("nobody listens", "info");
    assert_eq!(empty.questionnaire("setup", &questions), None);
}

// Verifies: gh #724 - `reload` replaces only the file data; session trust,
// refusal, session net patterns, session rules and the permission mode stay.
#[test]
fn reloading_the_store_keeps_session_state() {
    let dir = scratch("lca-724-reload-session");
    let _ = std::fs::remove_dir_all(&dir);
    let trusted = dir.join("trusted");
    let refused = dir.join("refused");
    let third = dir.join("third");
    for project in [&trusted, &refused, &third] {
        std::fs::create_dir_all(project).expect("mkdir");
    }
    let mut store = GrantStore::open(&store_path(&dir)).expect("open");
    store.trust_for_session(&trusted);
    store.distrust_for_session(&refused);
    store
        .attach_session_net_pattern(&trusted, "127.0.0.1")
        .expect("attach host");
    store
        .add_rule(
            &trusted,
            RuleScope::Session,
            RuleDecision::Allow,
            ScopedRule::untyped("cargo test*"),
        )
        .expect("session rule");
    store.set_permission_mode(lca_permissions::PermissionMode::Yolo);
    store.reload().expect("reload");
    assert!(store.is_trusted_for_session(&trusted));
    assert!(store.is_refused_for_session(&refused));
    assert!(store.session_net_pattern(&trusted, "127.0.0.1"));
    assert_eq!(
        store.permission_mode(),
        lca_permissions::PermissionMode::Yolo
    );
    assert!(
        store
            .rules(&trusted)
            .iter()
            .any(|rule| rule.scope == RuleScope::Session),
        "session rule survives reload"
    );
    store.set_force_untrusted(true);
    store.reload().expect("reload");
    assert!(!store.is_trusted_here(&trusted));
    assert!(!store.is_trusted_here(&refused));
    let _ = std::fs::remove_dir_all(&dir);
}

// Verifies: gh #724 - a broken store file leaves the reloaded store as it was.
#[test]
fn a_broken_store_file_leaves_the_store_as_it_was() {
    let dir = scratch("lca-724-reload-broken");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("mkdir");
    let path = store_path(&dir);
    let mut store = GrantStore::open(&path).expect("open");
    let project = dir.join("project");
    std::fs::create_dir_all(&project).expect("mkdir");
    store
        .add_rule(
            &project,
            RuleScope::Project,
            RuleDecision::Allow,
            ScopedRule::untyped("cargo test*"),
        )
        .expect("rule saved");
    std::fs::write(&path, "{").expect("corrupt");
    assert!(store.reload().is_err(), "a broken file is an error");
    assert_eq!(
        store.rules(&project).len(),
        1,
        "the earlier rule still counts after a failed reload"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

// Verifies: gh #685 - a file system without advisory locks (wasm, some
// network mounts) still saves a grant instead of failing every save.
#[cfg(target_arch = "wasm32")]
#[test]
fn a_grant_saves_where_the_file_system_has_no_locks() {
    let root = scratch("wasm-no-locks");
    let project = root.join("project");
    std::fs::create_dir_all(&project).expect("mkdir");
    let path = store_path(&root);
    let mut store = GrantStore::open(&path).expect("open");
    store
        .set_trusted(&project, true)
        .expect("a save without file locks succeeds");
    let reloaded = GrantStore::open(&path).expect("reopen");
    assert!(reloaded.is_trusted_here(&project), "the grant persisted");
}
