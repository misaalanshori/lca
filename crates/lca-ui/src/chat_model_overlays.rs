//! The `/model` and `/scoped-models` overlay bodies (gh #396), split from
//! `chat_overlays.rs` at gate 11's ceiling.

use super::chat::Chat;
use crate::chat_overlays::save_hint;
use crate::chat_pickers::{ModelPicker, ScopedModelsPicker};
use crate::empty_states::{EmptySurface, collection_summary, empty_state};

const HINT_SCOPED_MODELS: &str = "↑↓ move · space toggle · ctrl+a matching · alt+↑/↓ move · enter save · esc close · type to filter";

fn format_context(tokens: u32) -> String {
    if tokens == 0 {
        "unknown".to_string()
    } else if tokens >= 1000 {
        format!("{}k", tokens / 1000)
    } else {
        tokens.to_string()
    }
}

fn format_price(price: Option<(f64, f64)>) -> String {
    match price {
        Some((input, output)) => format!("${input:.2}/${output:.2} per 1M"),
        None => "not listed".to_string(),
    }
}

impl Chat {
    /// Whether a scoped row's model is absent from every offered list, so the
    /// checklist can strike it through (gh #396).
    fn scoped_row_unavailable(&self, id: &str) -> bool {
        let rows = self
            .model_rows_snapshot()
            .unwrap_or_else(|| self.world.options.models.clone());
        if rows.is_empty() {
            return false;
        }
        !rows.iter().any(|row| {
            row.id == id
                || row.id.ends_with(&format!("/{id}"))
                || id.ends_with(&format!("/{}", row.id))
        })
    }

    /// The `/scoped-models` checklist overlay (gh #204 + gh #396).
    pub(super) fn compose_scoped_models(
        &self,
        viewport: &mut [String],
        width: u16,
        height: u16,
    ) -> bool {
        let Some(picker) = self.world.overlays.get::<ScopedModelsPicker>() else {
            return false;
        };
        let cycle_key = self.keybindings.display_keys("app.model.cycleForward");
        let cycle = if cycle_key.is_empty() {
            String::new()
        } else {
            format!(" ({cycle_key})")
        };
        let summary = collection_summary(picker.configured_count());
        let mut body = vec![
            format!("Toggle the quick-cycle rotation{cycle}: {summary}"),
            self.caret_row(
                "  search: ",
                &picker.query,
                "",
                crate::chat_focus::Field::ScopedSearch,
            ),
        ];
        let visible = picker.visible();
        if visible.is_empty() {
            body.push("  no models match".to_string());
        }
        for (position, item) in &visible {
            let mark = if picker.is_checked(&item.id) {
                "[x]"
            } else {
                "[ ]"
            };
            let cur = if *position == picker.selected {
                '>'
            } else {
                ' '
            };
            let context = if item.context == 0 {
                String::new()
            } else {
                format!(" ({}k ctx)", item.context / 1_000)
            };
            let unavailable = self.scoped_row_unavailable(&item.id);
            let mut row = format!(" {cur} {mark} {}{context}", item.label);
            if unavailable {
                row.push_str(" [unavailable]");
                if self.theme.colored {
                    row = format!("\x1b[9m{row}\x1b[29m");
                }
            }
            body.push(row);
        }
        let title = if picker.dirty {
            "scoped-models (unsaved)"
        } else {
            "scoped-models"
        };
        self.picker_overlay(
            viewport,
            width,
            height,
            title,
            &body,
            HINT_SCOPED_MODELS,
            &self.theme,
            (!visible.is_empty()).then_some(2 + picker.selected),
        );
        true
    }

    /// The `/model` overlay with its scope row and highlighted-model detail
    /// line (gh #396); both rows always occupy their space.
    pub(super) fn compose_model_picker(
        &self,
        viewport: &mut [String],
        width: u16,
        height: u16,
    ) -> bool {
        let Some(picker) = self.world.overlays.get::<ModelPicker>() else {
            return false;
        };
        let active = self.model_label();
        let mut body = vec![
            self.caret_row(
                "  search: ",
                &picker.query,
                "",
                crate::chat_focus::Field::ModelSearch,
            ),
            format!("  {}", picker.scope_label()),
        ];
        if picker.models.is_empty() && picker.loading {
            let frame =
                crate::separator::FRAMES.get(picker.loading_frame % crate::separator::FRAMES.len());
            body.push(format!("  {} Loading models…", frame.unwrap_or(&"…")));
        } else if picker.models.is_empty() {
            body.push(format!("  {}", empty_state(EmptySurface::ModelNoModels)));
        } else if picker.matches.is_empty() {
            body.push(format!("  {}", empty_state(EmptySurface::ModelNoMatches)));
        }
        for (row, index) in picker.matches.iter().enumerate() {
            let entry = &picker.models[*index];
            let (raw_id, label) = (&entry.id, &entry.label);
            if label.trim().is_empty() {
                continue;
            }
            let cur = if row == picker.selected { '>' } else { ' ' };
            let mark = if active.ends_with(&format!("/{raw_id}")) || active == raw_id.as_str() {
                "  ✓"
            } else {
                ""
            };
            body.push(format!(" {cur} {label}{mark}"));
        }
        if !picker.matches.is_empty() {
            body.push(format!(
                "  ({}/{})",
                picker.selected + 1,
                picker.matches.len()
            ));
        }
        let detail = match picker.selected_entry() {
            Some(entry) => {
                let facts = self
                    .world
                    .options
                    .hooks
                    .model_detail
                    .as_ref()
                    .and_then(|detail| detail(&entry.id));
                let provider = facts
                    .as_ref()
                    .map(|f| f.provider.clone())
                    .filter(|p| !p.is_empty())
                    .unwrap_or_else(|| {
                        if entry.provider.is_empty() {
                            "unknown".to_string()
                        } else {
                            entry.provider.clone()
                        }
                    });
                let id = facts
                    .as_ref()
                    .map(|f| f.id.clone())
                    .filter(|id| !id.is_empty())
                    .unwrap_or_else(|| entry.id.clone());
                let context = facts.as_ref().map(|f| f.context).unwrap_or(0);
                let price = facts.as_ref().and_then(|f| f.price);
                format!(
                    "  provider: {provider} · id: {id} · context: {} · price: {}",
                    format_context(context),
                    format_price(price)
                )
            }
            None => "  provider: — · id: — · context: unknown · price: not listed".to_string(),
        };
        body.push(detail);
        let mut hint = save_hint(&self.keybindings, "app.models.save", true);
        hint.push_str(" · tab scope");
        if let Some(status) = picker.refresh_status.label() {
            hint.push_str(" · ");
            hint.push_str(&status);
        }
        self.picker_overlay(
            viewport,
            width,
            height,
            "model",
            &body,
            &hint,
            &self.theme,
            (!picker.matches.is_empty()).then_some(2 + picker.selected),
        );
        true
    }
}
