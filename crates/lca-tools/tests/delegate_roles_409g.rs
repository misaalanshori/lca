//! Gh #409 §4.2 role presets on the delegate path: the child sees the role's
//! prompt and tool restriction, the fleet row records the role, and an absent
//! role is the compatibility default `worker`.

#![cfg(unix)] // fake children are /bin/sh scripts
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code: a panic here is a failed assertion.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use lca_tools::{CancelFlag, NativeOps, ToolExecutor};

fn scratch(name: &str) -> PathBuf {
    let dir = lca_testkit::scratch_path(name);
    std::fs::create_dir_all(&dir).expect("mkdir");
    dir
}

fn executor(workspace: &Path) -> ToolExecutor {
    ToolExecutor::new(
        Arc::new(NativeOps::default()),
        workspace.to_path_buf(),
        workspace.to_path_buf(),
        65536,
        Some(Duration::from_secs(30)),
    )
}

fn call(call_id: &str, args: serde_json::Value) -> lca_protocol::ToolCall {
    lca_protocol::ToolCall {
        call_id: call_id.to_string(),
        name: "delegate".to_string(),
        arguments: args.to_string(),
        parent_call_id: None,
    }
}

fn prompt_between(log: &str) -> &str {
    let start = log.find("PROMPT_START\n").expect("prompt start") + "PROMPT_START\n".len();
    let end = log[start..].find("\nPROMPT_END").expect("prompt end") + start;
    &log[start..end]
}

fn logging_script(dir: &Path) -> PathBuf {
    use std::os::unix::fs::PermissionsExt as _;
    let path = dir.join("logging-child.sh");
    let body = r#"#!/bin/sh
sid="$4"; prompt="$6"
{
  printf 'ARGS='; printf '%s' "$*" | tr '\n' ' '; printf '\n'
  printf 'ENV=%s\n' "${LCA_READ_ONLY_SHELL:-}"
  printf 'PROMPT_START\n%s\nPROMPT_END\n' "$prompt"
} > child.log
printf '{"type":"session-start","id":"%s"}\n' "$sid"
printf '{"type":"turn-start"}\n'
printf '%s\n' '{"type":"text","content":"role done"}'
printf '%s\n' '{"type":"usage","input":10,"output":5,"cost":0.01}'
printf '%s\n' '{"type":"turn-end","status":"ok","stop_reason":"stop","truncated_session":false}'
"#;
    std::fs::write(&path, body).expect("write script");
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).expect("chmod");
    path
}

// Verifies: gh #409 §4.2 - the child receives exactly the role's tool
// allowlist and guard env; worker gets no allowlist flag and no ambient guard,
// and each role's instruction precedes the task prompt.
#[tokio::test]
async fn each_role_contract_reaches_the_child_command_line() {
    for (role, expected_tools, expected_prompt, expected_env) in [
        (
            "scout",
            Some("read,list,glob,grep,skill"),
            "You are a scout:",
            "",
        ),
        (
            "planner",
            Some("read,list,glob,grep,skill"),
            "You are a planner:",
            "",
        ),
        (
            "reviewer",
            Some("read,list,glob,grep,skill,shell"),
            "You are a reviewer:",
            "1",
        ),
        (
            "worker",
            None,
            "You are a worker with the full tool set:",
            "",
        ),
    ] {
        let ws = scratch(&format!("delegate-role-line-{role}"));
        let child = logging_script(&ws);
        let mut exec = executor(&ws);
        exec.set_delegate_bin(child);
        let id = format!("call-{role}");
        let args = serde_json::json!({
            "role": role,
            "task": format!("task for {role}"),
            "name": format!("{role}-name"),
        });
        let result = exec
            .execute(&call(&id, args), &mut |_| {}, &CancelFlag::new())
            .await;
        assert!(result.content.contains("role done"), "{}", result.content);
        let log = std::fs::read_to_string(ws.join("child.log")).expect("child log");
        let args_line = log
            .lines()
            .find(|line| line.starts_with("ARGS="))
            .expect("args line");
        match expected_tools {
            Some(tools) => assert!(
                args_line.contains(&format!("--tools {tools}")),
                "role {role} must carry --tools {tools}: {args_line}"
            ),
            None => assert!(
                !args_line.contains("--tools"),
                "worker must keep the default tool set: {args_line}"
            ),
        }
        let env_line = log
            .lines()
            .find(|line| line.starts_with("ENV="))
            .expect("env line");
        assert_eq!(
            env_line,
            format!("ENV={expected_env}"),
            "role {role} guard env"
        );
        let prompt = prompt_between(&log);
        assert!(
            prompt.starts_with(expected_prompt),
            "role {role} prompt must lead with its instruction:\n{prompt}"
        );
        assert!(
            prompt.ends_with(&format!("task for {role}")),
            "role {role} prompt keeps the task:\n{prompt}"
        );
        let worker = {
            let fleet = exec.fleet();
            let fleet = lca_protocol::fleet::lock(&fleet);
            fleet.worker(&id).cloned().expect("fleet row")
        };
        assert_eq!(worker.role, role);
    }
}

// Verifies: gh #409 §4.2 - `role` absent is exactly the `worker` preset: the
// same prompt, the same default tool flags, and the row reads `worker`; an
// unknown role refuses before any child starts.
#[tokio::test]
async fn an_absent_role_is_a_worker() {
    let run = |role: Option<&'static str>, name: &'static str| async move {
        let ws = scratch(name);
        let child = logging_script(&ws);
        let mut exec = executor(&ws);
        exec.set_delegate_bin(child);
        let mut args = serde_json::json!({"task": "same task"});
        if let Some(role) = role {
            args["role"] = serde_json::Value::String(role.to_string());
        }
        let result = exec
            .execute(&call("call-role", args), &mut |_| {}, &CancelFlag::new())
            .await;
        assert!(result.content.contains("role done"), "{}", result.content);
        let log = std::fs::read_to_string(ws.join("child.log")).expect("child log");
        let worker = {
            let fleet = exec.fleet();
            let fleet = lca_protocol::fleet::lock(&fleet);
            fleet.worker("call-role").cloned().expect("fleet row")
        };
        (log, worker)
    };
    let (absent_log, absent_worker) = run(None, "delegate-role-absent").await;
    let (explicit_log, explicit_worker) = run(Some("worker"), "delegate-role-explicit").await;
    assert_eq!(
        prompt_between(&absent_log),
        prompt_between(&explicit_log),
        "an absent role uses the worker prompt"
    );
    let has_tools = |log: &str| log.contains("--tools");
    assert_eq!(has_tools(&absent_log), has_tools(&explicit_log));
    assert!(!has_tools(&absent_log), "worker passes no tool allowlist");
    assert_eq!(absent_worker.role, "worker");
    assert_eq!(absent_worker.name, "worker");
    assert_eq!(absent_worker.role, explicit_worker.role);

    let ws = scratch("delegate-role-unknown");
    let mut exec = executor(&ws);
    let result = exec
        .execute(
            &call("call-bad", serde_json::json!({"role": "boss", "task": "x"})),
            &mut |_| {},
            &CancelFlag::new(),
        )
        .await;
    assert_eq!(result.status, lca_protocol::ToolResultStatus::Error);
    assert!(
        result.content.contains("scout, planner, reviewer, worker")
            && result.content.contains("nothing ran"),
        "{}",
        result.content
    );
}
