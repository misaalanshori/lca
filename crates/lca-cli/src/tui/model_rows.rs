//! The model rows and labels: what `/model` offers and how each row reads
//! (FR-PROV-2, gh #3, gh #396).
//!
//! Split from `display.rs` for the 1,200-line ceiling (gate 11). The rules here are
//! their own thing: which models appear, what a row's label says, and what
//! resolving an argument does. `display.rs` keeps the session and settings surfaces.

use super::ModelChoice;
use lca_protocol::CommandEffect;
use std::sync::{Arc, Mutex};

/// The model picker's text: every model the active provider offers,
/// the active one marked (FR-PROV-2 at the interface).
pub(super) fn model_picker_text(
    models: &[lca_protocol::ModelInfo],
    current: &str,
    provider: &str,
    signed_in: bool,
) -> String {
    let live_listed = models
        .iter()
        .any(|m| m.extras.get("provider").is_none_or(|p| p == provider));
    if models.is_empty() {
        if signed_in {
            return format!(
                "{provider} did not list its models. Check the connection and try /model again, or name one: /model <id>"
            );
        }
        return "no models are offered - no provider is ready; run /login".to_string();
    }
    let active = if current.is_empty() { "none" } else { current };
    let mut lines = vec![format!("models offered (active: {active}):")];
    for model in models {
        let marker = if model.id == current { " (active)" } else { "" };
        // A model from another provider names it (gh #177); the active
        // provider's own rows read as they always did.
        let origin = match model.extras.get("provider") {
            Some(origin) if origin != provider => format!(" ({origin})"),
            _ => String::new(),
        };
        // The bundled provider's name repeats its id; don't print it twice.
        let label = if model.name == model.id {
            String::new()
        } else {
            format!(" - {}", model.name)
        };
        lines.push(format!("  {}{marker}{origin}{label}", model.id));
    }
    lines.push("set one with /model <id>".to_string());
    if !live_listed && signed_in {
        lines.push(format!(
            "{provider} did not list its models. Check the connection and try /model again, or name one: /model <id>"
        ));
    }
    lines.join("\n")
}

/// One `/model` row for a provider's list: the raw id, and pi's
/// `model (provider)` label for it (issue #3). Both hosts that build a
/// model list - the live `hooks.models` hook and the startup
/// `UiOptions.models` snapshot - go through here, so the decoration rule
/// exists once and only the label half ever carries it (G2: labels are
/// display-only; selection, completion inserts, resolution, session
/// metadata, and provider calls keep the raw id).
pub(super) fn model_rows(
    models: &[lca_protocol::ModelInfo],
    provider: &str,
) -> Vec<lca_ui::ModelRow> {
    models
        .iter()
        .filter_map(|model| model_label(model, provider))
        .collect()
}

/// The `(id, label)` halves of [`model_rows`] for one model (gh #204):
/// the checklist reuses the label rule without the list shape. `None`
/// for a blank id.
pub(super) fn model_label(
    model: &lca_protocol::ModelInfo,
    provider: &str,
) -> Option<lca_ui::ModelRow> {
    let id = model.id.trim();
    if id.is_empty() {
        return None;
    }
    // Gh #396: the picker's search needs the **provider** as its own field, not
    // just as label decoration - that is what lets `openai` rank the direct entry
    // above a proxy whose label merely contains it.
    //
    // The provider is the model's own `extras["provider"]` when it names one (gh
    // #177: a model from another provider), else the caller's. Deliberately *not*
    // `extras["label"]`: that is a display name (`opencode-go` for a model served
    // by `openai-compatible`), and searching a brand name as if it were the
    // provider is how the wrong row wins.
    let billing = model
        .extras
        .get("provider")
        .map(String::as_str)
        .unwrap_or(provider)
        .to_string();
    if id.contains('/') {
        // Already provider-qualified: printing it twice helps nobody.
        return Some(lca_ui::ModelRow {
            id: id.to_string(),
            label: id.to_string(),
            provider: billing,
        });
    }
    // gh #177: a model from another provider names that
    // provider. gh #31: the row names the service that will
    // bill the call. The provider says so per model - in
    // `extras`, the carrier the WIT record already had - and
    // the caller's provider name is only the fallback for a
    // provider that carries no per-model identity (a bundled
    // or fake one).
    let foreign = model
        .extras
        .get("provider")
        .filter(|origin| *origin != provider);
    let label = foreign
        .map(String::as_str)
        .or_else(|| model.extras.get("label").map(String::as_str));
    let label = match label {
        Some(label) => format!("{id} ({label})"),
        None => format!("{id} ({provider})"),
    };
    Some(lca_ui::ModelRow {
        id: id.to_string(),
        label,
        provider: billing,
    })
}

