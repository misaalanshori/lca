//! The `delegate` built-in (gh #409 §4.2): one child `lca --mode json`
//! worker, its isolated session, its live fleet row, and an abort that kills
//! the whole child tree and reaps it.
//!
//! The child inherits this process's environment and workspace but nothing of
//! the parent's transcript: the task text is the worker's only prompt, a fresh
//! session id is generated before spawn (so an abandoned worker is resumable),
//! and the parent receives a bounded summary rather than the child's stream.
//! The child's own JSONL events update the shared [`lca_protocol::Fleet`] as
//! they arrive; the interface's footer renders that snapshot.

use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use lca_protocol::fleet::{FleetStatus, FleetWorker, SharedFleet, lock as lock_fleet};
use lca_protocol::{ToolCall, ToolResult, Usage};
use serde_json::Value;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, BufReader};

use crate::{CancelFlag, ToolExecutor};

/// How much child text reaches the parent's context: enough to orient the
/// parent, never the worker's whole transcript.
const SUMMARY_MAX_BYTES: usize = 4096;
/// How many lines of child text the parent sees.
const SUMMARY_MAX_LINES: usize = 80;
/// The stderr tail kept for a failed worker's reason.
const STDERR_MAX_BYTES: usize = 4096;

static DELEGATE_SEQ: AtomicU64 = AtomicU64::new(0);

/// One child's parsed progress, kept beside the fleet row while it runs.
#[derive(Default)]
struct RunState {
    final_text: String,
    last_error: Option<String>,
    turn_ok: Option<bool>,
    current_call: Option<String>,
}

impl ToolExecutor {
    /// The shared fleet cell this executor's delegate calls write and the
    /// interface's footer reads.
    pub fn fleet(&self) -> SharedFleet {
        self.fleet.clone()
    }

    /// Override the child program (tests and embedders). `None` uses this
    /// process's own executable, so `lca` delegates to `lca`.
    pub fn set_delegate_bin(&mut self, program: PathBuf) {
        self.delegate_bin = Some(program);
    }

