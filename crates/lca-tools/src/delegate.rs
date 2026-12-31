//! The `delegate` built-in (gh #409 §4.2): one child `lca --mode json`
//! worker, a parallel fleet of up to four, or a sequential chain of up to
//! eight steps — each with its isolated session, live fleet row, tool history
//! and an abort that kills every child tree and reaps it.
//!
//! Each child inherits this process's environment and workspace but nothing of
//! the parent's transcript: the task text (plus, for a chain step after the
//! first, the previous step's bounded summary) is the worker's prompt, a fresh
//! session id is generated before spawn (so an abandoned worker is resumable),
//! and the parent receives bounded compact summaries rather than the child's
//! stream. The child's own JSONL events update the shared
//! [`lca_protocol::Fleet`] as they arrive; the interface's footer and expanded
//! reports render that snapshot.

#![cfg_attr(not(any(unix, windows)), allow(dead_code, unused_imports))] // the native worker spawn is cfg-off; the refusal above is the live path

use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use lca_protocol::fleet::{FleetStatus, FleetWorker, SharedFleet, lock as lock_fleet};
use lca_protocol::{ToolCall, ToolResult, Usage};
use serde_json::Value;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, BufReader};

use crate::{CancelFlag, SessionEnv, ToolExecutor};

mod plan;
mod report;
mod roles;

use plan::{DelegateMode, DelegateTask, chain_prompt, parse_delegate_mode};
use report::{MultiMode, WorkerOutcome, multi_result, single_result};
use roles::DelegateRole;

/// How much child text reaches the parent's context: enough to orient the
/// parent, never the worker's whole transcript.
const SUMMARY_MAX_BYTES: usize = 4096;
/// How many lines of child text the parent sees.
const SUMMARY_MAX_LINES: usize = 80;
/// The stderr tail kept for a failed worker's reason.
const STDERR_MAX_BYTES: usize = 4096;
static DELEGATE_SEQ: AtomicU64 = AtomicU64::new(0);

/// One child's parsed progress, kept beside the fleet row while it runs.
///
/// Gh #674: the child's own outcome is accumulated here independently of the
/// display row, so a cleared/retired fleet row can never turn a completed
/// worker into a reported failure.
#[derive(Default)]
struct RunState {
    task: String,
    final_text: String,
    last_error: Option<String>,
    turn_ok: Option<bool>,
    current_call: Option<String>,
    session_id: Option<String>,
    turns: u32,
    usage: Usage,
    tool_count: usize,
}

impl RunState {
    fn for_task(task: String) -> RunState {
        RunState {
            task,
            ..Default::default()
        }
    }
}

impl ToolExecutor {
    /// The shared fleet cell this executor's delegate calls write and the
    /// interface's footer reads.
    pub fn fleet(&self) -> SharedFleet {
        self.fleet.clone()
    }

    /// Point the executor at the fleet owned by the tab whose turn is starting
    /// (gh #674). One turn runs at a time, so the executor swaps to that tab's
    /// cell at turn start and the interface reads the same cell for the footer.
    pub fn set_fleet(&mut self, fleet: SharedFleet) {
        self.fleet = fleet;
    }

    /// Override the child program (tests and embedders). `None` uses this
    /// process's own executable, so `lca` delegates to `lca`.
    pub fn set_delegate_bin(&mut self, program: PathBuf) {
        self.delegate_bin = Some(program);
    }

