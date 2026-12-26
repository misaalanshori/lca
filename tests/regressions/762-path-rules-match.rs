//! Gh #762: a path rule matches the file it names, on every system.
//!
//! Verifies: gh #762 - full paths, `/` vs `\`, case, `~`, `..`, a folder ending
//! in `/`, a linked folder, and `./*` all compare in one spelling per file.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code.

use std::path::{Path, PathBuf};
use std::sync::Mutex;

use lca_permissions::rule_entry::{RuleVerb, compile};
use lca_permissions::{
    Action, Decision, GrantStore, PermissionPrompt, ProposalDiff, RuleDecision, RuleScope,
};

struct NoPrompt;

impl PermissionPrompt for NoPrompt {
    fn ask(&mut self, _action: &Action) -> Decision {
        Decision::Denied
    }
    fn review_proposals(&mut self, _diff: &ProposalDiff) -> bool {
        false
    }
}

struct Fixture {
    root: PathBuf,
    project: PathBuf,
    key: PathBuf,
    other: PathBuf,
    link: PathBuf,
}

fn fixture(name: &str) -> Fixture {
    let root = lca_testkit::scratch_path(&format!("reg762-{name}"));
    let _ = std::fs::remove_dir_all(&root);
    let ws = root.join("ws");
    let other = root.join("other");
    std::fs::create_dir_all(ws.join("secrets")).expect("mkdir secrets");
    std::fs::create_dir_all(&other).expect("mkdir other");
    std::fs::write(ws.join("secrets/Key.txt"), "secret").expect("write key");
    std::fs::write(other.join("O.txt"), "neighbour").expect("write other");
    let link = root.join("link");
    link_dir(&link, &ws);
    let project = std::fs::canonicalize(&ws).expect("canonical project");
    let key = project.join("secrets/Key.txt");
    let other = std::fs::canonicalize(&other)
        .expect("canonical other")
        .join("O.txt");
    Fixture {
        root,
        project,
        key,
        other,
        link,
    }
}

#[cfg(unix)]
fn link_dir(link: &Path, target: &Path) {
    std::os::unix::fs::symlink(target, link).expect("symlink");
}

#[cfg(windows)]
fn link_dir(link: &Path, target: &Path) {
    let status = std::process::Command::new("cmd")
        .args(["/C", "mklink", "/J"])
        .arg(link)
        .arg(target)
        .status()
        .expect("mklink");
    assert!(status.success(), "junction created");
}

fn store_for(root: &Path, tag: &str) -> Mutex<GrantStore> {
    Mutex::new(GrantStore::open(&root.join(format!("grants-{tag}.json"))).expect("open store"))
}

fn add_read_rule(store: &Mutex<GrantStore>, project: &Path, decision: RuleDecision, typed: &str) {
    let compiled = compile(&format!("read {typed}"), project)
        .unwrap_or_else(|err| panic!("`read {typed}` compiles: {err}"));
    store
        .lock()
        .unwrap()
        .add_rule(project, RuleScope::Project, decision, compiled)
        .expect("add rule");
}

fn authorize_read(
    store: &Mutex<GrantStore>,
    project: &Path,
    target: &Path,
) -> lca_permissions::Outcome {
    let action = Action::ReadPath {
        path: target.to_path_buf(),
    };
    let mut prompt = NoPrompt;
    lca_permissions::authorize(store, project, &action, None, &mut prompt, None).expect("authorize")
}

fn assert_denied(f: &Fixture, tag: &str, typed: &str, target: &Path) {
    let store = store_for(&f.root, tag);
    add_read_rule(&store, &f.project, RuleDecision::Deny, typed);
    let outcome = authorize_read(&store, &f.project, target);
    assert!(
        !outcome.allowed() && outcome.denied_by_rule && !outcome.prompted,
        "`read {typed}` must refuse {target:?} (got {outcome:?})"
    );
}