    /// The `delegate` tool (gh #409 §4.2).
    pub(crate) async fn delegate(
        &mut self,
        call: &ToolCall,
        args: &Value,
        cancel: &CancelFlag,
    ) -> ToolResult {
        let Some(task) = args
            .get("task")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|task| !task.is_empty())
        else {
            return ToolResult::error(
                call.call_id.clone(),
                "delegate needs a `task` string; nothing ran".to_string(),
            );
        };
        let name: String = args
            .get("name")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|name| !name.is_empty())
            .unwrap_or("worker")
            .chars()
            .take(40)
            .collect();
        let session_id = fresh_session_id();
        let fleet = self.fleet.clone();
        {
            let mut fleet = lock_fleet(&fleet);
            fleet.start_worker(FleetWorker::new(
                call.call_id.clone(),
                name.clone(),
                single_line(task),
                Some(session_id.clone()),
                None,
            ));
        }

        let program = self
            .delegate_bin
            .clone()
            .or_else(|| std::env::current_exe().ok())
            .unwrap_or_else(|| PathBuf::from("lca"));
        let mut command = tokio::process::Command::new(&program);
        command
            .arg("--mode")
            .arg("json")
            .arg("--session-id")
            .arg(&session_id)
            .arg("--print")
            .arg(task)
            .current_dir(&self.cwd)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .kill_on_drop(true);
        // The child sees the parent's session context (provider/model/thinking
        // identifiers, not secrets), so it runs the model the parent is on.
        if let Some(env) = &self.session_env {
            if !env.provider.is_empty() {
                command.env("LCA_PROVIDER", &env.provider);
            }
            if !env.model.is_empty() {
                command.env("LCA_MODEL", &env.model);
            }
            if let Some(thinking) = &env.thinking {
                command.env("LCA_THINKING", thinking);
            }
            if !env.data_dir.as_os_str().is_empty() {
                command.env("LCA_DATA_DIR", &env.data_dir);
            }
            command.env("LCA_SESSION_ID", &session_id);
        }
        #[cfg(unix)]
        {
            command.process_group(0);
        }

        let mut child = match command.spawn() {
            Ok(child) => child,
            Err(err) => {
                let reason = format!("cannot start delegated worker: {err}");
                return self.finish_delegate(
                    call,
                    &name,
                    &session_id,
                    FleetStatus::Failed,
                    Some(reason),
                    None,
                    "",
                    &fleet,
                );
            }
        };
        let pid = child.id();

        #[cfg(unix)]
        let (pgid, mut watch) = match pid {
            Some(pid) => match crate::process::DeathWatch::arm(pid) {
                Ok(watch) => (pid, Some(watch)),
                Err(err) => {
                    crate::process::kill_process_group(pid);
                    let _ = child.start_kill();
                    let _ = child.wait().await;
                    let reason =
                        format!("cannot guard the delegated worker's process group: {err}");
                    return self.finish_delegate(
                        call,
                        &name,
                        &session_id,
                        FleetStatus::Failed,
                        Some(reason),
                        None,
                        "",
                        &fleet,
                    );
                }
            },
            None => {
                let _ = child.start_kill();
                let _ = child.wait().await;
                let reason = "the delegated worker has no pid".to_string();
                return self.finish_delegate(
                    call,
                    &name,
                    &session_id,
                    FleetStatus::Failed,
                    Some(reason),
                    None,
                    "",
                    &fleet,
                );
            }
        };
        #[cfg(windows)]
        let job = match pid.and_then(crate::ops::windows_job::Job::attach) {
            Some(job) => job,
            None => {
                let _ = child.start_kill();
                let _ = child.wait().await;
                let reason = "cannot assign the delegated worker to a Job Object".to_string();
                return self.finish_delegate(
                    call,
                    &name,
                    &session_id,
                    FleetStatus::Failed,
                    Some(reason),
                    None,
                    "",
                    &fleet,
                );
            }
        };

        if let Some(worker) = lock_fleet(&fleet).worker_mut(&call.call_id) {
            worker.pid = pid;
        }
        let (Some(stdout), Some(stderr)) = (child.stdout.take(), child.stderr.take()) else {
            stop_child(
                &mut child,
                #[cfg(unix)]
                pgid,
                #[cfg(unix)]
                &mut watch,
                #[cfg(windows)]
                job,
            )
            .await;
            let reason = "the delegated worker's output pipes were not captured".to_string();
            return self.finish_delegate(
                call,
                &name,
                &session_id,
                FleetStatus::Failed,
                Some(reason),
                None,
                "",
                &fleet,
            );
        };

        let mut out_lines = BufReader::new(stdout).lines();
        let mut err_pipe = stderr;
        let mut stderr_tail: Vec<u8> = Vec::new();
        let mut state = RunState::default();
        let mut aborted = cancel.is_cancelled();
        if !aborted {
            let mut out_done = false;
            let mut err_done = false;
            let mut buf = [0u8; 1024];
            while !out_done || !err_done {
                tokio::select! {
                    biased;
                    _ = cancel.wait_cancelled() => {
                        aborted = true;
                        break;
                    }
                    line = out_lines.next_line(), if !out_done => {
                        match line {
                            Ok(Some(line)) => apply_event(&fleet, &call.call_id, &line, &mut state),
                            Ok(None) | Err(_) => out_done = true,
                        }
                    }
                    read = err_pipe.read(&mut buf), if !err_done => {
                        match read {
                            Ok(0) | Err(_) => err_done = true,
                            Ok(n) => append_tail(&mut stderr_tail, &buf[..n], STDERR_MAX_BYTES),
                        }
                    }
                }
            }
        }

        let mut exit_code = None;
        if aborted {
            stop_child(
                &mut child,
                #[cfg(unix)]
                pgid,
                #[cfg(unix)]
                &mut watch,
                #[cfg(windows)]
                job,
            )
            .await;
        } else {
            aborted = cancel.is_cancelled();
            if aborted {
                stop_child(
                    &mut child,
                    #[cfg(unix)]
                    pgid,
                    #[cfg(unix)]
                    &mut watch,
                    #[cfg(windows)]
                    job,
                )
                .await;
            } else {
                match child.wait().await {
                    Ok(status) => exit_code = status.code(),
                    Err(err) => {
                        if state.last_error.is_none() {
                            state.last_error = Some(format!("cannot wait for the worker: {err}"));
                        }
                    }
                }
            }
        }

        let stderr_text = String::from_utf8_lossy(&stderr_tail).trim().to_string();
        let summary = truncate_summary(&state.final_text);
        if aborted {
            return self.finish_delegate(
                call,
                &name,
                &session_id,
                FleetStatus::Aborted,
                Some("aborted by the user".to_string()),
                exit_code,
                &summary,
                &fleet,
            );
        }
        let ok = exit_code == Some(0) && state.turn_ok != Some(false);
        if ok {
            self.finish_delegate(
                call,
                &name,
                &session_id,
                FleetStatus::Completed,
                None,
                exit_code,
                &summary,
                &fleet,
            )
        } else {
            let reason = state
                .last_error
                .or_else(|| (!stderr_text.is_empty()).then_some(stderr_text))
                .unwrap_or_else(|| match exit_code {
                    Some(code) => format!("worker exited with code {code}"),
                    None => "worker was killed before it finished".to_string(),
                });
            self.finish_delegate(
                call,
                &name,
                &session_id,
                FleetStatus::Failed,
                Some(reason),
                exit_code,
                &summary,
                &fleet,
            )
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn finish_delegate(
        &self,
        call: &ToolCall,
        name: &str,
        session_id: &str,
        status: FleetStatus,
        error: Option<String>,
        exit_code: Option<i32>,
        summary: &str,
        fleet: &SharedFleet,
    ) -> ToolResult {
        let (recorded_session, turns, usage) = {
            let mut fleet = lock_fleet(fleet);
            let Some(worker) = fleet.worker_mut(&call.call_id) else {
                return ToolResult::error(
                    call.call_id.clone(),
                    "delegate lost its fleet row; nothing to report".to_string(),
                );
            };
            worker.status = status;
            worker.error = error.clone();
            worker.current_tool = None;
            let recorded_session = worker
                .session_id
                .clone()
                .filter(|id| !id.is_empty())
                .unwrap_or_else(|| session_id.to_string());
            (recorded_session, worker.turns, worker.usage.clone())
        };
        let usage_line = format!(
            "↑{} ↓{} · {}",
            usage.input,
            usage.output,
            lca_protocol::format_cost(usage.cost)
        );
        let content = match status {
            FleetStatus::Aborted => format!(
                "delegated to {name} aborted by the user; the worker's process tree was stopped\n\
                 session_id: {recorded_session} (resume with: lca --resume {recorded_session})\n\
                 turns: {turns} · {usage_line}"
            ),
            FleetStatus::Completed => format!(
                "delegated to {name} (completed)\n\
                 turns: {turns} · {usage_line}\n\
                 session_id: {recorded_session} (resume with: lca --resume {recorded_session})\n\
                 summary:\n{}",
                if summary.is_empty() {
                    "(the worker produced no final text)"
                } else {
                    summary
                }
            ),
            FleetStatus::Failed | FleetStatus::Running => format!(
                "delegated to {name} failed: {}\n\
                 turns: {turns} · {usage_line}\n\
                 session_id: {recorded_session} (resume with: lca --resume {recorded_session}){}",
                error.as_deref().unwrap_or("the worker did not finish"),
                if summary.is_empty() {
                    String::new()
                } else {
                    format!("\nsummary:\n{summary}")
                }
            ),
        };
        let mut result = if status == FleetStatus::Completed {
            ToolResult::ok(call.call_id.clone(), content)
        } else {
            ToolResult::error(call.call_id.clone(), content)
        };
        result
            .extras
            .insert("delegate-session-id".to_string(), recorded_session);
        result
            .extras
            .insert("delegate-status".to_string(), status.word().to_string());
        if let Some(code) = exit_code {
            result
                .extras
                .insert("delegate-exit".to_string(), code.to_string());
        }
        if let Some(error) = error {
            result.extras.insert("delegate-error".to_string(), error);
        }
        result
    }
}

