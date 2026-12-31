//! Gh #687: the host-delegated backend (`HostOps`/`HostExecutor`) and the
//! over-long-line note when no shell exists.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code: a panic here is a failed assertion.

use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use lca_protocol::{ToolCall, ToolResultStatus};
use lca_tools::{
    CancelFlag, DelegatePolicy, ExecOutcome, HostExecRequest, HostExecutor, HostOps, SessionEnv,
    ToolExecutor, ToolOps,
};

#[derive(Clone)]
enum Behavior {
    Stream(Vec<&'static [u8]>, ExecOutcome),
    Pending(Arc<AtomicBool>),
}

struct FakeExecutor {
    requests: Arc<Mutex<Vec<HostExecRequest>>>,
    behavior: Behavior,
}

impl FakeExecutor {
    fn new(behavior: Behavior) -> (Arc<Self>, Arc<Mutex<Vec<HostExecRequest>>>) {
        let requests = Arc::new(Mutex::new(Vec::new()));
        (
            Arc::new(FakeExecutor {
                requests: requests.clone(),
                behavior,
            }),
            requests,
        )
    }
}

impl HostExecutor for FakeExecutor {
    fn run<'a>(
        &'a self,
        request: HostExecRequest,
        on_output: &'a mut (dyn FnMut(&[u8]) + Send),
    ) -> Pin<Box<dyn Future<Output = std::io::Result<ExecOutcome>> + Send + 'a>> {
        self.requests
            .lock()
            .unwrap_or_else(|err| err.into_inner())
            .push(request);
        match &self.behavior {
            Behavior::Stream(chunks, outcome) => {
                for chunk in chunks {
                    on_output(chunk);
                }
                let outcome = *outcome;
                Box::pin(std::future::ready(Ok(outcome)))
            }
            Behavior::Pending(dropped) => {
                let dropped = dropped.clone();
                struct DropFlag(Arc<AtomicBool>);
                impl Drop for DropFlag {
                    fn drop(&mut self) {
                        self.0.store(true, Ordering::SeqCst);
                    }
                }
                let guard = DropFlag(dropped);
                Box::pin(async move {
                    let _guard = guard;
                    std::future::pending::<std::io::Result<ExecOutcome>>().await
                })
            }
        }
    }
}

fn scratch(name: &str) -> PathBuf {
    let dir = lca_testkit::scratch_path(name);
    std::fs::create_dir_all(&dir).expect("mkdir");
    dir
}

fn executor(workspace: &Path, ops: Arc<dyn ToolOps>) -> ToolExecutor {
    ToolExecutor::new(
        ops,
        workspace.to_path_buf(),
        workspace.to_path_buf(),
        65536,
        Some(Duration::from_secs(30)),
    )
}

fn call(name: &str, args: serde_json::Value) -> ToolCall {
    ToolCall {
        call_id: "c1".to_string(),
        name: name.to_string(),
        arguments: args.to_string(),
        parent_call_id: None,
    }
}

// Verifies: gh #687 - a host command streams its output in order and its exit
// code reaches the model like a native command's.
#[tokio::test]
async fn a_host_command_streams_its_output_and_returns_its_code() {
    let ws = scratch("host-ops-stream");
    let (fake, _requests) = FakeExecutor::new(Behavior::Stream(
        vec![b"one ", b"two"],
        ExecOutcome::Exit { code: 7 },
    ));
    let mut exec = executor(&ws, Arc::new(HostOps::with_executor(fake)));
    let streamed = Arc::new(Mutex::new(Vec::new()));
    let seen = streamed.clone();
    let mut on_output = move |bytes: &[u8]| {
        seen.lock()
            .unwrap_or_else(|err| err.into_inner())
            .extend_from_slice(bytes);
    };
    let result = exec
        .execute(
            &call("shell", serde_json::json!({"command": "say hi"})),
            &mut on_output,
            &CancelFlag::new(),
        )
        .await;
    assert_eq!(result.status, ToolResultStatus::Error, "{}", result.content);
    assert!(
        result.content.contains("one two"),
        "the merged output is kept: {}",
        result.content
    );
    assert!(
        result.content.contains("Command exited with code 7"),
        "the exit code arrives: {}",
        result.content
    );
    assert_eq!(result.exit_code, Some(7));
    assert_eq!(
        String::from_utf8_lossy(&streamed.lock().unwrap()),
        "one two",
        "chunks streamed to the caller in order"
    );
}

// Verifies: gh #687 - cancelling drops the host command's future, which is how
// the host stops the command.
#[tokio::test]
async fn a_cancel_drops_the_host_command() {
    let ws = scratch("host-ops-cancel");
    let dropped = Arc::new(AtomicBool::new(false));
    let (fake, requests) = FakeExecutor::new(Behavior::Pending(dropped.clone()));
    let mut exec = executor(&ws, Arc::new(HostOps::with_executor(fake)));
    let flag = CancelFlag::new();
    flag.cancel();
    let result = exec
        .execute(
            &call("shell", serde_json::json!({"command": "hang"})),
            &mut |_| {},
            &flag,
        )
        .await;
    assert_eq!(result.status, ToolResultStatus::Error);
    assert!(
        result.content.contains("Command cancelled"),
        "{}",
        result.content
    );
    assert!(
        dropped.load(Ordering::SeqCst),
        "the host command future was dropped on cancel"
    );
    assert_eq!(
        requests.lock().unwrap().len(),
        1,
        "the command was submitted"
    );
}

