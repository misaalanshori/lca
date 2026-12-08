//! The zero-provider state (FR-PROV-9): a valid state the interface opens
//! into, so every answer it gives is a promise, not an absence the suite can
//! ignore.
//!
//! The rows read through `dyn Provider`, which is how the host holds the
//! placeholder: a name the configured provider does not answer to, or a model
//! invented from nothing, is the defect class - not a formatting difference.

use lca_provider::{CompletionRequest, ModelInfo, NoProvider, Provider};

fn zero_provider() -> NoProvider {
    NoProvider::new("openai-compatible")
}

// Verifies: FR-PROV-9 - the placeholder answers to the configured provider's
// name, so the zero-provider surface can say which provider is missing.
#[test]
fn the_zero_provider_state_answers_with_the_configured_name() {
    let provider = zero_provider();
    let host_handle: &dyn Provider = &provider;
    assert_eq!(
        host_handle.name(),
        "openai-compatible",
        "the state names the provider that is missing"
    );
}

// Verifies: FR-PROV-9 - zero providers is a valid state, and a placeholder
// that offered a model would make a turn look possible when none is.
#[test]
fn the_zero_provider_state_offers_no_models() {
    let provider = zero_provider();
    let host_handle: &dyn Provider = &provider;
    let models: Vec<ModelInfo> = host_handle.list_models();
    assert!(
        models.is_empty(),
        "the zero-provider state offers nothing to pick: {models:?}"
    );
}

// Verifies: FR-PROV-9, FR-PROV-6 - a turn against the zero-provider state
// fails with the typed, non-retryable `no-model` class and a message naming
// both ways back, before it produces any event.
#[tokio::test]
async fn a_turn_against_the_zero_provider_state_fails_typed_and_names_the_way_back() {
    let provider = zero_provider();
    let (tx, mut rx) = tokio::sync::mpsc::channel(4);
    let error = provider
        .stream(CompletionRequest::default(), tx)
        .await
        .expect_err("a turn cannot silently succeed against no provider");
    assert_eq!(error.class, "no-model", "the headless envelope's class");
    assert!(
        !error.retryable,
        "retrying the same missing provider cannot help (FR-CORE-6)"
    );
    assert!(
        error.message.contains("openai-compatible"),
        "the failure names the provider: {}",
        error.message
    );
    assert!(
        error.message.contains("/login"),
        "the failure names the interactive way back: {}",
        error.message
    );
    assert!(
        error.message.contains("lca ext enable"),
        "the failure names the command-line way back: {}",
        error.message
    );
    assert!(
        rx.try_recv().is_err(),
        "the failure arrives before any stream event"
    );
}