    /// The `delegate` tool (gh #409 §4.2): one worker, a parallel fleet, or a
    /// sequential chain. Parallel and chain workers share the single-worker
    /// spawn/stream/abort path; the parent only receives compact summaries.
    pub(crate) async fn delegate(
        &mut self,
        call: &ToolCall,
        args: &Value,
        cancel: &CancelFlag,
    ) -> ToolResult {
        // Gh #687: workers are native `lca` binaries reporting over two pipes,
        // so a backend without native process spawn refuses before anything else.
        if !self.ops.runs_workers() {
            return ToolResult::error(
                call.call_id.clone(),
                crate::platform::unsupported_text("delegate"),
            );
        }
        // Gh #663: a volatile parent keeps no sessions after exit, and a
        // delegated worker's value includes its resumable session id. Refuse
        // honestly instead of spawning a worker whose session will vanish.
        if self
            .session_env
            .as_ref()
            .is_some_and(|env| env.policy.no_session)
        {
            return ToolResult::error(
                call.call_id.clone(),
                "delegation is unavailable under --no-session: a delegated worker needs a \
                 resumable session, and this run keeps no sessions after exit - run without \
                 --no-session to delegate"
                    .to_string(),
            );
        }
        let mode = match parse_delegate_mode(args) {
            Ok(mode) => mode,
            Err(reason) => return ToolResult::error(call.call_id.clone(), reason),
        };
        let program = self
            .delegate_bin
            .clone()
            .or_else(|| std::env::current_exe().ok())
            .unwrap_or_else(|| PathBuf::from("lca"));
        let cwd = self.cwd.clone();
        let session_env = self.session_env.clone();
        let fleet = self.fleet.clone();
        match mode {
            DelegateMode::Single(task) => {
                let worker_id = call.call_id.clone();
                let session_id = fresh_session_id();
                let role = task.role;
                let task_text = task.task.clone();
                {
                    let mut fleet = lock_fleet(&fleet);
                    fleet.start_worker(
                        FleetWorker::new(
                            worker_id.clone(),
                            task.name.clone(),
                            task.task.clone(),
                            Some(session_id.clone()),
                            None,
                        )
                        .with_role(role.name()),
                    );
                }
                let launch = WorkerLaunch {
                    index: 0,
                    worker_id,
                    name: task.name,
                    task: task_text.clone(),
                    prompt: role.prompt(&task_text),
                    role,
                    session_id,
                };
                let outcome =
                    run_worker(program, cwd, session_env, fleet, cancel.clone(), launch).await;
                single_result(call, outcome)
            }
            DelegateMode::Parallel(tasks) => {
                parallel_delegate(call, tasks, program, cwd, session_env, fleet, cancel).await
            }
            DelegateMode::Chain(steps) => {
                chain_delegate(call, steps, program, cwd, session_env, fleet, cancel).await
            }
        }
    }
}

/// The exact argv/env a delegated worker launches with (gh #663). Built
/// separately from spawning so tests can pin policy translation without a real
/// model, and so one builder owns what the child receives.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ChildCommand {
    /// Arguments after the child program name.
    pub args: Vec<String>,
    /// Environment variables to set, in order.
    pub env: Vec<(String, String)>,
    /// Environment variables to remove.
    pub env_remove: Vec<String>,
}

/// Why a child command could not be built (gh #571).
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ChildCommandError {
    /// The role name is not one of the four presets.
    #[error("{0}")]
    UnknownRole(String),
}

/// Build the exact child argv/env for one worker launch (gh #663): role
/// allowlist/guard plus the parent's run-scoped policy. `role` is one of
/// `scout`, `planner`, `reviewer`, `worker`.
///
/// # Errors
/// Returns the unknown-role refusal when `role` is not one of the four presets.
pub fn child_command(
    role: &str,
    session_id: &str,
    prompt: &str,
    session_env: Option<&SessionEnv>,
) -> Result<ChildCommand, ChildCommandError> {
    let role = DelegateRole::parse(Some(role)).map_err(ChildCommandError::UnknownRole)?;
    Ok(launch_command(role, session_id, prompt, session_env))
}

/// The policy flags in the order the child parses them (gh #663). Kept one
/// builder so a flag added to the policy cannot be silently omitted here.
fn policy_args(policy: &crate::DelegatePolicy) -> Vec<String> {
    let mut args = Vec::new();
    if policy.yolo {
        args.push("--yolo".to_string());
    }
    if policy.approve {
        args.push("--approve".to_string());
    }
    if policy.no_approve {
        args.push("--no-approve".to_string());
    }
    if policy.offline {
        args.push("--offline".to_string());
    }
    if policy.no_mcp {
        args.push("--no-mcp".to_string());
    }
    if policy.no_extensions {
        args.push("--no-extensions".to_string());
    }
    for path in &policy.extensions {
        args.push("--extension".to_string());
        args.push(path.display().to_string());
    }
    for path in &policy.skills {
        args.push("--skill".to_string());
        args.push(path.display().to_string());
    }
    if policy.no_skills {
        args.push("--no-skills".to_string());
    }
    for path in &policy.themes {
        args.push("--theme".to_string());
        args.push(path.display().to_string());
    }
    if policy.no_themes {
        args.push("--no-themes".to_string());
    }
    if policy.no_context_files {
        args.push("--no-context-files".to_string());
    }
    if let Some(models) = &policy.models {
        args.push("--models".to_string());
        args.push(models.clone());
    }
    if let Some(path) = &policy.system_prompt {
        args.push("--system-prompt".to_string());
        args.push(path.display().to_string());
    }
    if let Some(path) = &policy.append_system_prompt {
        args.push("--append-system-prompt".to_string());
        args.push(path.display().to_string());
    }
    for host in &policy.allow_host {
        args.push("--allow-host".to_string());
        args.push(host.clone());
    }
    args
}

