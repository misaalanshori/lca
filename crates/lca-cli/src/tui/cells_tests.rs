//! Gh #725: the model choice after a registry rebuild, on `reload_model_choice`.

use lca_config::{Config, LoadInput};
use lca_protocol::ModelInfo;

fn config_with(name: &str, text: &str) -> Config {
    let dir = lca_testkit::scratch_path(name);
    let path = dir.join("config.toml");
    std::fs::write(&path, text).expect("seed config");
    Config::load(&LoadInput {
        user_file: Some(path),
        ..Default::default()
    })
    .expect("load")
}

fn model(id: &str) -> ModelInfo {
    ModelInfo {
        id: id.to_string(),
        context_window: 1000,
        max_tokens: 100,
        ..ModelInfo::default()
    }
}

// Verifies: gh #725 - a /reload that changes the configured model adopts it
// when the live provider still offers it, rather than keeping the old model.
#[test]
fn a_changed_configured_model_is_taken_from_the_live_provider_when_it_offers_it() {
    let config = config_with(
        "lca-725-cells-offer",
        "provider = \"live\"\nmodel = \"new-model\"\n",
    );
    let listed = vec![model("old-model"), model("new-model")];
    let (model_id, notice) = super::reload_model_choice(
        &config,
        true,
        "live",
        "old-model",
        "live",
        true,
        true,
        &listed,
    );
    assert_eq!(model_id, "new-model");
    assert!(
        notice.is_none(),
        "the offered model needs no recovery notice"
    );
}

// Verifies: gh #725 - when the live provider is gone the session falls back to
// the configured model instead of entering the zero-model state.
#[test]
fn a_missing_live_provider_falls_back_to_the_configured_model() {
    let config = config_with(
        "lca-725-cells-missing",
        "provider = \"gone\"\nmodel = \"configured-model\"\n",
    );
    let (model_id, notice) = super::reload_model_choice(
        &config,
        false,
        "gone",
        "live-model",
        "gone",
        false,
        false,
        &[],
    );
    assert_eq!(model_id, "configured-model");
    assert!(
        notice
            .as_deref()
            .is_some_and(|text| text.contains("No model is available")),
        "the absent provider still explains the state: {notice:?}"
    );
}
