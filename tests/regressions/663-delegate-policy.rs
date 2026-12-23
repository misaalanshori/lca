//! GitHub #663: delegated workers inherit the parent's run-scoped policy
//! across the process boundary, while role presets still win and a volatile
//! parent refuses delegation honestly.
//!
//! Verifies: gh #663.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code: a panic here is a failed assertion.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use lca_protocol::{ToolCall, ToolResultStatus};
use lca_tools::{CancelFlag, DelegatePolicy, NativeOps, SessionEnv, ToolExecutor, child_command};

fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

fn read(rel: &str) -> String {
    let path = root().join(rel);
    std::fs::read_to_string(&path).unwrap_or_else(|err| panic!("read {path:?}: {err}"))
}

fn session_env(policy: DelegatePolicy) -> SessionEnv {
    SessionEnv {
        policy,
        session_id: "parent-1".to_string(),
        session_dir: PathBuf::from("/tmp/parent-1"),
        provider: "openai-compatible".to_string(),
        model: "m".to_string(),
        thinking: Some("high".to_string()),
        data_dir: PathBuf::from("/tmp/lca-data"),
    }
}

fn policy() -> DelegatePolicy {
    DelegatePolicy {
        yolo: true,
        approve: true,
        offline: true,
        no_mcp: true,
        no_extensions: true,
        extensions: vec![PathBuf::from("ext.wasm")],
        skills: vec![PathBuf::from("s.md")],
        no_skills: true,
        themes: vec![PathBuf::from("t.toml")],
        no_themes: true,
        no_context_files: true,
        allow_host: vec!["h1".to_string(), "h2".to_string()],
        system_prompt: Some(PathBuf::from("sys.txt")),
        append_system_prompt: Some(PathBuf::from("app.txt")),
        models: Some("zen/*".to_string()),
        ..DelegatePolicy::default()
    }
}

// Verifies: gh #663 - the shared builder translates every run-scoped policy
// field into exact child argv/env, one builder for TUI/headless/ACP; a
// no-session parent refuses before spawning.
#[test]
fn a_delegated_worker_inherits_the_parents_run_scoped_policy() {
    let builder = read("crates/lca-cli/src/run_policy.rs");
    assert!(builder.contains("pub(crate) fn delegate_policy("));
    for path in [
        "crates/lca-cli/src/tui/mod.rs",
        "crates/lca-cli/src/headless.rs",
        "crates/lca-cli/src/acp/worker.rs",
    ] {
        assert!(
            read(path).contains("delegate_policy"),
            "{path} uses the one policy builder"
        );
    }
    assert!(
        read("crates/lca-core/src/lib.rs").contains("delegate_policy"),
        "AgentConfig carries the policy into SessionEnv"
    );
    assert!(
        read("crates/lca-tools/src/delegate.rs")
            .contains("delegation is unavailable under --no-session"),
        "a volatile parent refuses delegate honestly"
    );

    let env = session_env(policy());
    let command =
        child_command("worker", "delegate-1", "do the work", Some(&env)).expect("worker role");
    assert_eq!(
        command.args,
        vec![
            "--mode",
            "json",
            "--session-id",
            "delegate-1",
            "--yolo",
            "--approve",
            "--offline",
            "--no-mcp",
            "--no-extensions",
            "--extension",
            "ext.wasm",
            "--skill",
            "s.md",
            "--no-skills",
            "--theme",
            "t.toml",
            "--no-themes",
            "--no-context-files",
            "--models",
            "zen/*",
            "--system-prompt",
            "sys.txt",
            "--append-system-prompt",
            "app.txt",
            "--allow-host",
            "h1",
            "--allow-host",
            "h2",
            "--print",
            "do the work"
        ]
    );
    assert_eq!(
        command.env,
        vec![
            ("LCA_PROVIDER".to_string(), "openai-compatible".to_string()),
            ("LCA_MODEL".to_string(), "m".to_string()),
            ("LCA_THINKING".to_string(), "high".to_string()),
            ("LCA_DATA_DIR".to_string(), "/tmp/lca-data".to_string()),
            ("LCA_SESSION_ID".to_string(), "delegate-1".to_string()),
        ]
    );
    assert_eq!(command.env_remove, vec!["LCA_READ_ONLY_SHELL".to_string()]);

    // --no-approve and --no-session translate too; --no-session drops the
    // contradicting --session-id selector.
    let volatile = session_env(DelegatePolicy {
        no_approve: true,
        no_session: true,
        ..DelegatePolicy::default()
    });
    let command =
        child_command("worker", "delegate-2", "task", Some(&volatile)).expect("volatile worker");
    assert!(command.args.contains(&"--no-session".to_string()));
    assert!(command.args.contains(&"--no-approve".to_string()));
    assert!(!command.args.contains(&"--session-id".to_string()));
    assert!(!command.args.contains(&"--yolo".to_string()));

    // Reviewer keeps its read-only shell guard; scout keeps its --tools list.
    let reviewer = child_command(
        "reviewer",
        "delegate-3",
        "review",
        Some(&session_env(policy())),
    )
    .expect("reviewer");
    assert!(
        reviewer
            .env
            .contains(&("LCA_READ_ONLY_SHELL".to_string(), "1".to_string()))
    );
    assert!(reviewer.env_remove.is_empty());
    let scout =
        child_command("scout", "delegate-4", "look", Some(&session_env(policy()))).expect("scout");
    let print_at = scout
        .args
        .iter()
        .position(|arg| arg == "--tools")
        .expect("scout tools flag");
    assert_eq!(scout.args[print_at + 1], "read,list,glob,grep,skill");
}