/// Kill the whole child tree, then reap the direct child (no zombies).
///
/// The Windows job is consumed here rather than borrowed: a `&Job` held
/// across the reap await would require `Job: Sync`, and the handle is only
/// owned by this call anyway.
async fn stop_child(
    child: &mut tokio::process::Child,
    #[cfg(unix)] pgid: u32,
    #[cfg(unix)] watch: &mut Option<crate::process::DeathWatch>,
    #[cfg(windows)] job: crate::ops::windows_job::Job,
) {
    #[cfg(unix)]
    {
        // Disarm the death watch before signalling: the tree is about to be
        // gone, so the helper should not outlive it or fire later.
        let _disarmed = watch.take();
        crate::process::kill_process_group(pgid);
        let _ = child.start_kill();
    }
    #[cfg(windows)]
    {
        job.kill();
        let _ = child.start_kill();
    }
    let _ = tokio::time::timeout(Duration::from_secs(5), child.wait()).await;
}

fn apply_event(fleet: &SharedFleet, worker_id: &str, line: &str, state: &mut RunState) {
    let Ok(value) = serde_json::from_str::<Value>(line) else {
        return;
    };
    let kind = value.get("type").and_then(Value::as_str).unwrap_or("");
    let mut fleet = lock_fleet(fleet);
    let Some(worker) = fleet.worker_mut(worker_id) else {
        return;
    };
    match kind {
        "session-start" => {
            if let Some(id) = value
                .get("id")
                .and_then(Value::as_str)
                .filter(|id| !id.is_empty())
            {
                worker.session_id = Some(id.to_string());
            }
        }
        "turn-start" => {
            worker.turns = worker.turns.saturating_add(1);
        }
        "tool-call" => {
            if value
                .get("parent_call_id")
                .and_then(Value::as_str)
                .is_none()
            {
                let name = value.get("name").and_then(Value::as_str).unwrap_or("");
                let arguments = value.get("arguments").and_then(Value::as_str).unwrap_or("");
                state.current_call = value
                    .get("call_id")
                    .or_else(|| value.get("id"))
                    .and_then(Value::as_str)
                    .map(str::to_string);
                worker.current_tool = Some(tool_call_summary(name, arguments));
            }
        }
        "tool-result" => {
            let call_id = value
                .get("call_id")
                .or_else(|| value.get("id"))
                .and_then(Value::as_str);
            if call_id.is_some() && state.current_call.as_deref() == call_id {
                state.current_call = None;
                worker.current_tool = None;
            }
        }
        "usage" => {
            let number = |key: &str| value.get(key).and_then(Value::as_u64).unwrap_or(0);
            let float = |key: &str| value.get(key).and_then(Value::as_f64).unwrap_or(0.0);
            worker.add_usage(&Usage {
                input: number("input"),
                output: number("output"),
                cache_read: number("cache_read"),
                cache_write: number("cache_write"),
                cache_write_1h: number("cache_write_1h"),
                cost: float("cost"),
                cost_input: float("cost_input"),
                cost_cache_read: float("cost_cache_read"),
                cost_cache_write: float("cost_cache_write"),
                extras: Default::default(),
            });
        }
        "text" => {
            if let Some(content) = value.get("content").and_then(Value::as_str) {
                state.final_text = content.to_string();
            }
        }
        "error" => {
            if let Some(message) = value.get("message").and_then(Value::as_str) {
                state.last_error = Some(message.to_string());
            }
        }
        "turn-end" => {
            state.turn_ok = Some(value.get("status").and_then(Value::as_str) == Some("ok"));
        }
        _ => {}
    }
}

