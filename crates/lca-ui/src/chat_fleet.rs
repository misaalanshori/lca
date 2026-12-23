//! The fleet's live footer rows (gh #409 §4.2, building on gh #407 slice 7's
//! `footer` region). The delegate tool writes the shared fleet state from the
//! child's JSONL events; this file derives every row from that one snapshot,
//! so the worker row and the rollup cannot disagree.
//!
//! The region holds at most three rows across all producers. The rollup is the
//! first row (a header line), then up to two worker rows one each - which is
//! why two children plus their total fit exactly in the reserved three, and
//! why the rollup is the line that survives a narrow/truncated fleet. Parallel
//! and chained fleets share this same compact view; the rest of the workers
//! and each worker's task/status/usage/summary/tool history live in the
//! `Ctrl+O` reports (`transcript/fleet_report.rs`).
//!
//! Each worker row carries a **recent-tools ring** of the tail of its
//! `tool_history` (gh #409 §4.2): at most `RECENT_TOOLS_CAP` calls, oldest
//! dropped first when the row's width cannot hold them, with the hidden count
//! in `+N more`. The glyph and role come from the transcript's own `ToolStatus`
//! vocabulary, and the live `▸ <current tool>` line names the same call the
//! ring shows as `running`.

use lca_protocol::fleet::{FleetStatus, FleetToolCall, FleetWorker, lock as lock_fleet};
use lca_tui::engine::text::{truncate_to_width, visible_width};

use crate::chat::Chat;
use crate::state::sanitize_text;
use crate::theme::{Role, StyleFn};
use crate::transcript::ToolStatus;

impl Chat {
    /// The fleet HUD's rows, already styled and width-cut, host-priority after
    /// the plan HUD and before extension `footer` rows.
    pub(crate) fn fleet_lines(&self, width: u16) -> Vec<String> {
        let Some(shared) = self
            .live_fleet()
            .or_else(|| self.world.options.fleet.clone())
        else {
            return Vec::new();
        };
        let fleet = lock_fleet(&shared);
        if fleet.is_empty() {
            return Vec::new();
        }
        let totals = fleet.totals();
        let mut rows = Vec::new();
        let rollup = format!(
            "fleet {} · {} · ↑{} ↓{} · {}",
            workers_label(totals.workers),
            turns_label(totals.turns),
            crate::footer::compact(totals.usage.input),
            crate::footer::compact(totals.usage.output),
            crate::format_cost(totals.usage.cost)
        );
        rows.push(truncate_to_width(
            &(self.theme.role(Role::Muted))(&rollup),
            width as usize,
            "…",
            false,
        ));
        // Two worker rows plus the rollup fill the region's three-row cap.
        for worker in fleet.workers().iter().take(2) {
            rows.push(self.fleet_row(worker, width));
        }
        rows
    }

    fn fleet_row(&self, worker: &FleetWorker, width: u16) -> String {
        let role = match worker.status {
            FleetStatus::Running => Role::Accent,
            FleetStatus::Completed => Role::Success,
            FleetStatus::Failed => Role::Error,
            FleetStatus::Aborted => Role::Warning,
        };
        let icon = self.theme.role(role)(worker.status.glyph());
        let name = sanitize_text(&worker.name);
        let role_name = sanitize_text(&worker.role);
        let role_name = if role_name.trim().is_empty() {
            "worker".to_string()
        } else {
            role_name
        };
        let task = sanitize_text(&worker.task);
        let task: String = task.chars().take(40).collect();
        let base = format!(
            "{icon} {name} [{role_name}] · {} · ↑{} ↓{} · {} · {task}",
            turns_label(worker.turns),
            crate::footer::compact(worker.usage.input),
            crate::footer::compact(worker.usage.output),
            crate::format_cost(worker.usage.cost)
        );
        let current = worker.current_tool.as_deref().map(sanitize_text);
        let ring = self.recent_tools_ring(worker, width as usize, &base, current.as_deref());
        let mut row = base;
        if let Some(ring) = ring {
            row.push_str(" · ");
            row.push_str(&ring);
        }
        if let Some(current) = current {
            row.push_str(" ▸ ");
            row.push_str(&current);
        }
        truncate_to_width(&row, width as usize, "…", false)
    }

    /// The recent-tools ring for one worker row (gh #409 §4.2): the tail of
    /// `tool_history` (last [`RECENT_TOOLS_CAP`] calls), oldest dropped first
    /// when the row width cannot hold them, with the hidden count in `+N more`.
    /// `None` when no call fits (the full history stays in `Ctrl+O`).
    fn recent_tools_ring(
        &self,
        worker: &FleetWorker,
        width: usize,
        base: &str,
        current: Option<&str>,
    ) -> Option<String> {
        let calls = &worker.tool_history;
        if calls.is_empty() {
            return None;
        }
        let start = calls.len().saturating_sub(RECENT_TOOLS_CAP);
        let tail = &calls[start..];
        // The `▸` suffix and the ` · ` before the ring are paid first.
        let suffix = current.map_or(0, |tool| 3 + visible_width(tool));
        let budget = width.saturating_sub(visible_width(base) + suffix);
        for show in (1..=tail.len()).rev() {
            let entries = &tail[tail.len() - show..];
            let hidden = calls.len() - show;
            let plain: Vec<String> = entries
                .iter()
                .map(|call| format!("{} {}", ring_glyph(&call.status), ring_name(call)))
                .collect();
            let mut ring_width: usize = plain
                .iter()
                .map(|entry| visible_width(entry))
                .sum::<usize>()
                + 3 * (show.saturating_sub(1));
            if hidden > 0 {
                ring_width += 3 + visible_width(&format!("+{hidden} more"));
            }
            if ring_width + 3 > budget {
                continue;
            }
            let mut ring = entries
                .iter()
                .map(|call| {
                    let glyph = ring_glyph(&call.status);
                    let style = ring_style(&self.theme, &call.status);
                    style(&format!("{glyph} {}", ring_name(call)))
                })
                .collect::<Vec<_>>()
                .join(" · ");
            if hidden > 0 {
                ring.push_str(" · ");
                ring.push_str(&(self.theme.role(Role::Muted))(&format!("+{hidden} more")));
            }
            return Some(ring);
        }
        None
    }
}

/// How many recent calls the ring keeps before the rest counts as `+N more`
/// (the tail of `tool_history`; older calls stay in the `Ctrl+O` report).
const RECENT_TOOLS_CAP: usize = 3;

/// A call's display name: the tool name, or its call id when the result
/// arrived without a matching call record.
fn ring_name(call: &FleetToolCall) -> String {
    let raw = if call.name.trim().is_empty() {
        call.call_id.as_str()
    } else {
        call.name.as_str()
    };
    sanitize_text(raw)
}

fn ring_glyph(status: &str) -> char {
    ToolStatus::from_fleet_word(status).glyph()
}

fn ring_style(theme: &crate::theme::Theme, status: &str) -> StyleFn {
    ToolStatus::from_fleet_word(status).style(theme)
}

fn turns_label(turns: u32) -> String {
    if turns == 1 {
        "1 turn".to_string()
    } else {
        format!("{turns} turns")
    }
}

fn workers_label(workers: usize) -> String {
    if workers == 1 {
        "1 worker".to_string()
    } else {
        format!("{workers} workers")
    }
}