// Verifies: gh #663 - a no-session parent refuses delegation before any spawn,
// leaving no worker session or file behind; the message names the flag and fix.
#[tokio::test]
async fn a_no_session_parent_refuses_delegation_before_spawning_a_worker() {
    let root = lca_testkit::scratch_path("reg-663-no-session");
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).expect("mkdir");
    let mut exec = ToolExecutor::new(
        Arc::new(NativeOps::default()),
        root.clone(),
        root.clone(),
        65536,
        Some(Duration::from_secs(5)),
    );
    exec.set_delegate_bin(root.join("must-not-run"));
    exec.set_session_env(Some(session_env(DelegatePolicy {
        no_session: true,
        ..DelegatePolicy::default()
    })));
    let call = ToolCall {
        call_id: "c1".to_string(),
        name: "delegate".to_string(),
        arguments: serde_json::json!({"task": "write a file", "name": "worker"}).to_string(),
        parent_call_id: None,
    };
    let result = exec.execute(&call, &mut |_| {}, &CancelFlag::new()).await;
    assert_eq!(result.status, ToolResultStatus::Error);
    assert!(
        result
            .content
            .contains("delegation is unavailable under --no-session")
            && result.content.contains("run without --no-session"),
        "the refusal names the flag and remedy: {}",
        result.content
    );
    assert!(
        !Path::new(&root.join("must-not-run")).exists(),
        "the child program was never spawned"
    );
    assert!(
        exec.fleet()
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .workers()
            .is_empty(),
        "refusal starts no fleet row"
    );
}

// Verifies: gh #663 - a yolo parent still narrows scout/planner/reviewer: the
// builder hands the child both --yolo and the role gate.
#[test]
fn a_role_preset_still_wins_under_a_yolo_parent() {
    let yolo = session_env(DelegatePolicy {
        yolo: true,
        ..DelegatePolicy::default()
    });
    for role in ["scout", "planner"] {
        let command = child_command(role, "delegate-role", "task", Some(&yolo)).expect("role");
        assert!(command.args.contains(&"--yolo".to_string()));
        let tools_at = command
            .args
            .iter()
            .position(|arg| arg == "--tools")
            .expect("role tools flag");
        assert_eq!(command.args[tools_at + 1], "read,list,glob,grep,skill");
        for forbidden in ["write", "edit", "shell"] {
            assert!(
                !command.args[tools_at + 1].contains(forbidden),
                "{role} cannot widen under yolo"
            );
        }
    }
    let reviewer = child_command("reviewer", "delegate-role", "task", Some(&yolo)).expect("role");
    assert!(
        reviewer
            .env
            .contains(&("LCA_READ_ONLY_SHELL".to_string(), "1".to_string()))
    );
    let tools_at = reviewer
        .args
        .iter()
        .position(|arg| arg == "--tools")
        .expect("reviewer tools flag");
    assert_eq!(
        reviewer.args[tools_at + 1],
        "read,list,glob,grep,skill,shell"
    );
}