fn launch_command(
    role: DelegateRole,
    session_id: &str,
    prompt: &str,
    session_env: Option<&SessionEnv>,
) -> ChildCommand {
    let policy = session_env
        .map(|env| env.policy.clone())
        .unwrap_or_default();
    let mut args = vec!["--mode".to_string(), "json".to_string()];
    // `--no-session` and `--session-id` contradict in the CLI (gh #69): a
    // volatile worker drops the id selector; the delegate itself refuses
    // volatile parents before launch (gh #663), so this is the honest shape
    // for the builder and any future volatile child.
    if policy.no_session {
        args.push("--no-session".to_string());
    } else {
        args.push("--session-id".to_string());
        args.push(session_id.to_string());
    }
    args.extend(policy_args(&policy));
    args.push("--print".to_string());
    args.push(prompt.to_string());
    for arg in role.child_args() {
        args.push((*arg).to_string());
    }
    let mut env = Vec::new();
    let mut env_remove = Vec::new();
    match role.child_env() {
        Some((key, value)) => env.push((key.to_string(), value.to_string())),
        None => env_remove.push(crate::READ_ONLY_SHELL_ENV.to_string()),
    }
    if let Some(session) = session_env {
        if !session.provider.is_empty() {
            env.push(("LCA_PROVIDER".to_string(), session.provider.clone()));
        }
        if !session.model.is_empty() {
            env.push(("LCA_MODEL".to_string(), session.model.clone()));
        }
        if let Some(thinking) = &session.thinking {
            env.push(("LCA_THINKING".to_string(), thinking.clone()));
        }
        if !session.data_dir.as_os_str().is_empty() {
            env.push((
                "LCA_DATA_DIR".to_string(),
                session.data_dir.display().to_string(),
            ));
        }
        env.push(("LCA_SESSION_ID".to_string(), session_id.to_string()));
    }
    ChildCommand {
        args,
        env,
        env_remove,
    }
}

/// One worker's spawn metadata.
struct WorkerLaunch {
    index: usize,
    worker_id: String,
    name: String,
    task: String,
    prompt: String,
    role: DelegateRole,
    session_id: String,
}

#[allow(clippy::disallowed_methods)] // not reached: has_os() refused above
async fn parallel_delegate(
    call: &ToolCall,
    tasks: Vec<DelegateTask>,
    program: PathBuf,
    cwd: PathBuf,
    session_env: Option<SessionEnv>,
    fleet: SharedFleet,
    cancel: &CancelFlag,
) -> ToolResult {
    let count = tasks.len();
    let mut launches = Vec::with_capacity(count);
    let mut rows = Vec::with_capacity(count);
    for (index, task) in tasks.into_iter().enumerate() {
        let worker_id = format!("{}-{}", call.call_id, index + 1);
        let session_id = fresh_session_id();
        let role = task.role;
        rows.push(
            FleetWorker::new(
                worker_id.clone(),
                task.name.clone(),
                task.task.clone(),
                Some(session_id.clone()),
                None,
            )
            .with_role(role.name()),
        );
        launches.push(WorkerLaunch {
            index,
            worker_id,
            name: task.name,
            task: task.task.clone(),
            prompt: role.prompt(&task.task),
            role,
            session_id,
        });
    }
    {
        let mut fleet = lock_fleet(&fleet);
        for row in rows {
            fleet.start_worker(row);
        }
    }
    let mut handles = Vec::with_capacity(count);
    let mut metas = Vec::with_capacity(count);
    for launch in launches {
        metas.push((
            launch.index,
            launch.worker_id.clone(),
            launch.name.clone(),
            launch.session_id.clone(),
        ));
        let program = program.clone();
        let cwd = cwd.clone();
        let session_env = session_env.clone();
        let fleet = fleet.clone();
        let cancel = cancel.clone();
        handles.push(tokio::spawn(async move {
            run_worker(program, cwd, session_env, fleet, cancel, launch).await
        }));
    }
    let mut outcomes: Vec<Option<WorkerOutcome>> = (0..count).map(|_| None).collect();
    for (handle_index, handle) in handles.into_iter().enumerate() {
        match handle.await {
            Ok(outcome) => {
                if let Some(slot) = outcomes.get_mut(outcome.index) {
                    *slot = Some(outcome);
                }
            }
            Err(err) => {
                if let Some((index, worker_id, name, session_id)) = metas.get(handle_index).cloned()
                    && let Some(slot) = outcomes.get_mut(index)
                {
                    *slot = Some(finish_worker(
                        &fleet,
                        &worker_id,
                        &name,
                        index,
                        &session_id,
                        FleetStatus::Failed,
                        Some(format!("the worker task did not finish: {err}")),
                        None,
                        String::new(),
                        None,
                    ));
                }
            }
        }
    }
    let outcomes: Vec<WorkerOutcome> = outcomes.into_iter().flatten().collect();
    let totals = lock_fleet(&fleet).totals();
    multi_result(call, MultiMode::Parallel, &outcomes, &totals, None)
}

