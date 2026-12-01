//! Gh #630's guard, part two: **a project has one trust state**, and the
//! platform's own names and shapes are not a way around the gates.
//!
//! # The defects this pins
//!
//! Trust used to be four overlapping fields - the persisted `trusted` flag, a
//! session trust set, a session distrust set, and the `-na` flag - resolved by
//! two functions that each knew about some of them:
//!
//! * `set_trusted(folder, false)` cleared the persisted flag and **left the
//!   session trust standing**, so a folder the user had just revoked stayed
//!   trusted for the rest of the run;
//! * a session trust and a session distrust could both stand, and the
//!   *allowance* won - the reverse of ADR-0039's "a refusal outranks an
//!   allowance";
//! * the trust prompt's own "no, just for this session" answers recorded
//!   nothing, so the answer did not suppress the question it answered.
//!
//! # The model
//!
//! One resolved state per project ([`lca_permissions::ProjectTrust`]):
//! `Untrusted | SessionDistrusted | SessionTrusted | PersistedTrusted`. The
//! session map holds at most one of the two session states per project, so they
//! cannot disagree; `set_trusted(false)` drops both layers; `-na` is asked first
//! and answers `Untrusted` whatever the project says, because it is a statement
//! about the *configuration*, not about this folder.
//!
//! Verifies: gh #630, docs/security.md, ADR-0039.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code: a panic here is a failed assertion.

use std::path::{Path, PathBuf};

use lca_permissions::{GrantStore, ProjectTrust};

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

