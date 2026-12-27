//! Gh #766: a service's model list replaces every name LCA had for it.
//!
//! Verifies: gh #766 - a first sign-in stores only what the service lists; a
//! new list drops the profile's retired models while other profiles stay; a
//! sign-in without an answer keeps the stored list; and only Perplexity keeps
//! preset model names (GitHub Models is gone).

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code.

use std::collections::BTreeMap;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};

use lca_protocol::{CapabilityError, LoginAnswer, ProviderCap};
use openai_compatible::login_submit;

const PRESETS: &[u8] =
    include_bytes!("../../extensions/openai-compatible/resources/provider-presets.toml");

struct FakeCap {
    network: AtomicBool,
    sent: Mutex<bool>,
    creds: Mutex<BTreeMap<String, String>>,
}

impl Default for FakeCap {
    fn default() -> Self {
        FakeCap {
            network: AtomicBool::new(false),
            sent: Mutex::new(false),
            creds: Mutex::new(BTreeMap::new()),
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
        *self.sent.lock().expect("sent") = false;
        if self.network.load(Ordering::SeqCst) {
            Ok(1)
        } else {
            Err(CapabilityError::Permission(
                "the host is not granted yet".into(),
            ))
        }
    }
    fn net_response_status(&self, _handle: u32) -> Result<u16, CapabilityError> {
        Ok(200)
    }
    fn net_read_body(&self, _handle: u32, _max: usize) -> Result<Option<Vec<u8>>, CapabilityError> {
        let mut sent = self.sent.lock().expect("sent");
        if *sent {
            return Ok(None);
        }
        *sent = true;
        Ok(Some(
            br#"{"data":[{"id":"vendor/new-model","context_length":1000000}]}"#.to_vec(),
        ))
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

fn answer() -> LoginAnswer {
    LoginAnswer {
        choice: "openrouter".to_string(),
        values: [("api-key".to_string(), "sk-test".to_string())]
            .into_iter()
            .collect(),
    }
}

fn setting<'a>(settings: &'a [(String, String)], key: &str) -> Option<&'a str> {
    settings
        .iter()
        .find(|(name, _)| name == key)
        .map(|(_, value)| value.as_str())
}

// Verifies: gh #766 - the first sign-in stores no models; after the host is
// approved the list is exactly what the service says.
#[test]
fn a_first_sign_in_stores_only_what_the_service_lists() {
    let cap = FakeCap::default();
    let first = login_submit(&cap, &answer()).expect("first sign-in succeeds");
    assert_eq!(
        setting(&first, "models"),
        None,
        "nothing was listed, so no names were invented"
    );

    cap.network.store(true, Ordering::SeqCst);
    let second = login_submit(&cap, &answer()).expect("second sign-in succeeds");
    assert_eq!(
        setting(&second, "models"),
        Some("vendor/new-model@openrouter=1000000"),
        "only the service's list"
    );
}

// Verifies: gh #766 - a new answer is the whole truth for this profile, while
// another profile's entries stay.
#[test]
fn a_new_list_drops_models_the_service_has_retired() {
    let cap = FakeCap::default();
    cap.network.store(true, Ordering::SeqCst);
    cap.credentials_set(
        "models",
        "old-one@openrouter,old-two@openrouter,other-model@groq",
    )
    .expect("seed");
    let settings = login_submit(&cap, &answer()).expect("sign-in succeeds");
    let models = setting(&settings, "models").expect("models setting");
    assert!(!models.contains("old-one"), "{models}");
    assert!(!models.contains("old-two"), "{models}");
    assert!(models.contains("other-model@groq"), "{models}");
    assert!(
        models.contains("vendor/new-model@openrouter=1000000"),
        "{models}"
    );
}

// Verifies: gh #766 - a sign-in with no answer keeps the stored list untouched.
#[test]
fn a_sign_in_without_an_answer_keeps_the_stored_list() {
    let cap = FakeCap::default();
    let stored = "old-one@openrouter,old-two@openrouter,other-model@groq";
    cap.credentials_set("models", stored).expect("seed");
    let settings = login_submit(&cap, &answer()).expect("sign-in succeeds");
    assert_eq!(setting(&settings, "models"), Some(stored));
}

// Verifies: gh #766 - every preset but Perplexity carries no names, and GitHub
// Models is not offered.
#[test]
fn only_a_service_without_a_list_has_names_in_its_preset() {
    let text = std::str::from_utf8(PRESETS).expect("utf8");
    let doc: toml::Value = toml::from_str(text).expect("presets parse");
    let presets = doc["preset"].as_array().expect("preset array");
    let mut saw_perplexity = false;
    for preset in presets {
        let id = preset["id"].as_str().expect("id");
        assert_ne!(id, "github-models", "the closed service is gone");
        let models: Vec<&str> = preset
            .get("models")
            .and_then(|value| value.as_array())
            .map(|values| values.iter().filter_map(|value| value.as_str()).collect())
            .unwrap_or_default();
        if id == "perplexity" {
            saw_perplexity = true;
            assert_eq!(models, vec!["sonar-pro", "sonar"]);
        } else {
            assert!(
                models.is_empty(),
                "preset `{id}` must carry no invented names: {models:?}"
            );
        }
    }
    assert!(saw_perplexity, "perplexity keeps its two names");
}