/// Run a chain: one child at a time, each step after the first receiving the
/// previous step's summary as input. A failed or aborted step stops the chain
/// (the next step has no previous summary to act on); unstarted steps are named
/// in the result and there is no automatic retry.
#[allow(clippy::too_many_arguments)]
async fn chain_delegate(
    call: &ToolCall,
    steps: Vec<DelegateTask>,
    program: PathBuf,
    cwd: PathBuf,
    session_env: Option<SessionEnv>,
    fleet: SharedFleet,
    cancel: &CancelFlag,
) -> ToolResult {
    let total = steps.len();
    let labels: Vec<String> = steps.iter().map(|step| step.name.clone()).collect();
    let mut outcomes: Vec<WorkerOutcome> = Vec::new();
    let mut previous_summary: Option<String> = None;
    let mut stopped_at: Option<(usize, String, FleetStatus)> = None;
    for (index, task) in steps.into_iter().enumerate() {
        let worker_id = format!("{}-{}", call.call_id, index + 1);
        let session_id = fresh_session_id();
        let role = task.role;
        {
            let mut fleet = lock_fleet(&fleet);
            fleet.start_worker(
                FleetWorker::new(
                    worker_id.clone(),
                    task.name.clone(),
                    task.task.clone(),
                    Some(session_id.clone()),
                    None,
                )
                .with_role(role.name()),
            );
        }
        let prompt = role.prompt(&chain_prompt(&task.task, previous_summary.as_deref()));
        let launch = WorkerLaunch {
            index,
            worker_id,
            name: task.name.clone(),
            task: task.task.clone(),
            prompt,
            role,
            session_id,
        };
        let outcome = run_worker(
            program.clone(),
            cwd.clone(),
            session_env.clone(),
            fleet.clone(),
            cancel.clone(),
            launch,
        )
        .await;
        let status = outcome.status;
        if status == FleetStatus::Completed {
            previous_summary = Some(outcome.summary.clone());
        }
        outcomes.push(outcome);
        if status != FleetStatus::Completed {
            let not_started: Vec<String> = (index + 1..total)
                .map(|later| format!("step {} ({})", later + 1, labels[later]))
                .collect();
            stopped_at = Some((index, not_started.join(", "), status));
            break;
        }
    }
    let totals = lock_fleet(&fleet).totals();
    multi_result(
        call,
        MultiMode::Chain { total },
        &outcomes,
        &totals,
        stopped_at,
    )
}