fn scratch(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("lca-test-630b-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("create scratch");
    dir
}

fn project_dir(root: &Path) -> PathBuf {
    let project = root.join("project");
    std::fs::create_dir_all(&project).expect("mkdir");
    project
}

/// A store whose file is inside `root`.
fn open(root: &Path) -> GrantStore {
    GrantStore::open(&root.join("grants.json")).expect("open")
}

// Verifies: gh #630 - **revoking trust revokes every layer.** This is the
// issue's own verification line: `TrustFolder` (a session trust), then
// `set_trusted(dir, false)`, then the folder must not be trusted. The old shape
// answered `true` here for the rest of the run, because the revocation only knew
// about the persisted flag - a folder the user had just untrusted kept
// auto-approving workspace-scoped actions.
#[test]
fn revoking_trust_revokes_every_layer() {
    let root = scratch("revoke");
    let project = project_dir(&root);
    let mut store = open(&root);
    store.trust_for_session(&project);
    assert_eq!(store.project_trust(&project), ProjectTrust::SessionTrusted);

    store.set_trusted(&project, false).expect("revoke");
    assert_eq!(
        store.project_trust(&project),
        ProjectTrust::Untrusted,
        "the session trust must not survive a revocation"
    );
    assert!(!store.is_trusted_here(&project));
    assert!(!store.is_trusted_for_session(&project));
    assert!(!store.is_trusted(&project));

    // The persisted layer, the same way round: a folder trusted earlier and
    // revoked now is untrusted, and stays untrusted after a reload (the flag is
    // what was written).
    let root = scratch("revoke-persisted");
    let project = project_dir(&root);
    let mut store = open(&root);
    store.set_trusted(&project, true).expect("trust");
    assert_eq!(
        store.project_trust(&project),
        ProjectTrust::PersistedTrusted
    );
    store.set_trusted(&project, false).expect("revoke");
    assert_eq!(store.project_trust(&project), ProjectTrust::Untrusted);
    let reloaded = open(&root);
    assert_eq!(
        reloaded.project_trust(&project),
        ProjectTrust::Untrusted,
        "the revocation is what was persisted"
    );
}

// Verifies: gh #630 - **a session refusal outranks a session trust**, and it
// outranks a *persisted* trust too. Two sets let both stand and let the
// allowance win; one map with one entry per project cannot, and the later
// answer is the one that holds - the same order ADR-0039 gives a deny rule over
// an allow rule.
#[test]
fn a_session_distrust_outranks_a_session_trust() {
    let root = scratch("distrust");
    let project = project_dir(&root);
    let mut store = open(&root);

    store.trust_for_session(&project);
    store.distrust_for_session(&project);
    assert_eq!(
        store.project_trust(&project),
        ProjectTrust::SessionDistrusted
    );
    assert!(!store.is_trusted_here(&project), "the refusal wins");
    assert!(store.is_refused_for_session(&project));

    // And a persisted grant does not outrank it either: the refusal is newer.
    let root = scratch("distrust-persisted");
    let project = project_dir(&root);
    let mut store = open(&root);
    store.set_trusted(&project, true).expect("trust");
    store.distrust_for_session(&project);
    assert_eq!(
        store.project_trust(&project),
        ProjectTrust::SessionDistrusted
    );
    assert!(
        !store.is_trusted(&project),
        "the persisted flag is still on disk, but this run does not act on it"
    );

    // Reversing the order reverses the answer: an explicit trust given after a
    // refusal is the newer decision.
    store.trust_for_session(&project);
    assert!(store.is_trusted_here(&project));
    assert!(!store.is_refused_for_session(&project));
}

// Verifies: gh #630 - **an explicit persisted trust clears a session refusal.**
// `set_trusted(dir, true)` after a refusal that outranked the stored flag must
// leave the folder trusted, or the user's newest answer would be silently
// ignored - the mirror of the revocation bug.
#[test]
fn an_explicit_trust_clears_a_session_refusal() {
    let root = scratch("clear-refusal");
    let project = project_dir(&root);
    let mut store = open(&root);
    store.distrust_for_session(&project);
    store.set_trusted(&project, true).expect("trust");
    assert_eq!(
        store.project_trust(&project),
        ProjectTrust::PersistedTrusted
    );
    assert!(store.is_trusted_here(&project));
    assert!(!store.is_refused_for_session(&project));
}

// Verifies: gh #630 - **`-na` is a configuration statement, not a fifth state.**
// It is asked first in the resolution, so it answers `Untrusted` whatever the
// project's own state is, and lifting it restores exactly what the project said
// (a session trust, a persisted trust, or a refusal) rather than clearing it.
// That is why it is a resolution input and not a variant: what the user did
// about *this folder* must survive the flag being lifted.
#[test]
fn forced_untrusted_overrides_without_erasing_the_projects_own_state() {
    let root = scratch("forced");
    let project = project_dir(&root);
    let mut store = open(&root);
    store.set_trusted(&project, true).expect("trust");

    store.set_force_untrusted(true);
    assert_eq!(store.project_trust(&project), ProjectTrust::Untrusted);
    assert!(!store.is_trusted_here(&project));
    assert!(!store.is_trusted(&project));

    store.set_force_untrusted(false);
    assert_eq!(
        store.project_trust(&project),
        ProjectTrust::PersistedTrusted,
        "lifting the flag restores the project's own answer"
    );
}

// Verifies: gh #630 - **a version-1 store's `trusted: true` reads back as
// `PersistedTrusted`.** The fixture is version 1 with bare-string rules; this
// row adds a project entry (its key is a canonical path, which a checked-in
// fixture cannot name) and pins that the migration of the *shape* left trust
// alone: the session states were never persisted, so nothing else moves.
#[test]
fn a_version_one_store_keeps_its_persisted_trust() {
    let root = scratch("v1-trust");
    let project = project_dir(&root);
    let key = lca_permissions::canonical_key(&project);
    let fixture = format!(
        r#"{{
  "version": 1,
  "rules": {{ "allow": ["*.py"], "deny": ["rm -rf /"] }},
  "projects": {{ "{key}": {{ "trusted": true }} }}
}}"#
    );
    let path = root.join("grants.json");
    std::fs::write(&path, &fixture).expect("write v1 store");

    let store = GrantStore::open(&path).expect("a version-1 store still loads");
    assert_eq!(
        store.project_trust(&project),
        ProjectTrust::PersistedTrusted
    );
    assert!(store.is_trusted_here(&project));
    assert_eq!(
        std::fs::read_to_string(&path).expect("read back"),
        fixture,
        "loading rewrites nothing"
    );

    // The shipped fixture (global rules only) parses, and a project it does not
    // name is untrusted - not trusted by the file's mere presence.
    let shipped = repo_root().join("tests/data/grants-v1/grants.json");
    let store = GrantStore::open(&shipped).expect("the shipped fixture loads");
    assert_eq!(store.project_trust(&project), ProjectTrust::Untrusted);
}

