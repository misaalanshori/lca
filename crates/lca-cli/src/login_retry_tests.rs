//! Gh #742 retry rows for `LoginFlow`, split from `login.rs` for the file ceiling.

use super::*;

fn custom_option() -> LoginOption {
    LoginOption {
        id: "custom".to_string(),
        name: "Custom endpoint…".to_string(),
        kind: "custom".to_string(),
        host: String::new(),
        fields: vec![
            "base-url".to_string(),
            "api-key".to_string(),
            "model".to_string(),
        ],
        extras: BTreeMap::new(),
    }
}

// Verifies: gh #742 - a retry keeps the base URL and model answers and asks
// only for the secret again.
#[test]
fn a_retry_keeps_every_answer_but_the_secret() {
    let mut flow = LoginFlow::new();
    let _ = flow.offer(vec![("openai-compatible".into(), custom_option())]);
    let _ = flow.pick("openai-compatible", "custom");
    let _ = flow.push("", "https://llm.example.com/v1");
    let _ = flow.push("", "sk-original-12345");
    let Step::Submit { values, .. } = flow.push("", "old-model") else {
        panic!("three fields submit");
    };
    let why = "https://llm.example.com/v1 refused the key: bad key sk-original-12345";
    let next = flow.retry("openai-compatible", "custom", values, why);
    let LoginNext::AskAgain {
        why: shown,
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
    assert!(shown.contains("<hidden>"), "{shown}");
    assert!(!shown.contains("sk-original-12345"), "{shown}");

    let Step::Submit { values, .. } = flow.push("", "sk-new-67890") else {
        panic!("the one masked field submits");
    };
    assert_eq!(
        values.get("base-url").map(String::as_str),
        Some("https://llm.example.com/v1"),
        "the old base URL survives"
    );
    assert_eq!(
        values.get("model").map(String::as_str),
        Some("old-model"),
        "the old model survives"
    );
    assert_eq!(
        values.get("api-key").map(String::as_str),
        Some("sk-new-67890"),
        "the new key is collected"
    );
}

// Verifies: gh #742 - an option with no masked field ends the flow with the
// reason instead of asking for a field that does not exist.
#[test]
fn a_retry_without_a_secret_field_ends_with_the_reason() {
    let mut flow = LoginFlow::new();
    let _ = flow.offer(vec![(
        "openai-compatible".into(),
        LoginOption {
            id: "oauth".to_string(),
            name: "OAuth".to_string(),
            kind: "oauth".to_string(),
            host: String::new(),
            fields: vec!["base-url".to_string()],
            extras: BTreeMap::new(),
        },
    )]);
    let next = flow.retry(
        "openai-compatible",
        "oauth",
        BTreeMap::new(),
        "could not sign in: refused",
    );
    let LoginNext::Message(text) = next else {
        panic!("no secret field means a message, got {next:?}");
    };
    assert_eq!(text, "could not sign in: refused");
}
