//! The `/model` refresh and detail hooks (gh #396), split from `hooks.rs` at
//! gate 11's ceiling.

use std::sync::Arc;

use super::Ui;
use lca_ui::state::{ModelDetail, ModelFacts, ModelRefresh};

/// Ask the providers for the current model list in the background.
pub(super) fn refresh(ui: Arc<Ui>) -> ModelRefresh {
    Arc::new(move || {
        let rows = super::display::model_rows(&ui.offered_models(), &ui.live_name());
        if rows.is_empty() && crate::provider_ready(&ui.live_name(), &ui.data) {
            Err(ui.live_name())
        } else {
            Ok(rows)
        }
    })
}

/// Detail-line facts (provider, id, context, price) for one highlighted id.
pub(super) fn detail(ui: Arc<Ui>) -> ModelDetail {
    Arc::new(move |id: &str| {
        let models = ui.all_models();
        let model = models
            .iter()
            .find(|model| model.id == id || id.ends_with(&format!("/{}", model.id)))?;
        let provider = model
            .extras
            .get("provider")
            .cloned()
            .unwrap_or_else(|| ui.live_name());
        let details = lca_registry::models::lookup(&provider, &model.id);
        let context = if model.context_window > 0 {
            model.context_window
        } else {
            details
                .as_ref()
                .and_then(lca_registry::models::ModelDetails::context_window)
                .unwrap_or(0)
        };
        let price = details
            .as_ref()
            .and_then(lca_registry::models::ModelDetails::rates)
            .map(|rates| (rates.input_per_mtok, rates.output_per_mtok));
        Some(ModelFacts {
            provider,
            id: model.id.clone(),
            context,
            price,
        })
    })
}