// Verifies: gh #630 - **the trust panel can say why.** The interface showed two
// booleans' worth of state and had no way to tell "you refused this" from
// "nobody has answered"; one word per state is what the panel prints, so a
// state that cannot name itself is a state the user cannot see.
#[test]
fn each_trust_state_says_what_it_is_in_the_users_words() {
    assert_eq!(ProjectTrust::Untrusted.word(), "not trusted");
    assert_eq!(
        ProjectTrust::SessionDistrusted.word(),
        "not trusted (for this session)"
    );
    assert_eq!(
        ProjectTrust::SessionTrusted.word(),
        "trusted (for this session)"
    );
    assert_eq!(ProjectTrust::PersistedTrusted.word(), "trusted");
    assert!(ProjectTrust::PersistedTrusted.is_persisted());
    assert!(!ProjectTrust::SessionTrusted.is_persisted());
    assert!(ProjectTrust::SessionDistrusted.is_refused());
    assert!(!ProjectTrust::SessionDistrusted.is_trusted());
}

// Verifies: gh #630 - **the trust prompt's own "no" answers record the
// refusal.** Both places recorded nothing: the project-trust vote's
// unremembered "no", and the `/trust` panel's "stays untrusted for this
// session". Either way the refusal was forgotten, `is_refused_for_session` stayed
// false, and the gate that suppresses the ask re-asked - an answer that does not
// answer. A structural row, because the fix is one call in a TUI hook and a
// behavioural row would have to drive a pane to see a prompt it must not see.
#[test]
fn both_untrusted_for_this_session_answers_record_the_refusal() {
    let hooks = std::fs::read_to_string(repo_root().join("crates/lca-cli/src/tui/hooks.rs"))
        .expect("hooks");
    assert_eq!(
        hooks.matches("distrust_for_session(&cwd)").count(),
        2,
        "the vote's unremembered no and the panel's session no both record it"
    );
    // The panel's branch: the refusal is recorded in the arm that says so.
    let at = hooks
        .find("stays untrusted for this session")
        .expect("the copy");
    let arm = &hooks[at.saturating_sub(400)..at];
    assert!(
        arm.contains("distrust_for_session(&cwd)"),
        "the panel records the refusal it reports: {arm}"
    );
}

// Verifies: gh #630 - **the grants view prints the resolved state, not a
// boolean.** `/grants` used to say "untrusted (run /trust)" for both "you
// refused this for the session" and "nobody has answered", which are different
// facts and different next actions. `docs/security.md` states the four words, so
// the row checks the panel takes them from the state rather than spelling its
// own.
#[test]
fn the_grants_view_says_which_trust_state_holds() {
    let hooks = std::fs::read_to_string(repo_root().join("crates/lca-cli/src/tui/hooks.rs"))
        .expect("hooks");
    let at = hooks.find("subject: \"trust\"").expect("the trust row");
    let row = &hooks[at..at + 700];
    assert!(
        row.contains("store.project_trust(&cwd)") && row.contains("state.word()"),
        "the row prints the resolved state: {row}"
    );
    // No two states share a word, or the panel would still conflate them.
    let states = [
        ProjectTrust::Untrusted,
        ProjectTrust::SessionDistrusted,
        ProjectTrust::SessionTrusted,
        ProjectTrust::PersistedTrusted,
    ];
    let words: std::collections::BTreeSet<&str> = states.iter().map(|s| s.word()).collect();
    assert_eq!(
        words.len(),
        states.len(),
        "four states, four words: {words:?}"
    );
}
