//! Delegate outcome types and parent-facing result copy (gh #409 §4.2).
//!
//! Split from `delegate.rs` for the workspace file ceiling (gate 11): the
//! single-worker result keeps its slice-4 contract exactly, while parallel and
//! chain results add each worker's compact summary plus the rollup.

use lca_protocol::fleet::FleetStatus;
use lca_protocol::{ToolCall, ToolResult, Usage};

/// One finished worker, enough to build both the parent summary and the report.
pub(super) struct WorkerOutcome {
    pub(super) index: usize,
    pub(super) name: String,
    pub(super) task: String,
    pub(super) session_id: String,
    pub(super) status: FleetStatus,
    pub(super) error: Option<String>,
    pub(super) exit_code: Option<i32>,
    pub(super) turns: u32,
    pub(super) usage: Usage,
    pub(super) summary: String,
}

impl WorkerOutcome {
    pub(super) fn usage_line(&self) -> String {
        format!(
            "↑{} ↓{} · {}",
            self.usage.input,
            self.usage.output,
            lca_protocol::format_cost(self.usage.cost)
        )
    }
}

pub(super) enum MultiMode {
    Parallel,
    Chain { total: usize },
}

/// Build the parent-facing result for a parallel or chain fleet: each worker's
/// compact summary plus the rollup, never the child's bulk.
pub(super) fn multi_result(
    call: &ToolCall,
    mode: MultiMode,
    outcomes: &[WorkerOutcome],
    totals: &lca_protocol::fleet::FleetTotals,
    stopped_at: Option<(usize, String, FleetStatus)>,
) -> ToolResult {
    let aborted = outcomes
        .iter()
        .any(|outcome| outcome.status == FleetStatus::Aborted);
    let completed = outcomes
        .iter()
        .filter(|outcome| outcome.status == FleetStatus::Completed)
        .count();
    let failed = outcomes.len().saturating_sub(completed);
    let mut lines = Vec::new();
    match &mode {
        MultiMode::Parallel => {
            if aborted {
                lines.push(format!(
                    "delegated {} workers aborted by the user; every worker's process tree was stopped",
                    outcomes.len()
                ));
            } else {
                lines.push(format!(
                    "delegated {} workers ({completed} done, {failed} failed)",
                    outcomes.len()
                ));
            }
        }
        MultiMode::Chain { total } => {
            if let Some((index, not_started, status)) = &stopped_at {
                if aborted || *status == FleetStatus::Aborted {
                    lines.push(format!(
                        "delegated chain of {total} steps aborted by the user; stopped at step {} ({}); every started worker's process tree was stopped",
                        index + 1,
                        outcomes
                            .get(*index)
                            .map(|outcome| outcome.name.as_str())
                            .unwrap_or("worker")
                    ));
                } else {
                    lines.push(format!(
                        "delegated chain of {total} steps; stopped at step {} ({}): {}",
                        index + 1,
                        outcomes
                            .get(*index)
                            .map(|outcome| outcome.name.as_str())
                            .unwrap_or("worker"),
                        status.word()
                    ));
                }
                if !not_started.is_empty() {
                    lines.push(format!("not started: {not_started}"));
                }
            } else {
                lines.push(format!("delegated chain of {total} steps (all done)"));
            }
        }
    }
    lines.push(format!(
        "fleet: {} · {} · ↑{} ↓{} · {}",
        if totals.workers == 1 {
            "1 worker".to_string()
        } else {
            format!("{} workers", totals.workers)
        },
        if totals.turns == 1 {
            "1 turn".to_string()
        } else {
            format!("{} turns", totals.turns)
        },
        totals.usage.input,
        totals.usage.output,
        lca_protocol::format_cost(totals.usage.cost)
    ));
    if aborted {
        let resumable: Vec<String> = outcomes
            .iter()
            .map(|outcome| {
                format!(
                    "{} (session_id: {}, resume with: lca --resume {})",
                    outcome.name, outcome.session_id, outcome.session_id
                )
            })
            .collect();
        if !resumable.is_empty() {
            lines.push(format!("resumable workers: {}", resumable.join("; ")));
        }
    }
    for (index, outcome) in outcomes.iter().enumerate() {
        let label = match mode {
            MultiMode::Parallel => format!("### {} ({})", outcome.name, outcome.status.word()),
            MultiMode::Chain { .. } => format!(
                "### step {}: {} ({})",
                index + 1,
                outcome.name,
                outcome.status.word()
            ),
        };
        lines.push(String::new());
        lines.push(label);
        lines.push(format!("task: {}", outcome.task));
        lines.push(format!(
            "session_id: {} (resume with: lca --resume {})",
            outcome.session_id, outcome.session_id
        ));
        lines.push(format!(
            "turns: {} · {}",
            outcome.turns,
            outcome.usage_line()
        ));
        if let Some(error) = &outcome.error {
            lines.push(format!("error: {error}"));
        }
        lines.push("summary:".to_string());
        if outcome.summary.is_empty() {
            lines.push("(the worker produced no final text)".to_string());
        } else {
            lines.push(outcome.summary.clone());
        }
    }
    let content = lines.join("\n");
    let mut result = if failed == 0 && !aborted {
        ToolResult::ok(call.call_id.clone(), content)
    } else {
        ToolResult::error(call.call_id.clone(), content)
    };
    result.extras.insert(
        "delegate-status".to_string(),
        if aborted {
            "aborted".to_string()
        } else if failed == 0 {
            "done".to_string()
        } else {
            "failed".to_string()
        },
    );
    result
}

