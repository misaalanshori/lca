//! Plan mode's HUD (gh #409 §4.1b): the plan's steps as rows in the fixed
//! part of the dock, above the editor, inside the `footer` region's row cap.
//!
//! # The window, and why it is not just the first three
//!
//! The region is capped at three rows (slice 7's contract). A plan longer than
//! three would hide the current step if the HUD always started at row one, and
//! a HUD whose current row is off-screen is not a progress indicator. So the
//! window starts one row before the current step (clamped) and takes three;
//! a finished plan shows its last three. The badge still says `n/m`, so the
//! hidden rows are counted even when they are not painted.
//!
//! The rows come from [`lca_protocol::plan::PlanSnapshot::rows`]; the same
//! snapshot's `progress` drives the badge, so the two surfaces cannot
//! disagree.

use lca_tui::engine::text::truncate_to_width;

use crate::chat::Chat;
use crate::theme::{Role, Theme};

impl Chat {
    /// The HUD's rows, already styled and width-cut, host-priority (they are
    /// composed before any extension's `footer` rows).
    pub(crate) fn plan_hud_lines(&self, width: u16) -> Vec<String> {
        let rows = self.world.options.hooks.plan_mode.snapshot().rows();
        if rows.is_empty() {
            return Vec::new();
        }
        let current = rows
            .iter()
            .position(|row| row.state == lca_protocol::plan::PlanRowState::Current);
        let start = match current {
            Some(index) => index.saturating_sub(1),
            // Every row done: the last three are the conclusion.
            None => rows.len().saturating_sub(3),
        };
        let start = start.min(rows.len().saturating_sub(3));
        rows[start..]
            .iter()
            .take(3)
            .map(|row| {
                use lca_protocol::plan::PlanRowState;
                let (glyph, styled) = match row.state {
                    PlanRowState::Done => ("✓", struck(&self.theme, &row_line("✓", &row.text))),
                    PlanRowState::Current => (
                        "•",
                        self.theme.role(Role::Accent)(&row_line("•", &row.text)),
                    ),
                    PlanRowState::Pending => {
                        ("○", self.theme.role(Role::Muted)(&row_line("○", &row.text)))
                    }
                };
                let _ = glyph;
                truncate_to_width(&styled, width as usize, "…", false)
            })
            .collect()
    }
}

/// `glyph + sanitized text`: one HUD row without its style.
fn row_line(glyph: &str, text: &str) -> String {
    format!("{glyph} {}", crate::state::sanitize_text(text))
}

/// Dim plus strikethrough, each closing only its own channel: `9`/`29` around
/// the dim style's `2`/`22` + foreground. A done row has to read as done
/// without relying on colour (NFR-28), and the glyph alone is easy to miss on
/// a long list.
fn struck(theme: &Theme, text: &str) -> String {
    format!("\u{1b}[9m{}\u{1b}[29m", (theme.dim)(text))
}
