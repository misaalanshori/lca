//! Gh #758: a dangling symlink out of the workspace must ask like any
//! outside write, the resolver must re-resolve after folding `..`, and the
//! write must go to the path that was checked or not at all.
//!
//! Verifies: gh #758.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code.

#[cfg(unix)]
use std::path::{Path, PathBuf};
#[cfg(unix)]
use std::sync::{Arc, Mutex};
#[cfg(unix)]
use std::time::Duration;

#[cfg(unix)]
use lca_core::{Agent, AgentConfig, TurnEvent, TurnSink};
#[cfg(unix)]
use lca_permissions::{
    Action, Decision, FsMode, GrantStore, PermissionPrompt, ProposalDiff, ScopeGrant, ScopeRoots,
};
#[cfg(unix)]
use lca_protocol::{CapabilityError, ToolCall, ToolResultStatus};
#[cfg(unix)]
use lca_session::SessionStore;
#[cfg(unix)]
use lca_testkit::{FakeProvider, fake_usage};
#[cfg(unix)]
use lca_tools::{CancelFlag, Capabilities, CapabilityGrants, NativeOps, ToolExecutor};

#[cfg(unix)]
fn scratch(name: &str) -> (PathBuf, PathBuf, PathBuf) {
    let root = lca_testkit::scratch_path(name);
    let _ = std::fs::remove_dir_all(&root);
    let project = root.join("project");
    let outside = root.join("outside");
    std::fs::create_dir_all(&project).expect("mkdir project");
    std::fs::create_dir_all(&outside).expect("mkdir outside");
    (
        std::fs::canonicalize(&project).expect("canonical project"),
        std::fs::canonicalize(&outside).expect("canonical outside"),
        root,
    )
}

#[cfg(unix)]
fn executor(project: &Path) -> ToolExecutor {
    ToolExecutor::new(
        Arc::new(NativeOps::default()),
        project.to_path_buf(),
        project.to_path_buf(),
        65536,
        Some(Duration::from_secs(30)),
    )
}

#[cfg(unix)]
fn call(name: &str, args: serde_json::Value) -> ToolCall {
    ToolCall {
        call_id: "c1".to_string(),
        name: name.to_string(),
        arguments: args.to_string(),
        parent_call_id: None,
    }
}

// Verifies: gh #758 - a write or edit through a dangling link out of the
// workspace asks, naming the real outside target.
#[cfg(unix)]
#[test]
fn a_write_through_a_dangling_symlink_asks_like_any_outside_write() {
    let (project, outside, _root) = scratch("reg758-dangling");
    let target = outside.join("new.txt");
    std::os::unix::fs::symlink(&target, project.join("notes.txt")).expect("symlink");
    let exec = executor(&project);
    for tool in ["write", "edit"] {
        let args = if tool == "write" {
            serde_json::json!({"path": "notes.txt", "content": "x"})
        } else {
            serde_json::json!({"path": "notes.txt", "oldText": "a", "newText": "b"})
        };
        let action = exec.required_permission(&call(tool, args));
        assert_eq!(
            action,
            Some(Action::WritePath {
                path: target.clone()
            }),
            "{tool} must ask with the canonical outside target"
        );
    }
}

// Verifies: gh #758 - both `..` shapes that used to hide a symlink ask, and
// name the real outside target.
#[cfg(unix)]
#[test]
fn a_missing_component_before_dotdot_does_not_hide_a_symlink() {
    let (project, outside, _root) = scratch("reg758-dotdot");
    std::os::unix::fs::symlink(&outside, project.join("link")).expect("symlink");
    let exec = executor(&project);
    let expected = Some(Action::WritePath {
        path: outside.join("x"),
    });
    for path in ["link/missing/../x", "missing/../link/x"] {
        let action = exec.required_permission(&call(
            "write",
            serde_json::json!({"path": path, "content": "x"}),
        ));
        assert_eq!(action, expected, "path {path} must ask with <outside>/x");
    }
}

#[cfg(unix)]
struct Allow;
#[cfg(unix)]
impl PermissionPrompt for Allow {
    fn ask(&mut self, _action: &Action) -> Decision {
        Decision::Always
    }
    fn review_proposals(&mut self, _diff: &ProposalDiff) -> bool {
        false
    }
}