/// Build the single-worker parent result (the unchanged contract from gh #409
/// slice 4): status, turns/usage, resumable session id, and bounded summary.
pub(super) fn single_result(call: &ToolCall, outcome: WorkerOutcome) -> ToolResult {
    let usage_line = outcome.usage_line();
    let recorded_session = &outcome.session_id;
    let content = match outcome.status {
        FleetStatus::Aborted => format!(
            "delegated to {} aborted by the user; the worker's process tree was stopped\n\
             session_id: {recorded_session} (resume with: lca --resume {recorded_session})\n\
             turns: {} · {usage_line}",
            outcome.name, outcome.turns
        ),
        FleetStatus::Completed => format!(
            "delegated to {} (completed)\n\
             turns: {} · {usage_line}\n\
             session_id: {recorded_session} (resume with: lca --resume {recorded_session})\n\
             summary:\n{}",
            outcome.name,
            outcome.turns,
            if outcome.summary.is_empty() {
                "(the worker produced no final text)"
            } else {
                outcome.summary.as_str()
            }
        ),
        FleetStatus::Failed | FleetStatus::Running => format!(
            "delegated to {} failed: {}\n\
             turns: {} · {usage_line}\n\
             session_id: {recorded_session} (resume with: lca --resume {recorded_session}){}",
            outcome.name,
            outcome
                .error
                .as_deref()
                .unwrap_or("the worker did not finish"),
            outcome.turns,
            if outcome.summary.is_empty() {
                String::new()
            } else {
                format!("\nsummary:\n{}", outcome.summary)
            }
        ),
    };
    let mut result = if outcome.status == FleetStatus::Completed {
        ToolResult::ok(call.call_id.clone(), content)
    } else {
        ToolResult::error(call.call_id.clone(), content)
    };
    result
        .extras
        .insert("delegate-session-id".to_string(), recorded_session.clone());
    result.extras.insert(
        "delegate-status".to_string(),
        outcome.status.word().to_string(),
    );
    if let Some(code) = outcome.exit_code {
        result
            .extras
            .insert("delegate-exit".to_string(), code.to_string());
    }
    if let Some(error) = outcome.error {
        result.extras.insert("delegate-error".to_string(), error);
    }
    result
}
