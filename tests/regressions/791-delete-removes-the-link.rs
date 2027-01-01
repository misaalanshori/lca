//! Gh #791: deleting a symbolic link removes the link itself, never its target.
//!
//! Verifies: gh #791 - a link to a file is removed while the target survives,
//! a deny rule on either the link or its target refuses the delete, and
//! `/revert latest` after a turn added `CLAUDE.md -> AGENTS.md` removes the
//! link and keeps `AGENTS.md`.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code.
#![cfg(unix)] // symlink creation needs Developer Mode on Windows; fs_delete_223 carries the Windows twin.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use lca_permissions::rule_entry::compile;
use lca_permissions::{
    Decision, FsMode, GrantStore, PermissionPrompt, ProposalDiff, RuleDecision, RuleScope,
    ScopeGrant, ScopeRoots,
};
use lca_protocol::CapabilityError;
use lca_tools::{Capabilities, CapabilityGrants};

struct Allow;
impl PermissionPrompt for Allow {
    fn ask(&mut self, _a: &lca_permissions::Action) -> Decision {
        Decision::Always
    }
    fn review_proposals(&mut self, _d: &ProposalDiff) -> bool {
        true
    }
}

fn workspace_grants() -> CapabilityGrants {
    CapabilityGrants {
        fs: vec![ScopeGrant::parse("workspace", FsMode::ReadWrite).unwrap()],
        fs_declared: true,
        ..Default::default()
    }
}

fn engine(tag: &str, grants: CapabilityGrants) -> (PathBuf, Capabilities, Arc<Mutex<GrantStore>>) {
    let root = lca_testkit::scratch_path(&format!("reg791-{tag}"));
    let _ = std::fs::remove_dir_all(&root);
    for dir in ["workspace", "private", "config", "data", "tmp"] {
        std::fs::create_dir_all(root.join(dir)).unwrap();
    }
    let prompt: Arc<Mutex<dyn PermissionPrompt>> = Arc::new(Mutex::new(Allow));
    let store = Arc::new(Mutex::new(
        GrantStore::open(&root.join("grants.json")).unwrap(),
    ));
    let project = root.join("workspace");
    let cap = Capabilities::new(
        "revert",
        grants,
        ScopeRoots {
            workspace: project.clone(),
            private: root.join("private"),
            home_config: root.join("config"),
            temp: root.join("tmp"),
            state_dir: root.join("data"),
        },
        prompt,
        store.clone(),
        project,
        None,
    );
    (root, cap, store)
}

// Verifies: gh #791 - exactly the issue's reproduction: deleting CLAUDE.md
// removes the link and keeps AGENTS.md.
#[cfg(unix)]
#[test]
fn fs_delete_removes_a_link_and_keeps_its_target() {
    let (root, cap, _) = engine("link", workspace_grants());
    let ws = root.join("workspace");
    std::fs::write(ws.join("AGENTS.md"), "rules\n").unwrap();
    std::os::unix::fs::symlink("AGENTS.md", ws.join("CLAUDE.md")).unwrap();
    cap.fs_delete("workspace", "CLAUDE.md")
        .expect("the link goes");
    assert_eq!(
        std::fs::read_to_string(ws.join("AGENTS.md")).unwrap(),
        "rules\n"
    );
    assert!(std::fs::symlink_metadata(ws.join("CLAUDE.md")).is_err());
    let _ = std::fs::remove_dir_all(&root);
}

// Verifies: gh #791 - a deny rule on the link's target refuses deleting the
// link, and a deny rule on the link name refuses too.
#[cfg(unix)]
#[test]
fn a_deny_rule_on_either_name_refuses_deleting_the_link() {
    for denied in ["AGENTS.md", "CLAUDE.md"] {
        let (root, cap, store) = engine(
            &format!("deny-{}", denied.replace('.', "-")),
            workspace_grants(),
        );
        let ws = root.join("workspace");
        std::fs::write(ws.join("AGENTS.md"), "rules\n").unwrap();
        std::os::unix::fs::symlink("AGENTS.md", ws.join("CLAUDE.md")).unwrap();
        let compiled = compile(&format!("write {denied}"), &ws).unwrap();
        store
            .lock()
            .unwrap()
            .add_rule(&ws, RuleScope::Project, RuleDecision::Deny, compiled)
            .unwrap();

        let err = cap.fs_delete("workspace", "CLAUDE.md").expect_err("denied");
        assert!(
            matches!(err, CapabilityError::Permission(_)),
            "deny {denied}: {err:?}"
        );
        assert_eq!(
            std::fs::read_to_string(ws.join("AGENTS.md")).unwrap(),
            "rules\n"
        );
        assert!(
            std::fs::symlink_metadata(ws.join("CLAUDE.md")).is_ok(),
            "deny {denied}: the link survives"
        );
        let _ = std::fs::remove_dir_all(&root);
    }
}