// Verifies: gh #758 - the fs capability shares the resolver, so the same
// missing-folder shape cannot escape an extension's workspace write.
#[cfg(unix)]
#[test]
fn an_extension_write_cannot_use_a_missing_folder_to_reach_a_link() {
    let (project, outside, root) = scratch("reg758-fs");
    std::os::unix::fs::symlink(&outside, project.join("link")).expect("symlink");
    let store = Arc::new(Mutex::new(
        GrantStore::open(&root.join("grants.json")).expect("store"),
    ));
    let cap = Capabilities::new(
        "session-query",
        CapabilityGrants {
            fs: vec![ScopeGrant::parse("workspace", FsMode::ReadWrite).expect("scope")],
            fs_declared: true,
            ..Default::default()
        },
        ScopeRoots {
            workspace: project.clone(),
            private: root.join("private"),
            home_config: root.join("config"),
            temp: root.join("tmp"),
            state_dir: root.join("data"),
        },
        Arc::new(Mutex::new(Allow)),
        store,
        project.clone(),
        None,
    );
    let err = cap
        .fs_write("workspace", "missing/../link/x", b"escape")
        .expect_err("escaping write refused");
    assert!(matches!(err, CapabilityError::Permission(_)), "{err:?}");
    assert!(!outside.join("x").exists(), "nothing was created outside");
}

// Verifies: gh #758 - a link to a file inside the workspace still writes its
// target without asking, whether the target exists or not, and stays a link.
#[cfg(unix)]
#[tokio::test]
async fn a_link_inside_the_workspace_still_writes_without_asking() {
    let (project, _outside, _root) = scratch("reg758-inside");
    let link = project.join("a.txt");
    let target = project.join("b.txt");
    std::os::unix::fs::symlink(&target, &link).expect("symlink");
    let mut exec = executor(&project);
    let write = call(
        "write",
        serde_json::json!({"path": "a.txt", "content": "first"}),
    );
    let approved = exec.required_permission(&write);
    assert!(
        matches!(&approved, Some(Action::WritePath { path }) if path == &target),
        "the resolved target surfaces for rule matching: {approved:?}"
    );
    let result = exec
        .execute_approved(&write, approved.as_ref(), &mut |_| {}, &CancelFlag::new())
        .await;
    assert_eq!(result.status, ToolResultStatus::Ok, "{}", result.content);
    assert_eq!(std::fs::read_to_string(&target).expect("target"), "first");
    assert!(
        std::fs::symlink_metadata(&link)
            .expect("link meta")
            .file_type()
            .is_symlink(),
        "a.txt stays a link"
    );

    // Present target: read it first so the freshness gate allows the overwrite.
    let read = call("read", serde_json::json!({"path": "b.txt"}));
    let _ = exec
        .execute_approved(&read, None, &mut |_| {}, &CancelFlag::new())
        .await;
    let write = call(
        "write",
        serde_json::json!({"path": "a.txt", "content": "second"}),
    );
    let approved = exec.required_permission(&write);
    assert!(
        matches!(&approved, Some(Action::WritePath { path }) if path == &target),
        "the resolved target surfaces for rule matching: {approved:?}"
    );
    let result = exec
        .execute_approved(&write, approved.as_ref(), &mut |_| {}, &CancelFlag::new())
        .await;
    assert_eq!(result.status, ToolResultStatus::Ok, "{}", result.content);
    assert_eq!(std::fs::read_to_string(&target).expect("target"), "second");
    assert!(
        std::fs::symlink_metadata(&link)
            .expect("link meta")
            .file_type()
            .is_symlink(),
        "a.txt stays a link after overwrite"
    );
}

// Verifies: gh #758 - a file swapped for an outside link after the check is
// refused with the "different place" text, and nothing is created outside.
#[cfg(unix)]
#[tokio::test]
async fn a_file_that_became_a_link_after_the_check_is_not_followed() {
    let (project, outside, _root) = scratch("reg758-race");
    let file = project.join("a.txt");
    std::fs::write(&file, "before").expect("seed");
    let mut exec = executor(&project);
    let write = call(
        "write",
        serde_json::json!({"path": "a.txt", "content": "after"}),
    );
    let approved = exec.required_permission(&write);
    assert!(
        matches!(&approved, Some(Action::WritePath { path }) if path == &file),
        "the resolved target surfaces for rule matching: {approved:?}"
    );
    std::fs::remove_file(&file).expect("remove");
    let escaped = outside.join("new.txt");
    std::os::unix::fs::symlink(&escaped, &file).expect("symlink");
    let result = exec
        .execute_approved(&write, approved.as_ref(), &mut |_| {}, &CancelFlag::new())
        .await;
    assert_eq!(result.status, ToolResultStatus::Error, "{}", result.content);
    assert!(
        result.content.contains("different place"),
        "{}",
        result.content
    );
    assert!(!escaped.exists(), "nothing was created outside");
}

