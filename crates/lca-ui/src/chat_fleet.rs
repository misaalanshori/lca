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

use lca_protocol::fleet::{FleetStatus, FleetWorker, lock as lock_fleet};
use lca_tui::engine::text::truncate_to_width;

use crate::chat::Chat;
use crate::theme::Role;

impl Chat {
    /// The fleet HUD's rows, already styled and width-cut, host-priority after
    /// the plan HUD and before extension `footer` rows.
    pub(crate) fn fleet_lines(&self, width: u16) -> Vec<String> {
        let Some(shared) = &self.world.options.fleet else {
            return Vec::new();
        };
        let fleet = lock_fleet(shared);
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
        let name = crate::state::sanitize_text(&worker.name);
        let task = crate::state::sanitize_text(&worker.task);
        let task: String = task.chars().take(40).collect();
        let mut row = format!(
            "{icon} {name} · {} · ↑{} ↓{} · {} · {task}",
            turns_label(worker.turns),
            crate::footer::compact(worker.usage.input),
            crate::footer::compact(worker.usage.output),
            crate::format_cost(worker.usage.cost)
        );
        if let Some(tool) = &worker.current_tool {
            row.push_str(" ▸ ");
            row.push_str(&crate::state::sanitize_text(tool));
        }
        truncate_to_width(&row, width as usize, "…", false)
    }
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