/// Run one child from spawn through reap, keeping its fleet row live and
/// returning its settled outcome. `program`/`cwd`/`session_env` are owned so a
/// parallel bundle can spawn several of these concurrently.
#[cfg(any(unix, windows))]
async fn run_worker(
    program: PathBuf,
    cwd: PathBuf,
    session_env: Option<SessionEnv>,
    fleet: SharedFleet,
    cancel: CancelFlag,
    launch: WorkerLaunch,
) -> WorkerOutcome {
    if cancel.is_cancelled() {
        return finish_worker(
            &fleet,
            &launch.worker_id,
            &launch.name,
            launch.index,
            &launch.session_id,
            FleetStatus::Aborted,
            Some("aborted by the user".to_string()),
            None,
            String::new(),
            None,
        );
    }
    // Gh #663: one builder owns the exact child argv/env — role contract plus
    // the parent's run-scoped policy and session identifiers. The child sees
    // identifiers and paths, never secrets.
    let planned = launch_command(
        launch.role,
        &launch.session_id,
        &launch.prompt,
        session_env.as_ref(),
    );
    let mut command = tokio::process::Command::new(&program);
    command
        .args(&planned.args)
        .current_dir(&cwd)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .kill_on_drop(true);
    for (key, value) in &planned.env {
        command.env(key, value);
    }
    for key in &planned.env_remove {
        command.env_remove(key);
    }
    #[cfg(unix)]
    {
        command.process_group(0);
    }

    let mut child = match command.spawn() {
        Ok(child) => child,
        Err(err) => {
            let reason = format!("cannot start delegated worker: {err}");
            return finish_worker(
                &fleet,
                &launch.worker_id,
                &launch.name,
                launch.index,
                &launch.session_id,
                FleetStatus::Failed,
                Some(reason),
                None,
                String::new(),
                None,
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
                let reason = format!("cannot guard the delegated worker's process group: {err}");
                return finish_worker(
                    &fleet,
                    &launch.worker_id,
                    &launch.name,
                    launch.index,
                    &launch.session_id,
                    FleetStatus::Failed,
                    Some(reason),
                    None,
                    String::new(),
                    None,
                );
            }
        },
        None => {
            let _ = child.start_kill();
            let _ = child.wait().await;
            let reason = "the delegated worker has no pid".to_string();
            return finish_worker(
                &fleet,
                &launch.worker_id,
                &launch.name,
                launch.index,
                &launch.session_id,
                FleetStatus::Failed,
                Some(reason),
                None,
                String::new(),
                None,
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
            return finish_worker(
                &fleet,
                &launch.worker_id,
                &launch.name,
                launch.index,
                &launch.session_id,
                FleetStatus::Failed,
                Some(reason),
                None,
                String::new(),
                None,
            );
        }
    };

    if let Some(worker) = lock_fleet(&fleet).worker_mut(&launch.worker_id) {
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
        return finish_worker(
            &fleet,
            &launch.worker_id,
            &launch.name,
            launch.index,
            &launch.session_id,
            FleetStatus::Failed,
            Some(reason),
            None,
            String::new(),
            None,
        );
    };

    let mut out_lines = BufReader::new(stdout).lines();
    let mut err_pipe = stderr;
    let mut stderr_tail: Vec<u8> = Vec::new();
    let mut state = RunState::for_task(launch.task.clone());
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
                        Ok(Some(line)) => apply_event(&fleet, &launch.worker_id, &line, &mut state),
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
        return finish_worker(
            &fleet,
            &launch.worker_id,
            &launch.name,
            launch.index,
            &launch.session_id,
            FleetStatus::Aborted,
            Some("aborted by the user".to_string()),
            exit_code,
            summary,
            Some(&state),
        );
    }
    let ok = exit_code == Some(0) && state.turn_ok != Some(false);
    if ok {
        finish_worker(
            &fleet,
            &launch.worker_id,
            &launch.name,
            launch.index,
            &launch.session_id,
            FleetStatus::Completed,
            None,
            exit_code,
            summary,
            Some(&state),
        )
    } else {
        let reason = state
            .last_error
            .clone()
            .or_else(|| (!stderr_text.is_empty()).then_some(stderr_text))
            .unwrap_or_else(|| match exit_code {
                Some(code) => format!("worker exited with code {code}"),
                None => "worker was killed before it finished".to_string(),
            });
        finish_worker(
            &fleet,
            &launch.worker_id,
            &launch.name,
            launch.index,
            &launch.session_id,
            FleetStatus::Failed,
            Some(reason),
            exit_code,
            summary,
            Some(&state),
        )
    }
}

/// The no-operating-system twin: a worker cannot start, so it settles failed.
/// Unreachable in practice because `delegate` refuses before dispatch.
#[cfg(not(any(unix, windows)))]
async fn run_worker(
    _program: PathBuf,
    _cwd: PathBuf,
    _session_env: Option<SessionEnv>,
    fleet: SharedFleet,
    _cancel: CancelFlag,
    launch: WorkerLaunch,
) -> WorkerOutcome {
    finish_worker(
        &fleet,
        &launch.worker_id,
        &launch.name,
        launch.index,
        &launch.session_id,
        FleetStatus::Failed,
        Some(crate::platform::unsupported_text("delegate")),
        None,
        String::new(),
        None,
    )
}