// Verifies: gh #758 - a link loop asks nothing but refuses the write with the
// named no-follow message and leaves both names as links.
#[cfg(unix)]
#[tokio::test]
async fn a_link_loop_is_refused_with_the_named_message() {
    let (project, _outside, _root) = scratch("reg758-loop");
    let a = project.join("a.txt");
    let b = project.join("b.txt");
    std::os::unix::fs::symlink(&b, &a).expect("symlink a");
    std::os::unix::fs::symlink(&a, &b).expect("symlink b");
    let mut exec = executor(&project);
    let write = call(
        "write",
        serde_json::json!({"path": "a.txt", "content": "x"}),
    );
    let approved = exec.required_permission(&write);
    assert!(
        matches!(&approved, Some(Action::WritePath { .. })),
        "the loop's target surfaces for rule matching: {approved:?}"
    );
    let result = exec
        .execute_approved(&write, approved.as_ref(), &mut |_| {}, &CancelFlag::new())
        .await;
    assert_eq!(result.status, ToolResultStatus::Error, "{}", result.content);
    assert!(
        result
            .content
            .contains("the path is a link that cannot be followed safely; nothing was written"),
        "{}",
        result.content
    );
}

#[cfg(unix)]
struct Sink(Vec<TurnEvent>);

#[cfg(unix)]
impl TurnSink for Sink {
    fn on_event(&mut self, event: TurnEvent) {
        self.0.push(event);
    }
}

#[cfg(unix)]
struct PlantingPrompt {
    target: PathBuf,
    outside_target: PathBuf,
    asked: usize,
}

#[cfg(unix)]
impl PermissionPrompt for PlantingPrompt {
    fn ask(&mut self, _action: &Action) -> Decision {
        self.asked += 1;
        let _ = std::fs::remove_file(&self.target);
        std::os::unix::fs::symlink(&self.outside_target, &self.target).expect("plant link");
        Decision::Once
    }
    fn review_proposals(&mut self, _diff: &ProposalDiff) -> bool {
        false
    }
}

// Verifies: gh #758 - a whole turn cannot write through a link planted while
// the permission prompt was open.
#[cfg(unix)]
#[tokio::test]
async fn a_turn_does_not_write_through_a_link_planted_while_it_asked() {
    let (project, outside, root) = scratch("reg758-turn");
    let escaped = outside.join("new.txt");
    let store = SessionStore::new(root.join("data"));
    let session = store.create_session(&project, "test").expect("session");
    let grants = Arc::new(Mutex::new(
        GrantStore::open(&root.join("grants.json")).expect("grants"),
    ));
    grants.lock().expect("lock").trust_for_session(&project);
    let mut tools = executor(&project);
    let provider = FakeProvider::builder()
        .turn(|t| {
            t.tool_call("write", r#"{"path":".env","content":"x"}"#)
                .usage(fake_usage(10, 5, 0, 10))
        })
        .turn(|t| t.text("done").usage(fake_usage(10, 5, 0, 10)))
        .build();
    let config = AgentConfig {
        provider: "fake".to_string(),
        model: "faux-1".to_string(),
        retry_limit: 3,
        retry_base_delay: Duration::ZERO,
        max_iterations: 50,
        ..AgentConfig::default()
    };
    let mut sink = Sink(Vec::new());
    let mut prompt = PlantingPrompt {
        target: project.join(".env"),
        outside_target: escaped.clone(),
        asked: 0,
    };
    let mut agent = Agent::new(
        &store,
        &session,
        &provider,
        &mut tools,
        grants,
        &mut prompt,
        None,
        config,
    );
    let outcome = agent
        .run_turn("write the env file", &mut sink, &CancelFlag::new())
        .await;
    assert_eq!(outcome.status, lca_core::TurnStatus::Ok, "{outcome:?}");
    assert_eq!(prompt.asked, 1, "the sensitive write asks once");
    let results: Vec<_> = sink
        .0
        .iter()
        .filter_map(|event| match event {
            TurnEvent::ToolFinished(result) => Some(result),
            _ => None,
        })
        .collect();
    assert_eq!(results.len(), 1);
    assert_eq!(results[0].status, ToolResultStatus::Error);
    assert!(
        results[0].content.contains("different place"),
        "{}",
        results[0].content
    );
    assert!(!escaped.exists(), "nothing was created outside");
}
