//! Gh #742: a rejected key after the host was approved is reported, not dropped.
//!
//! Verifies: gh #742 - the first sign-in before approval leaves the key
//! stored, the second after the host grant gets a 401 from model discovery,
//! returns the endpoint's message, removes the refused key, and a retry asks
//! for the secret again with the key hidden in the reason.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code.

use std::collections::BTreeMap;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};

use lca_cli::login::{LoginFlow, Step};
use lca_protocol::{CapabilityError, LoginAnswer, LoginOption, ProviderCap};
use lca_ui::LoginNext;
use openai_compatible::login_submit;

const PRESETS: &[u8] =
    include_bytes!("../../extensions/openai-compatible/resources/provider-presets.toml");
const KEY: &str = "sk-test-12345";
const BASE_URL: &str = "https://llm.example.com/v1";

struct FakeCap {
    approved: AtomicBool,
    sent: Mutex<bool>,
    creds: Mutex<BTreeMap<String, String>>,
    body: Vec<u8>,
}

impl Default for FakeCap {
    fn default() -> Self {
        FakeCap {
            approved: AtomicBool::new(false),
            sent: Mutex::new(false),
            creds: Mutex::new(BTreeMap::new()),
            body: br#"{"error":{"message":"bad key sk-test-12345"}}"#.to_vec(),
        }
    }
}

impl ProviderCap for FakeCap {
    fn net_request(
        &self,
        _method: &str,
        _url: &str,
        _headers: &[(&str, &str)],
        _body: Option<&[u8]>,
    ) -> Result<u32, CapabilityError> {
        if self.approved.load(Ordering::SeqCst) {
            Ok(1)
        } else {
            Err(CapabilityError::Permission(
                "the endpoint host is not granted yet".into(),
            ))
        }
    }
    fn net_response_status(&self, _handle: u32) -> Result<u16, CapabilityError> {
        Ok(401)
    }
    fn net_read_body(&self, _handle: u32, _max: usize) -> Result<Option<Vec<u8>>, CapabilityError> {
        let mut sent = self.sent.lock().expect("sent");
        if *sent {
            Ok(None)
        } else {
            *sent = true;
            Ok(Some(self.body.clone()))
        }
    }
    fn net_close_response(&self, _handle: u32) -> Result<(), CapabilityError> {
        Ok(())
    }
    fn credentials_get(&self, key: &str) -> Option<String> {
        self.creds.lock().expect("creds").get(key).cloned()
    }
    fn credentials_set(&self, key: &str, value: &str) -> Result<(), CapabilityError> {
        self.creds
            .lock()
            .expect("creds")
            .insert(key.to_string(), value.to_string());
        Ok(())
    }
    fn credentials_delete(&self, key: &str) -> Result<(), CapabilityError> {
        self.creds.lock().expect("creds").remove(key);
        Ok(())
    }
    fn resource_read(&self, path: &str) -> Result<Vec<u8>, CapabilityError> {
        if path == "provider-presets.toml" {
            Ok(PRESETS.to_vec())
        } else {
            Err(CapabilityError::NotFound(path.to_string()))
        }
    }
}

// Verifies: gh #742 - the rejected key after approval is reported in plain
// language, is not left in the credential store, and a retry asks for the
// secret alone with it hidden in the reason.
#[test]
fn a_rejected_key_after_the_host_was_approved_is_reported() {
    let cap = FakeCap::default();
    let values: BTreeMap<String, String> = [
        ("base-url".to_string(), BASE_URL.to_string()),
        ("api-key".to_string(), KEY.to_string()),
        ("model".to_string(), "old-model".to_string()),
    ]
    .into_iter()
    .collect();
    let answer = LoginAnswer {
        choice: "custom".to_string(),
        values: values.clone(),
    };

    // First try, before the host approval: discovery cannot reach the host, so
    // sign-in succeeds with the key stored unchecked.
    let first = login_submit(&cap, &answer).expect("first attempt succeeds");
    assert!(
        first
            .iter()
            .any(|(key, value)| key == "base_url" && value == BASE_URL),
        "{first:?}"
    );
    assert_eq!(
        cap.credentials_get("api_key").as_deref(),
        Some(KEY),
        "the first try stored the key before the host approval"
    );

    // After the approval, the endpoint answers 401 with its own message.
    cap.approved.store(true, Ordering::SeqCst);
    *cap.sent.lock().expect("sent") = false;
    let err = login_submit(&cap, &answer).expect_err("401 refuses the sign-in");
    assert!(
        err.contains("bad key"),
        "the endpoint's message is carried: {err}"
    );
    assert!(
        err.contains(BASE_URL) && err.contains("refused the key"),
        "{err}"
    );
    assert!(
        cap.credentials_get("api_key").is_none(),
        "the refused key was removed from the credential store"
    );

    // The retry keeps the base URL and model, hides the key in the reason, and
    // asks only for the new secret.
    let mut flow = LoginFlow::new();
    let custom = LoginOption {
        id: "custom".to_string(),
        name: "Custom endpoint…".to_string(),
        kind: "custom".to_string(),
        host: String::new(),
        fields: vec![
            "base-url".to_string(),
            "api-key".to_string(),
            "model".to_string(),
        ],
        extras: Default::default(),
    };
    let _ = flow.offer(vec![("openai-compatible".to_string(), custom)]);
    let next = flow.retry(
        "openai-compatible",
        "custom",
        values,
        &format!("could not sign in: {err}"),
    );
    let LoginNext::AskAgain {
        why,
        provider,
        label,
        masked,
    } = next
    else {
        panic!("retry asks again, got {next:?}");
    };
    assert_eq!(provider, "openai-compatible");
    assert!(masked);
    assert!(label.contains("API key"), "{label}");
    assert!(why.contains("<hidden>"), "{why}");
    assert!(
        !why.contains(KEY),
        "the key is not shown in the reason: {why}"
    );

    let Step::Submit {
        values: resubmitted,
        ..
    } = flow.push("openai-compatible", "sk-new-key")
    else {
        panic!("the one masked field submits");
    };
    assert_eq!(
        resubmitted.get("base-url").map(String::as_str),
        Some(BASE_URL),
        "the old base URL is kept"
    );
    assert_eq!(
        resubmitted.get("model").map(String::as_str),
        Some("old-model"),
        "the old model is kept"
    );
    assert_eq!(
        resubmitted.get("api-key").map(String::as_str),
        Some("sk-new-key"),
        "the new key is submitted"
    );
}