/// Settle one fleet row and return the outcome the parent report uses.
#[allow(clippy::too_many_arguments)]
fn finish_worker(
    fleet: &SharedFleet,
    worker_id: &str,
    name: &str,
    index: usize,
    session_id: &str,
    status: FleetStatus,
    error: Option<String>,
    exit_code: Option<i32>,
    summary: String,
    progress: Option<&RunState>,
) -> WorkerOutcome {
    let (recorded_session, turns, usage, task) = {
        let mut fleet = lock_fleet(fleet);
        if let Some(worker) = fleet.worker_mut(worker_id) {
            worker.status = status;
            worker.error = error.clone();
            worker.current_tool = None;
            worker.summary = Some(summary.clone());
        }
        let from_worker = fleet.worker(worker_id).cloned();
        let recorded_session = progress
            .and_then(|state| state.session_id.clone())
            .or_else(|| {
                from_worker
                    .as_ref()
                    .and_then(|worker| worker.session_id.clone())
            })
            .filter(|id| !id.is_empty())
            .unwrap_or_else(|| session_id.to_string());
        let turns = progress.map_or_else(
            || from_worker.as_ref().map_or(0, |worker| worker.turns),
            |state| state.turns,
        );
        let usage = progress.map_or_else(
            || {
                from_worker
                    .as_ref()
                    .map(|worker| worker.usage.clone())
                    .unwrap_or_default()
            },
            |state| state.usage.clone(),
        );
        let task = progress.map_or_else(
            || {
                from_worker
                    .as_ref()
                    .map(|worker| worker.task.clone())
                    .unwrap_or_default()
            },
            |state| state.task.clone(),
        );
        (recorded_session, turns, usage, task)
    };
    WorkerOutcome {
        index,
        name: name.to_string(),
        task,
        session_id: recorded_session,
        status,
        error,
        exit_code,
        turns,
        usage,
        summary,
    }
}

/// Kill the whole child tree, then reap the direct child (no zombies).
///
/// The Windows job is consumed here rather than borrowed: a `&Job` held
/// across the reap await would require `Job: Sync`, and the handle is only
/// owned by this call anyway.
#[cfg(any(unix, windows))]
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

fn accumulate_usage(target: &mut Usage, add: &Usage) {
    target.input = target.input.saturating_add(add.input);
    target.output = target.output.saturating_add(add.output);
    target.cache_read = target.cache_read.saturating_add(add.cache_read);
    target.cache_write = target.cache_write.saturating_add(add.cache_write);
    target.cache_write_1h = target.cache_write_1h.saturating_add(add.cache_write_1h);
    if add.cost.is_finite() {
        target.cost += add.cost;
    }
    if add.cost_input.is_finite() {
        target.cost_input += add.cost_input;
    }
    if add.cost_cache_read.is_finite() {
        target.cost_cache_read += add.cost_cache_read;
    }
    if add.cost_cache_write.is_finite() {
        target.cost_cache_write += add.cost_cache_write;
    }
    for (key, value) in &add.extras {
        target.extras.insert(key.clone(), value.clone());
    }
}