/// The one-line `▸ <current tool>` text: tool name plus a short argument peek.
fn tool_call_summary(name: &str, arguments: &str) -> String {
    let args: Value = serde_json::from_str(arguments).unwrap_or(Value::Null);
    let field = |keys: &[&str]| -> Option<&str> {
        keys.iter()
            .find_map(|key| args.get(*key).and_then(Value::as_str))
            .map(str::trim)
            .filter(|value| !value.is_empty())
    };
    let peek = match name {
        "shell" | "bash" => field(&["command"]).map(|command| format!("$ {command}")),
        "read" | "write" | "edit" | "list" | "ls" | "glob" => {
            field(&["path", "file_path"]).map(str::to_string)
        }
        "grep" => field(&["pattern"]).map(|pattern| format!("/{pattern}/")),
        _ => None,
    }
    .unwrap_or_else(|| {
        if arguments.trim().is_empty() {
            String::new()
        } else {
            arguments.trim().replace('\n', " ")
        }
    });
    let peek = single_line(&peek);
    let peek: String = peek.chars().take(48).collect();
    if peek.is_empty() {
        single_line(name)
    } else {
        format!("{} {peek}", single_line(name))
    }
}

fn append_tail(tail: &mut Vec<u8>, bytes: &[u8], max: usize) {
    tail.extend_from_slice(bytes);
    if tail.len() > max {
        let excess = tail.len() - max;
        tail.drain(..excess);
    }
}

fn truncate_summary(text: &str) -> String {
    let (bounded, _) =
        crate::truncate::truncate_head_tail(text, SUMMARY_MAX_BYTES, SUMMARY_MAX_LINES, None);
    bounded
}

fn single_line(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn fresh_session_id() -> String {
    let millis = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|since| since.as_millis() as u64)
        .unwrap_or(0);
    let seq = DELEGATE_SEQ.fetch_add(1, Ordering::Relaxed);
    format!("delegate-{}-{millis}-{seq}", std::process::id())
}