// Verifies: gh #687 - the host keeps the clock; its Timeout outcome reads
// exactly like a native timed-out command and the request carried the limit.
#[tokio::test]
async fn a_host_timeout_reads_like_a_native_one() {
    let ws = scratch("host-ops-timeout");
    let (fake, requests) =
        FakeExecutor::new(Behavior::Stream(vec![b"partial"], ExecOutcome::Timeout));
    let mut exec = executor(&ws, Arc::new(HostOps::with_executor(fake)));
    let result = exec
        .execute(
            &call(
                "shell",
                serde_json::json!({"command": "slow", "timeout": 5}),
            ),
            &mut |_| {},
            &CancelFlag::new(),
        )
        .await;
    assert_eq!(result.status, ToolResultStatus::Timeout);
    assert!(
        result.content.contains("partial")
            && result.content.contains("Command timed out after 5 seconds"),
        "{}",
        result.content
    );
    let requests = requests.lock().unwrap();
    assert_eq!(requests.len(), 1);
    assert_eq!(
        requests[0].timeout,
        Some(Duration::from_secs(5)),
        "the request carried the timeout for the host to keep"
    );
}

// Verifies: gh #687 - the session context reaches the host runner as the same
// six LCA_* pairs native children see.
#[tokio::test]
async fn the_session_variables_reach_the_host() {
    let ws = scratch("host-ops-env");
    let (fake, requests) =
        FakeExecutor::new(Behavior::Stream(vec![], ExecOutcome::Exit { code: 0 }));
    let mut exec = executor(&ws, Arc::new(HostOps::with_executor(fake)));
    exec.set_session_env(Some(SessionEnv {
        policy: DelegatePolicy::default(),
        session_id: "sess-host".to_string(),
        session_dir: ws.join("sessions/sess-host"),
        provider: "zen".to_string(),
        model: "zen-flash".to_string(),
        thinking: Some("high".to_string()),
        data_dir: ws.join("data"),
    }));
    let result = exec
        .execute(
            &call("shell", serde_json::json!({"command": "env"})),
            &mut |_| {},
            &CancelFlag::new(),
        )
        .await;
    assert_eq!(result.status, ToolResultStatus::Ok, "{}", result.content);
    let requests = requests.lock().unwrap();
    let env = &requests[0].env;
    let value = |key: &str| {
        env.iter()
            .find(|(name, _)| name == key)
            .map(|(_, value)| value.as_str())
    };
    assert_eq!(value("LCA_SESSION_ID"), Some("sess-host"));
    assert_eq!(value("LCA_PROVIDER"), Some("zen"));
    assert_eq!(value("LCA_MODEL"), Some("zen-flash"));
    assert_eq!(value("LCA_THINKING"), Some("high"));
    assert!(value("LCA_SESSION_DIR").is_some_and(|dir| dir.contains("sessions")));
    assert!(value("LCA_DATA_DIR").is_some_and(|dir| dir.contains("data")));
}

// Verifies: gh #687 - files-only ops keep real files but refuse a command by
// name, and the executor reports both built-ins absent.
#[tokio::test]
async fn files_only_ops_refuse_a_command_by_name() {
    let ws = scratch("host-ops-files-only");
    std::fs::write(ws.join("notes.txt"), "hello").expect("write");
    let ops: Arc<dyn ToolOps> = Arc::new(HostOps::files_only());
    assert!(!ops.runs_commands());
    assert!(!ops.runs_workers());
    let mut exec = executor(&ws, ops);
    assert_eq!(
        exec.unavailable_builtins(),
        &["shell", "delegate"],
        "no runner means no shell; no native workers means no delegate"
    );
    let read = exec
        .execute(
            &call("read", serde_json::json!({"path": "notes.txt"})),
            &mut |_| {},
            &CancelFlag::new(),
        )
        .await;
    assert_eq!(read.status, ToolResultStatus::Ok);
    assert!(read.content.contains("hello"));

    let shell = exec
        .execute(
            &call("shell", serde_json::json!({"command": "echo hi"})),
            &mut |_| {},
            &CancelFlag::new(),
        )
        .await;
    assert_eq!(shell.status, ToolResultStatus::Error);
    assert!(
        shell
            .content
            .contains("this build cannot start programs; `shell` did not run"),
        "{}",
        shell.content
    );
    let delegate = exec
        .execute(
            &call("delegate", serde_json::json!({"task": "inspect"})),
            &mut |_| {},
            &CancelFlag::new(),
        )
        .await;
    assert_eq!(delegate.status, ToolResultStatus::Error);
    assert!(
        delegate
            .content
            .contains("this build cannot start programs; `delegate` did not run"),
        "{}",
        delegate.content
    );
}

// Verifies: gh #687 - the over-long line note does not tell the model to use a
// shell the build does not have; it points at grep instead.
#[tokio::test]
async fn an_over_long_line_does_not_mention_a_missing_shell() {
    let ws = scratch("host-ops-long-line");
    std::fs::write(ws.join("big.txt"), "x".repeat(200)).expect("write");
    let mut exec = ToolExecutor::new(Arc::new(HostOps::files_only()), ws.clone(), ws, 64, None);
    let result = exec
        .execute(
            &call("read", serde_json::json!({"path": "big.txt"})),
            &mut |_| {},
            &CancelFlag::new(),
        )
        .await;
    assert_eq!(result.status, ToolResultStatus::Ok, "{}", result.content);
    assert!(
        result
            .content
            .contains("Use grep to find the part you need."),
        "{}",
        result.content
    );
    assert!(
        !result.content.contains("shell"),
        "the note must not name a missing shell: {}",
        result.content
    );
}
