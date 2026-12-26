//! Gh #751: a saved permission rule can be removed from `/grants`,
//! `/permissions`, and `lca permissions`, and a bare deny is not labelled as
//! a read-only legacy rule.
//!
//! Verifies: FR-PERM-21/22, ADR-0039. Every row starts with `// Verifies: gh #751`.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code: a panic here is a failed assertion.

use std::path::{Path, PathBuf};
use std::process::Command;

use lca_permissions::rule_entry::RuleVerb;
use lca_permissions::{Action, GrantStore, RuleDecision, RuleScope, RuleView, ScopedRule};

fn binary() -> Option<PathBuf> {
    let manifest = Path::new(env!("CARGO_MANIFEST_DIR"));
    ["target/debug/lca", "target/release/lca"]
        .iter()
        .map(|relative| manifest.join(relative))
        .find(|path| path.is_file())
}

struct World {
    home: PathBuf,
    project: PathBuf,
    grants: PathBuf,
}

fn world(name: &str) -> World {
    let root = lca_testkit::scratch_path(&format!("regression-751-{name}"));
    let _ = std::fs::remove_dir_all(&root);
    let home = root.join("home");
    let project = root.join("project");
    std::fs::create_dir_all(home.join(".lca")).expect("mkdir home");
    std::fs::create_dir_all(&project).expect("mkdir project");
    let project = std::fs::canonicalize(&project).expect("canonical project");
    let grants = home.join(".lca/grants.json");
    World {
        home,
        project,
        grants,
    }
}

impl World {
    fn run(&self, args: &[&str]) -> (String, String, i32) {
        let binary = binary().expect("the lca binary is built (harness-absence guard)");
        let out = Command::new(binary)
            .args(args)
            .current_dir(&self.project)
            .env("HOME", &self.home)
            .env("USERPROFILE", &self.home)
            .env("LCA_UPDATE_CHECK", "false")
            .output()
            .expect("run lca");
        (
            String::from_utf8_lossy(&out.stdout).into_owned(),
            String::from_utf8_lossy(&out.stderr).into_owned(),
            out.status.code().unwrap_or(-1),
        )
    }
}

// Verifies: gh #751 - a global deny rule is removed by the command line, the
// list no longer shows it, and a reopened store no longer refuses the action.
#[test]
fn a_global_deny_can_be_removed_by_command() {
    if binary().is_none() {
        eprintln!("skip: the lca binary is not built in this run (harness-absence rule)");
        return;
    }
    let world = world("global-remove");
    let mut store = GrantStore::open(&world.grants).expect("open");
    store
        .add_rule(
            &world.project,
            RuleScope::Global,
            RuleDecision::Deny,
            ScopedRule::new(RuleVerb::Shell, "git push*"),
        )
        .expect("seed rule");
    drop(store);

    let (stdout, stderr, code) = world.run(&[
        "permissions",
        "remove",
        "--scope",
        "global",
        "deny",
        "shell",
        "git",
        "push*",
    ]);
    assert_eq!(
        code, 0,
        "stdout: {stdout}
stderr: {stderr}"
    );
    assert!(
        stdout.contains("removed the global rule: deny shell git push*"),
        "{stdout}"
    );
    let (stdout, _, code) = world.run(&["permissions", "list"]);
    assert_eq!(code, 0);
    assert!(stdout.contains("no permission rules"), "{stdout}");
    let store = GrantStore::open(&world.grants).expect("reopen");
    let action = Action::Shell {
        command: "git push origin main".to_string(),
        cwd: world.project.clone(),
    };
    assert!(
        !store.rule_denied(&world.project, &action),
        "the removed global deny no longer applies"
    );
}

// Verifies: gh #751 - a name that matches nothing removes nothing, lists the
// rules that exist, and exits 2 with the text on stderr.
#[test]
fn a_name_that_matches_nothing_removes_nothing() {
    if binary().is_none() {
        eprintln!("skip: the lca binary is not built in this run (harness-absence rule)");
        return;
    }
    let world = world("no-match");
    let mut store = GrantStore::open(&world.grants).expect("open");
    store
        .add_rule(
            &world.project,
            RuleScope::Project,
            RuleDecision::Deny,
            ScopedRule::new(RuleVerb::Shell, "git push*"),
        )
        .expect("seed rule");
    drop(store);
    let before = std::fs::read(&world.grants).expect("read before");

    let (stdout, stderr, code) = world.run(&["permissions", "remove", "deny", "git*"]);
    assert_eq!(
        code, 2,
        "stdout: {stdout}
stderr: {stderr}"
    );
    assert!(
        stderr.contains("no project rule matches: deny git*"),
        "{stderr}"
    );
    assert!(
        stderr.contains("[project] deny shell git push*"),
        "{stderr}"
    );
    assert_eq!(
        std::fs::read(&world.grants).expect("read after"),
        before,
        "the file is unchanged"
    );
}

// Verifies: gh #751 - a bare deny has no read-only limit; a bare allow keeps
// the legacy suffix.
#[test]
fn a_bare_deny_is_not_called_a_read_rule() {
    let deny = RuleView {
        scope: RuleScope::Project,
        decision: RuleDecision::Deny,
        pattern: "git push*".to_string(),
        verb: None,
    };
    assert_eq!(deny.label(), "git push*");
    let allow = RuleView {
        scope: RuleScope::Project,
        decision: RuleDecision::Allow,
        pattern: "*.py".to_string(),
        verb: None,
    };
    assert_eq!(allow.label(), "*.py (legacy: reads only)");
}