fn apply_event(fleet: &SharedFleet, worker_id: &str, line: &str, state: &mut RunState) {
    let Ok(value) = serde_json::from_str::<Value>(line) else {
        return;
    };
    let kind = value.get("type").and_then(Value::as_str).unwrap_or("");
    let mut fleet = lock_fleet(fleet);
    let worker = fleet.worker_mut(worker_id);
    match kind {
        "session-start" => {
            if let Some(id) = value
                .get("id")
                .and_then(Value::as_str)
                .filter(|id| !id.is_empty())
            {
                state.session_id = Some(id.to_string());
                if let Some(worker) = worker {
                    worker.session_id = Some(id.to_string());
                }
            }
        }
        "turn-start" => {
            state.turns = state.turns.saturating_add(1);
            if let Some(worker) = worker {
                worker.turns = state.turns;
            }
        }
        "tool-call" => {
            if value
                .get("parent_call_id")
                .and_then(Value::as_str)
                .is_none()
            {
                let name = value.get("name").and_then(Value::as_str).unwrap_or("");
                let arguments = value.get("arguments").and_then(Value::as_str).unwrap_or("");
                state.tool_count = state.tool_count.saturating_add(1);
                let fallback = format!("call-{}", state.tool_count);
                let call_id = value
                    .get("call_id")
                    .or_else(|| value.get("id"))
                    .and_then(Value::as_str)
                    .filter(|id| !id.is_empty())
                    .map(str::to_string)
                    .unwrap_or(fallback);
                state.current_call = Some(call_id.clone());
                if let Some(worker) = worker {
                    let peek = tool_peek(name, arguments);
                    worker.current_tool = Some(tool_call_summary(name, arguments));
                    worker.note_tool_call(call_id, single_line(name), peek);
                }
            }
        }
        "tool-result" => {
            let call_id = value
                .get("call_id")
                .or_else(|| value.get("id"))
                .and_then(Value::as_str)
                .filter(|id| !id.is_empty());
            if let Some(id) = call_id {
                let status = value
                    .get("status")
                    .and_then(Value::as_str)
                    .unwrap_or("done");
                let current = state.current_call.as_deref() == Some(id);
                if current {
                    state.current_call = None;
                }
                if let Some(worker) = worker {
                    worker.note_tool_result(id, status);
                    if current {
                        worker.current_tool = None;
                    }
                }
            }
        }
        "usage" => {
            let number = |key: &str| value.get(key).and_then(Value::as_u64).unwrap_or(0);
            let float = |key: &str| value.get(key).and_then(Value::as_f64).unwrap_or(0.0);
            let usage = Usage {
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
            };
            accumulate_usage(&mut state.usage, &usage);
            if let Some(worker) = worker {
                worker.add_usage(&usage);
            }
        }
        "text" => {
            if let Some(content) = value.get("content").and_then(Value::as_str) {
                state.final_text = content.to_string();
                if let Some(worker) = worker {
                    worker.summary = Some(truncate_summary(content));
                }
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

/// One-line argument peek for a tool call (never the tool name), bounded to
/// 48 cells. The row adds the name; the report keeps the raw name separately.
fn tool_peek(name: &str, arguments: &str) -> String {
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
    single_line(&peek).chars().take(48).collect()
}

/// The one-line `▸ <current tool>` text: tool name plus a short argument peek.
fn tool_call_summary(name: &str, arguments: &str) -> String {
    let peek = tool_peek(name, arguments);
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
    format!("delegate-{}-{millis}-{seq}", lca_protocol::instance_id())
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

    use super::*;

    // Verifies: gh #674 - a worker whose display row was cleared mid-run still
    // reports its real Completed status, turns, usage, summary and session id
    // from the worker's own accumulated state.
    #[test]
    fn a_completed_worker_keeps_its_real_outcome_after_its_fleet_row_is_cleared() {
        let fleet: SharedFleet =
            std::sync::Arc::new(std::sync::Mutex::new(lca_protocol::fleet::Fleet::new()));
        {
            let mut guard = lock_fleet(&fleet);
            guard.start_worker(FleetWorker::new(
                "w1",
                "scout",
                "inspect auth",
                Some("delegate-session".to_string()),
                Some(1),
            ));
        }
        let mut state = RunState::for_task("inspect auth".to_string());
        for line in [
            r#"{"type":"session-start","id":"delegate-observed"}"#,
            r#"{"type":"turn-start"}"#,
            r#"{"type":"usage","input":120,"output":30,"cost":0.01}"#,
            r#"{"type":"text","content":"found the auth path"}"#,
            r#"{"type":"turn-end","status":"ok"}"#,
        ] {
            apply_event(&fleet, "w1", line, &mut state);
        }
        // The tab switch/replay bug cleared the display row while the child
        // kept running; every later event still reaches local state.
        lock_fleet(&fleet).clear();
        apply_event(
            &fleet,
            "w1",
            r#"{"type":"usage","input":10,"output":5,"cost":0.02}"#,
            &mut state,
        );
        let outcome = finish_worker(
            &fleet,
            "w1",
            "scout",
            0,
            "delegate-launch",
            FleetStatus::Completed,
            None,
            Some(0),
            truncate_summary(&state.final_text),
            Some(&state),
        );
        assert_eq!(outcome.status, FleetStatus::Completed);
        assert_eq!(outcome.session_id, "delegate-observed");
        assert_eq!(outcome.turns, 1);
        assert_eq!(outcome.usage.input, 130);
        assert_eq!(outcome.usage.output, 35);
        assert!((outcome.usage.cost - 0.03).abs() < 1e-9);
        assert_eq!(outcome.task, "inspect auth");
        assert_eq!(outcome.summary, "found the auth path");
        assert!(outcome.error.is_none());
    }
}