struct CapFs {
    cap: Capabilities,
}

impl revert::store::RevertFs for CapFs {
    fn read(&self, scope: &str, path: &str) -> Result<Option<Vec<u8>>, String> {
        match self.cap.fs_read(scope, path) {
            Ok(bytes) => Ok(Some(bytes)),
            Err(CapabilityError::NotFound(_)) => Ok(None),
            Err(err) => Err(err.to_string()),
        }
    }

    fn write(&self, scope: &str, path: &str, bytes: &[u8]) -> Result<(), String> {
        self.cap
            .fs_write(scope, path, bytes)
            .map_err(|err| err.to_string())
    }

    fn delete(&self, scope: &str, path: &str) -> Result<(), String> {
        match self.cap.fs_delete(scope, path) {
            Ok(()) | Err(CapabilityError::NotFound(_)) => Ok(()),
            Err(err) => Err(err.to_string()),
        }
    }

    fn list(&self, scope: &str, path: &str) -> Result<Vec<String>, String> {
        match self.cap.fs_list(scope, path) {
            Ok(entries) => Ok(entries),
            Err(CapabilityError::NotFound(_)) => Ok(Vec::new()),
            Err(err) => Err(err.to_string()),
        }
    }

    fn stat(&self, scope: &str, path: &str) -> Result<Option<revert::store::Stat>, String> {
        match self.cap.fs_stat(scope, path) {
            Ok((is_dir, len)) => Ok(Some(revert::store::Stat { is_dir, len })),
            Err(CapabilityError::NotFound(_)) => Ok(None),
            Err(err) => Err(err.to_string()),
        }
    }
}

struct NoDialogs;
impl revert::commands::RevertDialogs for NoDialogs {
    fn select(&mut self, _title: &str, _options: &[String]) -> Result<Option<String>, String> {
        Ok(None)
    }
    fn questionnaire(
        &mut self,
        _title: &str,
        _questions: &[revert::commands::Question],
    ) -> Result<Option<Vec<revert::commands::Answer>>, String> {
        Ok(None)
    }
}

fn revert_grants() -> CapabilityGrants {
    CapabilityGrants {
        fs: vec![
            ScopeGrant::parse("workspace", FsMode::ReadWrite).unwrap(),
            ScopeGrant::parse("private", FsMode::ReadWrite).unwrap(),
        ],
        fs_declared: true,
        ..Default::default()
    }
}

fn assert_link_kept_target(ws: &Path, agents: &str) {
    assert_eq!(
        std::fs::read_to_string(ws.join("AGENTS.md")).unwrap(),
        agents
    );
    assert!(
        std::fs::symlink_metadata(ws.join("CLAUDE.md")).is_err(),
        "CLAUDE.md link was removed"
    );
}

// Verifies: gh #791 - `/revert latest` after a turn created
// `CLAUDE.md -> AGENTS.md` removes the link and keeps AGENTS.md.
#[cfg(unix)]
#[test]
fn revert_latest_removes_the_added_link_and_keeps_agents_md() {
    let (root, cap, _) = engine("revert", revert_grants());
    let ws = root.join("workspace");
    std::fs::write(ws.join("AGENTS.md"), "rules\n").unwrap();
    let fs = CapFs { cap };
    revert::store::take_pre_turn(&fs, Some("s1")).unwrap();
    std::os::unix::fs::symlink("AGENTS.md", ws.join("CLAUDE.md")).unwrap();
    revert::store::take_post_turn(&fs, Some("s1"), "ok").unwrap();

    let out = revert::commands::run_command(&fs, &mut NoDialogs, Some("s1"), "latest")
        .expect("revert latest succeeds");

    assert!(out.contains("reverted"), "{out}");
    assert_link_kept_target(&ws, "rules\n");
    let _ = std::fs::remove_dir_all(&root);
}