// Verifies: gh #762 - every spelling of the file's path matches it.
#[test]
fn a_path_rule_refuses_the_file_it_names_in_every_spelling() {
    let f = fixture("spellings");
    let key = f.key.clone();
    let mut rows: Vec<(String, PathBuf)> = vec![
        ("secrets/Key.txt".to_string(), key.clone()),
        ("secrets/*".to_string(), key.clone()),
        (
            format!("{}/secrets/Key.txt", f.project.display()),
            key.clone(),
        ),
        (format!("{}/secrets/*", f.project.display()), key.clone()),
        (format!("{}/secrets/Key.txt", f.link.display()), key.clone()),
        ("secrets/".to_string(), key.clone()),
        ("../other/O.txt".to_string(), f.other.clone()),
        ("./*".to_string(), key.clone()),
        ("./".to_string(), key.clone()),
    ];
    if cfg!(windows) {
        rows.push(("secrets\\Key.txt".to_string(), key.clone()));
    }
    if cfg!(windows) || cfg!(target_os = "macos") {
        rows.push(("key.txt".to_string(), key.clone()));
    }
    for (index, (typed, target)) in rows.iter().enumerate() {
        assert_denied(&f, &format!("row{index}"), typed, target);
    }
    if let Some(home) = std::env::home_dir() {
        assert_denied(&f, "home", "~/x/*", &home.join("x/f.txt"));
    }
    // A path that names nothing here does not match.
    let store = store_for(&f.root, "nope");
    add_read_rule(&store, &f.project, RuleDecision::Deny, "nope/*");
    let outcome = authorize_read(&store, &f.project, &key);
    assert!(
        outcome.allowed() && !outcome.denied_by_rule,
        "`nope/*` must not refuse the key: {outcome:?}"
    );
}

// Verifies: gh #762 - `./*` and `./` cover this project and stop at it.
#[test]
fn a_rule_for_this_folder_stops_at_this_folder() {
    let f = fixture("folder");
    for (tag, typed) in [("dotstar", "./*"), ("dotslash", "./")] {
        let store = store_for(&f.root, tag);
        add_read_rule(&store, &f.project, RuleDecision::Deny, typed);
        let key = authorize_read(&store, &f.project, &f.key);
        assert!(
            !key.allowed() && key.denied_by_rule,
            "`{typed}` refuses the project file: {key:?}"
        );
        let other = authorize_read(&store, &f.project, &f.other);
        assert!(
            other.allowed() && !other.denied_by_rule,
            "`{typed}` must not refuse a sibling folder: {other:?}"
        );

        let store = store_for(&f.root, &format!("{tag}-allow"));
        add_read_rule(&store, &f.project, RuleDecision::Allow, typed);
        let key = authorize_read(&store, &f.project, &f.key);
        assert!(
            key.allowed() && key.allowed_by_rule,
            "`{typed}` allows the project file: {key:?}"
        );
        let other = authorize_read(&store, &f.project, &f.other);
        assert!(
            !other.allowed_by_rule,
            "`{typed}` must not allow a sibling folder: {other:?}"
        );
    }
}

// Verifies: gh #762 - a full path stored by an older version with another
// capitalisation or separator begins to match.
#[cfg(windows)]
#[test]
fn a_rule_stored_by_an_older_version_starts_to_match() {
    let f = fixture("older");
    let key_text = lca_permissions::canonical_key(&f.project);
    let plain = f
        .project
        .display()
        .to_string()
        .strip_prefix(r"\\?\")
        .unwrap_or(&f.project.display().to_string())
        .replace('/', "\\");
    let pattern = format!(r"{plain}\secrets\Key.txt");
    let path = f.root.join("grants-v2.json");
    let body = serde_json::json!({
        "version": 2,
        "rules": {"allow": [], "deny": []},
        "projects": {
            key_text: {
                "trusted": false,
                "patterns": [],
                "proposal_patterns": [],
                "approved_proposals": {},
                "extensions": {},
                "net_patterns": [],
                "rules": {
                    "allow": [],
                    "deny": [{"verb": "read", "pattern": pattern}]
                }
            }
        }
    })
    .to_string();
    std::fs::write(&path, body).expect("write store");
    let store = Mutex::new(GrantStore::open(&path).expect("open"));
    let outcome = authorize_read(&store, &f.project, &f.key);
    assert!(
        !outcome.allowed() && outcome.denied_by_rule,
        "the older full-path rule now matches: {outcome:?}"
    );
}

// Verifies: gh #762 - shell rules still compare command text exactly as typed.
#[test]
fn a_shell_rule_is_compared_as_typed() {
    let f = fixture("shell");
    let store = store_for(&f.root, "shell");
    let compiled = compile("shell C:/tools/x*", &f.project).expect("compiles");
    assert_eq!(compiled.verb, Some(RuleVerb::Shell));
    store
        .lock()
        .unwrap()
        .add_rule(&f.project, RuleScope::Project, RuleDecision::Deny, compiled)
        .expect("add");
    let shell = |command: &str| Action::Shell {
        command: command.to_string(),
        cwd: f.project.clone(),
    };
    assert!(
        store
            .lock()
            .unwrap()
            .rule_denied(&f.project, &shell("C:/tools/x1")),
        "the slash spelling matches as typed"
    );
    assert!(
        !store
            .lock()
            .unwrap()
            .rule_denied(&f.project, &shell(r"c:\tools\x1")),
        "the backslash/lower-case spelling is not normalised for a command"
    );
}