/// One `/model` invocation: no argument lists (the picker), a known
/// argument switches the session's model everywhere it is read, an
/// unknown one refuses with the real alternatives. The cells are
/// optional only so the listing and refusal paths stay testable
/// without a live session.
#[allow(clippy::too_many_arguments)] // one extra fact (signed_in) keeps the pure helper testable without a Ui.
pub(super) fn model_effect_on(
    models: &[lca_protocol::ModelInfo],
    provider_name: &str,
    active_provider: &str,
    argument: &str,
    model_cell: Option<&Arc<Mutex<ModelChoice>>>,
    label_cell: Option<&Arc<Mutex<String>>>,
    backend: Option<&Arc<lca_core::ext_provider::ProviderBackend>>,
    signed_in: bool,
) -> CommandEffect {
    let argument = argument.trim();
    if argument.is_empty() {
        let current = model_cell
            .map(|cell| {
                cell.lock()
                    .unwrap_or_else(|err| err.into_inner())
                    .id
                    .clone()
            })
            .unwrap_or_default();
        return CommandEffect::ShowWidget(model_picker_text(
            models,
            &current,
            active_provider,
            signed_in,
        ));
    }
    // EFG-041: `/model <arg>` resolves like `--model` does - exact id,
    // `profile/id`, then a fuzzy substring (gh #8's `resolve_pattern`,
    // one resolver for both surfaces). The id that lands in the cell is
    // the resolved one; a pattern nothing matches stays the id the user
    // typed, and the refusal below is what says it is not offered here.
    let target = crate::models::resolve_pattern(argument, models)
        .map(|resolved| resolved.id)
        .unwrap_or_else(|_| argument.to_string());
    let live_listed = models.iter().any(|m| {
        m.extras
            .get("provider")
            .is_none_or(|p| p == active_provider)
    });
    match models.iter().find(|model| model.id == target) {
        Some(model) => {
            if let Some(cell) = model_cell {
                let mut current = cell.lock().unwrap_or_else(|err| err.into_inner());
                current.id = model.id.clone();
                current.window = model.context_window;
            }
            if let Some(label) = label_cell {
                // gh #31: after a switch the footer names the service
                // that will answer for *this* model - its own label out
                // of `extras`, with the caller's provider name only for
                // a model that carries no per-model identity.
                let service = model
                    .extras
                    .get("label")
                    .map(String::as_str)
                    .unwrap_or(provider_name);
                *label.lock().unwrap_or_else(|err| err.into_inner()) =
                    format!("{service}/{}", model.id);
            }
            if let Some(backend) = backend {
                backend.set_model(model.id.clone());
            }
            CommandEffect::ShowWidget(format!(
                "model for this session: {provider_name}/{}",
                model.id
            ))
        }
        None => {
            // A signed-in provider whose own models were not listed cannot
            // check a name: accept it with an unknown window and say it was
            // not checked (gh #766).
            if !live_listed && signed_in {
                if let Some(cell) = model_cell {
                    let mut current = cell.lock().unwrap_or_else(|err| err.into_inner());
                    current.id = target.clone();
                    current.window = 0;
                }
                if let Some(label) = label_cell {
                    *label.lock().unwrap_or_else(|err| err.into_inner()) =
                        format!("{provider_name}/{target}");
                }
                if let Some(backend) = backend {
                    backend.set_model(target.clone());
                }
                return CommandEffect::ShowWidget(format!(
                    "model for this session: {provider_name}/{target} (not checked: {provider_name} did not list its models)"
                ));
            }
            let offered: Vec<&str> = models.iter().map(|model| model.id.as_str()).collect();
            CommandEffect::ShowWidget(format!(
                "no model named `{argument}` for {provider_name}; offered: {}",
                offered.join(", ")
            ))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{model_effect_on, model_picker_text};
    use crate::tui::ModelChoice;
    use lca_protocol::CommandEffect;
    use std::sync::{Arc, Mutex};

    // Verifies: gh #766 - an empty list says why it is empty depending on
    // whether the provider is signed in.
    #[test]
    fn a_signed_in_provider_without_a_list_says_so() {
        let anonymous = model_picker_text(&[], "", "openrouter", false);
        assert!(
            anonymous.contains("no provider is ready; run /login"),
            "{anonymous}"
        );
        let signed = model_picker_text(&[], "", "openrouter", true);
        assert!(
            signed.contains("openrouter did not list its models"),
            "{signed}"
        );
        assert!(signed.contains("/model <id>"), "{signed}");
    }

    // Verifies: gh #766 - a signed-in provider with no list accepts a named
    // model as unknown-window and says it was not checked.
    #[test]
    fn a_name_is_accepted_when_there_is_no_list_to_check_it() {
        let cell = Arc::new(Mutex::new(ModelChoice {
            id: "old".to_string(),
            window: 999,
        }));
        let label = Arc::new(Mutex::new("openrouter/old".to_string()));
        let effect = model_effect_on(
            &[],
            "openrouter",
            "openrouter",
            "new-model",
            Some(&cell),
            Some(&label),
            None,
            true,
        );
        let CommandEffect::ShowWidget(text) = effect else {
            panic!("accepted name answers with text");
        };
        assert_eq!(
            text,
            "model for this session: openrouter/new-model (not checked: openrouter did not list its models)"
        );
        let model = cell.lock().expect("model").clone();
        assert_eq!(model.id, "new-model");
        assert_eq!(model.window, 0, "an unchecked window is unknown");
        assert_eq!(*label.lock().expect("label"), "openrouter/new-model");
    }

    // Verifies: gh #766 - a name outside a non-empty list is still refused with
    // the models that are offered.
    #[test]
    fn a_name_outside_the_list_is_still_refused() {
        let offered = vec![lca_protocol::ModelInfo {
            id: "listed".to_string(),
            name: "listed".to_string(),
            context_window: 1000,
            max_tokens: 0,
            extras: Default::default(),
        }];
        for signed_in in [false, true] {
            let effect = model_effect_on(
                &offered,
                "openrouter",
                "openrouter",
                "missing",
                None,
                None,
                None,
                signed_in,
            );
            let CommandEffect::ShowWidget(text) = effect else {
                panic!("unknown name is refused");
            };
            assert!(text.contains("no model named `missing`"), "{text}");
            assert!(text.contains("listed"), "{text}");
        }
    }

    #[test]
    fn a_name_is_accepted_when_only_another_provider_listed_models() {
        let mut other = lca_protocol::ModelInfo {
            id: "claude-opus-5-6".into(),
            name: "Claude Opus 5.6".into(),
            context_window: 1_000_000,
            max_tokens: 0,
            extras: Default::default(),
        };
        other.extras.insert("provider".into(), "anthropic".into());
        let cell = Arc::new(Mutex::new(ModelChoice {
            id: "old".into(),
            window: 9,
        }));
        let effect = model_effect_on(
            &[other],
            "openrouter",
            "openrouter",
            "vendor/new-model",
            Some(&cell),
            None,
            None,
            true,
        );
        let CommandEffect::ShowWidget(text) = effect else {
            panic!("text")
        };
        assert!(text.contains("did not list its models"), "{text}");
        assert_eq!(cell.lock().expect("cell").id, "vendor/new-model");
    }

    #[test]
    fn a_picker_with_only_another_providers_models_says_so_as_the_last_line() {
        let mut other = lca_protocol::ModelInfo {
            id: "claude-opus-5-6".into(),
            name: "Claude Opus 5.6".into(),
            context_window: 1_000_000,
            max_tokens: 0,
            extras: Default::default(),
        };
        other.extras.insert("provider".into(), "anthropic".into());
        let text = model_picker_text(&[other], "", "openrouter", true);
        let last = text.lines().last().expect("picker has lines");
        assert!(last.contains("did not list its models"), "{text}");
        assert!(text.contains("claude-opus-5-6"), "{text}");
    }
}
