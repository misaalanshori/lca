//! Gh #732: the Anthropic provider offered only retired Claude 3 models.
//! The fallback table is current, a retired model named explicitly fails with
//! a `/model` hint and no retry, and every offered model is priced in the
//! bundled stub catalog.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code: a panic here is a failed assertion.

use std::collections::HashMap;
use std::sync::Mutex;

use lca_protocol::{CapabilityError, ProviderCap, StreamFailure};

#[derive(Default)]
struct Double {
    credentials: Mutex<HashMap<String, String>>,
    requests: Mutex<Vec<(String, String)>>,
    status: u16,
    body: String,
}

impl ProviderCap for Double {
    fn net_request(
        &self,
        method: &str,
        url: &str,
        _headers: &[(&str, &str)],
        _body: Option<&[u8]>,
    ) -> Result<u32, CapabilityError> {
        self.requests
            .lock()
            .expect("requests")
            .push((method.to_string(), url.to_string()));
        Ok(1)
    }

    fn net_response_status(&self, _handle: u32) -> Result<u16, CapabilityError> {
        Ok(self.status)
    }

    fn net_read_body(&self, handle: u32, _max: usize) -> Result<Option<Vec<u8>>, CapabilityError> {
        let key = format!("read:{handle}");
        let mut credentials = self.credentials.lock().expect("credentials");
        if credentials.remove(&key).is_some() {
            return Ok(None);
        }
        credentials.insert(key, "done".to_string());
        Ok(Some(self.body.as_bytes().to_vec()))
    }

    fn net_close_response(&self, _handle: u32) -> Result<(), CapabilityError> {
        Ok(())
    }

    fn credentials_get(&self, key: &str) -> Option<String> {
        self.credentials
            .lock()
            .expect("credentials")
            .get(key)
            .cloned()
    }

    fn credentials_set(&self, key: &str, value: &str) -> Result<(), CapabilityError> {
        self.credentials
            .lock()
            .expect("credentials")
            .insert(key.to_string(), value.to_string());
        Ok(())
    }

    fn credentials_delete(&self, key: &str) -> Result<(), CapabilityError> {
        self.credentials.lock().expect("credentials").remove(key);
        Ok(())
    }
}

fn table_double() -> Double {
    // `net_read_body` marks its handle read in the credential map; start empty.
    Double {
        status: 500,
        body: String::new(),
        ..Double::default()
    }
}

// Verifies: gh #732 - without a credential, the table lists current models
// only, starts with claude-opus-5-6, and sends no request.
#[test]
fn the_fallback_table_lists_no_retired_model() {
    let cap = table_double();
    let models = anthropic::list_models(&cap);
    assert!(!models.is_empty());
    assert_eq!(models[0].id, "claude-opus-5-6");
    for model in &models {
        for retired in [
            "claude-1",
            "claude-2",
            "claude-3",
            "claude-instant",
            "claude-opus-4-1",
            "claude-opus-4-2",
            "claude-opus-4-5",
            "claude-sonnet-4-2",
            "claude-sonnet-4-5",
        ] {
            assert!(
                !model.id.starts_with(retired),
                "retired model {} is still offered",
                model.id
            );
        }
    }
    assert!(
        cap.requests.lock().expect("requests").is_empty(),
        "no credential means no request"
    );
}

// Brief-named row for gh #732: the provider offers current models only.
#[test]
fn the_anthropic_provider_offers_only_current_models() {
    the_fallback_table_lists_no_retired_model();
}

// Verifies: gh #732 §5 - a retired model named explicitly fails with the
// `/model` hint, is invalid and non-retryable, and does not retry.
#[test]
fn a_retired_model_fails_with_a_hint_and_no_retry() {
    let cap = Double {
        status: 404,
        body: r#"{"type":"error","error":{"type":"not_found_error","message":"model: claude-3-5-sonnet"}}"#
            .to_string(),
        ..Double::default()
    };
    cap.credentials_set("api_key", "sk-ant-test").expect("seed");
    let request = lca_protocol::CompletionRequest {
        messages: vec![lca_protocol::ChatMessage::text(
            lca_protocol::MessageRole::User,
            "hi",
        )],
        tools: Vec::new(),
        model: "claude-3-5-sonnet".to_string(),
        stable_prefix: 0,
        extras: Default::default(),
    };
    let failure: StreamFailure = anthropic::run_provider_stream(&cap, &request, &mut |_| true)
        .expect_err("a retired model is refused");
    assert!(
        failure
            .message
            .starts_with("this model isn't available on this endpoint"),
        "the copy points at /model: {}",
        failure.message
    );
    assert!(
        failure.message.contains("run /model to pick another")
            && failure.message.contains("model: claude-3-5-sonnet"),
        "the provider's own detail survives: {}",
        failure.message
    );
    assert_eq!(failure.class, "invalid");
    assert!(!failure.retryable);
    assert_eq!(
        cap.requests.lock().expect("requests").len(),
        1,
        "a 404 is not retried"
    );
}

// Verifies: gh #732 - every model the fallback offers has a price in the stub
// catalog, and a current model prices a turn.
#[test]
fn every_offered_model_has_a_price_in_the_stub() {
    let path = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("crates/lca-registry/resources/models_stub.json");
    let stub: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&path).expect("stub readable"))
            .expect("stub JSON");
    let prices = &stub["anthropic"]["models"];
    let cap = table_double();
    for model in anthropic::list_models(&cap) {
        let row = prices
            .get(&model.id)
            .unwrap_or_else(|| panic!("{} has a price row in models_stub.json", model.id));
        assert!(
            row.pointer("/cost/input")
                .and_then(|v| v.as_f64())
                .unwrap_or(0.0)
                > 0.0,
            "{} has an input price: {row}",
            model.id
        );
        assert!(
            row.pointer("/cost/output")
                .and_then(|v| v.as_f64())
                .unwrap_or(0.0)
                > 0.0,
            "{} has an output price: {row}",
            model.id
        );
    }
    let usage = lca_protocol::Usage {
        input: 1_000_000,
        output: 1_000_000,
        ..Default::default()
    };
    let cost = lca_core::pricing::table_cost("anthropic", "claude-opus-5-6", &usage)
        .expect("the current model has catalog rates");
    assert!(cost > 0.0, "a current model's turn shows a cost: {cost}");
}
