//! Per-worker Markdown reports behind `Ctrl+O` (gh #409 §4.2).
//!
//! The compact fleet rows in the footer stay the live view; the expanded
//! reports are the detail: each worker's task, status, turns/usage/cost, final
//! summary and its top-level tool history (name + one-line argument peek +
//! status, read from the same child `--mode json` records the live row uses).
//! They render as transcript content so the fullscreen window can scroll them
//! and they collapse to zero rows on the same chord.

use lca_protocol::SharedFleet;
use lca_protocol::fleet::{FleetStatus, FleetToolCall, FleetWorker, lock as lock_fleet};
use lca_tui::widgets::markdown::{MarkdownOptions, render_markdown};

use crate::theme::Theme;

/// The Markdown source for one worker's report.
pub(crate) fn worker_markdown(worker: &FleetWorker) -> String {
    let mut lines = Vec::new();
    let role = single_line(&worker.role);
    let role = if role.trim().is_empty() {
        "worker".to_string()
    } else {
        role
    };
    lines.push(format!(
        "### {} · {}",
        single_line(&worker.name),
        worker.status.word()
    ));
    lines.push(String::new());
    lines.push(format!("- role: {role}"));
    lines.push(format!("- task: {}", single_line(&worker.task)));
    lines.push(format!(
        "- status: {} · {} · ↑{} ↓{} · {}",
        worker.status.word(),
        turns_label(worker.turns),
        worker.usage.input,
        worker.usage.output,
        lca_protocol::format_cost(worker.usage.cost)
    ));
    if let Some(session) = worker.session_id.as_deref().filter(|id| !id.is_empty()) {
        lines.push(format!(
            "- session: {session} (resume with: lca --resume {session})"
        ));
    }
    if let Some(error) = worker.error.as_deref().filter(|error| !error.is_empty()) {
        lines.push(format!("- error: {}", single_line(error)));
    }
    lines.push(String::new());
    lines.push("**Summary**".to_string());
    lines.push(String::new());
    lines.push(match worker.summary.as_deref() {
        Some(summary) if !summary.trim().is_empty() => summary.to_string(),
        Some(_) => "(the worker produced no final text)".to_string(),
        None if worker.status == FleetStatus::Running => "(running; no summary yet)".to_string(),
        None => "(no summary text)".to_string(),
    });
    lines.push(String::new());
    lines.push(format!(
        "**Tool history** ({} {})",
        worker.tool_history.len(),
        if worker.tool_history.len() == 1 {
            "call"
        } else {
            "calls"
        }
    ));
    lines.push(String::new());
    if worker.tool_history.is_empty() {
        lines.push("- (no top-level tool calls)".to_string());
    } else {
        for call in &worker.tool_history {
            lines.push(tool_row(call));
        }
    }
    lines.join("\n")
}

fn tool_row(call: &FleetToolCall) -> String {
    let name = single_line(&call.name);
    let args = single_line(&call.args);
    let subject = match (name.is_empty(), args.is_empty()) {
        (false, false) => format!("{name} {args}"),
        (false, true) => name,
        (true, false) => args,
        (true, true) => call.call_id.clone(),
    };
    format!("- {subject} — {}", single_line(&call.status))
}

fn turns_label(turns: u32) -> String {
    if turns == 1 {
        "1 turn".to_string()
    } else {
        format!("{turns} turns")
    }
}

fn single_line(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// The full expanded block: one Markdown heading, then each worker's report
/// rendered through the transcript's markdown path at `width`. Empty when no
/// fleet has run.
pub(super) fn render(
    shared: &SharedFleet,
    width: u16,
    theme: &Theme,
    options: &MarkdownOptions,
) -> Vec<String> {
    let sources = {
        let fleet = lock_fleet(shared);
        if fleet.is_empty() {
            return Vec::new();
        }
        fleet
            .workers()
            .iter()
            .map(worker_markdown)
            .collect::<Vec<_>>()
    };
    let count = sources.len();
    let mut out = Vec::new();
    out.push(String::new());
    out.extend(render_markdown(
        &format!(
            "## Fleet reports ({count} {})",
            if count == 1 { "worker" } else { "workers" }
        ),
        width as usize,
        &theme.markdown(),
        options,
    ));
    for source in sources {
        out.push(String::new());
        out.extend(render_markdown(
            &source,
            width as usize,
            &theme.markdown(),
            options,
        ));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use lca_protocol::Usage;

    #[test]
    fn worker_markdown_names_task_status_usage_summary_and_tools() {
        let mut worker = FleetWorker::new(
            "c1",
            "scout",
            "inspect the auth path",
            Some("delegate-abc".to_string()),
            Some(7),
        );
        worker.status = FleetStatus::Completed;
        worker.turns = 2;
        worker.usage = Usage {
            input: 120,
            output: 30,
            cost: 0.01,
            ..Default::default()
        };
        worker.summary = Some("found the auth path".to_string());
        worker.note_tool_call(
            "t1".to_string(),
            "read".to_string(),
            "src/auth.rs".to_string(),
        );
        worker.note_tool_result("t1", "ok");
        let md = worker_markdown(&worker);
        for needle in [
            "scout",
            "done",
            "inspect the auth path",
            "↑120 ↓30 · $0.01",
            "found the auth path",
            "read src/auth.rs — ok",
            "delegate-abc",
        ] {
            assert!(md.contains(needle), "{needle:?} missing from:\n{md}");
        }
    }
}
