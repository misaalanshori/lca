//! The Anthropic catalog + dispatch surface (gh #183, gh #732): the current
//! table, the live `/v1/models` list and its cache, and the manifest/grants
//! agreement.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code: a panic here is a failed assertion.
mod common;

use std::sync::Arc;

use common::{mock_server, sandbox};
use lca_protocol::ModelInfo;

const TABLE_IDS: [&str; 15] = [
    "claude-opus-5-6",
    "claude-sonnet-5-6",
    "claude-haiku-5-5",
    "claude-fable-5-2",
    "claude-fable-5-1",
    "claude-fable-5",
    "claude-opus-5-5",
    "claude-opus-5",
    "claude-opus-4-8",
    "claude-opus-4-7",
    "claude-opus-4-6",
    "claude-sonnet-5-5",
    "claude-sonnet-5",
    "claude-sonnet-4-6",
    "claude-haiku-4-5-20251001",
];

fn live_cap(mock: &common::Mock, name: &str) -> Arc<lca_tools::Capabilities> {
    let cap = sandbox("anthropic", name, mock, anthropic::manifest_grants());
    cap.credentials_set("access", "live-access").expect("seed");
    cap.credentials_set("refresh", "live-refresh")
        .expect("seed");
    cap.credentials_set("expires", &format!("{}", u64::MAX - 60))
        .expect("seed");
    cap
}

fn credential(cap: &Arc<lca_tools::Capabilities>, key: &str) -> Option<String> {
    lca_protocol::ProviderCap::credentials_get(cap.as_ref(), key)
}

fn find<'a>(models: &'a [ModelInfo], id: &str) -> &'a ModelInfo {
    models
        .iter()
        .find(|model| model.id == id)
        .unwrap_or_else(|| panic!("{id} is listed: {models:?}"))
}

// Verifies: gh #732 - with no credential the static table is current (no
// retired model), the first row is Opus 5.6, and no request is sent.
#[test]
fn the_model_table_is_grounded() {
    let mock = mock_server();
    let cap = sandbox("anthropic", "models", &mock, anthropic::manifest_grants());
    let models = anthropic::list_models(cap.as_ref());
    let ids: Vec<&str> = models.iter().map(|model| model.id.as_str()).collect();
    assert_eq!(ids, TABLE_IDS.to_vec());
    assert_eq!(ids[0], "claude-opus-5-6");
    for model in &models {
        assert!(model.context_window > 0, "{} has a window", model.id);
        assert!(model.max_tokens > 0, "{} has a ceiling", model.id);
        let adaptive = model.id != "claude-haiku-4-5-20251001";
        if adaptive {
            let levels = model
                .extras
                .get(lca_protocol::THINKING_LEVELS_EXTRA)
                .unwrap_or_else(|| panic!("{} advertises thinking levels", model.id));
            assert!(
                levels.contains("low") && levels.contains("high"),
                "{levels}"
            );
            let can_turn_off = matches!(
                model.id.as_str(),
                "claude-haiku-5-5"
                    | "claude-opus-5"
                    | "claude-opus-4-8"
                    | "claude-opus-4-7"
                    | "claude-opus-4-6"
                    | "claude-sonnet-5"
                    | "claude-sonnet-4-6"
            );
            assert_eq!(
                levels.split(',').next() == Some("off"),
                can_turn_off,
                "only models that can turn off advertise off first: {}",
                model.id
            );
        } else {
            assert!(
                !model
                    .extras
                    .contains_key(lca_protocol::THINKING_LEVELS_EXTRA),
                "budget models stay without thinking_levels"
            );
        }
    }
    assert_eq!(
        find(&models, "claude-haiku-4-5-20251001").max_tokens,
        64_000
    );
    assert_eq!(find(&models, "claude-opus-5-6").context_window, 1_000_000);
    assert!(
        mock.requests_of("/v1/models").is_empty(),
        "no credential means no model-list request"
    );
}

// Verifies: gh #732 - a signed-in account's list comes from `GET /v1/models`,
// keeps the API's order except moving the first `line: "opus"` to the front,
// drops retired rows, and a second call within a day sends no request.
#[test]
fn the_model_list_comes_from_the_api_and_is_cached() {
    let mock = mock_server();
    let payload = serde_json::json!({
        "data": [
            {"id": "claude-retired-1", "display_name": "Old", "lifecycle": "retired"},
            {
                "id": "claude-sonnet-5-6",
                "display_name": "Claude Sonnet 5.6 Live",
                "max_input_tokens": 900000,
                "max_tokens": 64000,
                "capabilities": {
                    "thinking": {"types": {"adaptive": {"supported": true}, "disabled": {"supported": false}}},
                    "effort": {
                        "low": {"supported": true},
                        "medium": {"supported": true},
                        "high": {"supported": true},
                        "xhigh": {"supported": false},
                        "max": {"supported": false}
                    }
                }
            },
            {
                "id": "claude-opus-5-6",
                "display_name": "Claude Opus 5.6",
                "line": "opus"
            }
        ]
    })
    .to_string();
    mock.fail_once("/v1/models", 200, Some(&payload));
    let cap = live_cap(&mock, "live-list");

    let first = anthropic::list_models(cap.as_ref());
    let ids: Vec<&str> = first.iter().map(|model| model.id.as_str()).collect();
    assert_eq!(
        ids,
        vec!["claude-opus-5-6", "claude-sonnet-5-6"],
        "retired row dropped and the opus row moved to the front"
    );
    let sonnet = find(&first, "claude-sonnet-5-6");
    assert_eq!(sonnet.name, "Claude Sonnet 5.6 Live");
    assert_eq!(sonnet.context_window, 900_000);
    assert_eq!(sonnet.max_tokens, 64_000);
    assert_eq!(
        sonnet
            .extras
            .get(lca_protocol::THINKING_LEVELS_EXTRA)
            .map(String::as_str),
        Some("low,medium,high"),
        "effort comes from capabilities.effort"
    );
    // Missing fields on a known row fall back to the table.
    let opus = find(&first, "claude-opus-5-6");
    assert_eq!(opus.context_window, 1_000_000);
    assert_eq!(opus.max_tokens, 128_000);
    assert_eq!(
        opus.extras
            .get(lca_protocol::THINKING_LEVELS_EXTRA)
            .map(String::as_str),
        Some("low,medium,high,xhigh,max")
    );

    let requests = mock.requests_of("/v1/models");
    assert_eq!(requests.len(), 1, "one list request: {requests:?}");
    assert!(
        requests[0].contains("/v1/models?limit=1000")
            || requests[0].contains("/v1/models%3Flimit%3D1000"),
        "the list asks for one page: {}",
        requests[0]
    );
    assert!(!requests[0].contains("prompt-caching-2024-07-31"));
    assert!(!requests[0].contains("thinking-2025-02-19"));

    let second = anthropic::list_models(cap.as_ref());
    assert_eq!(
        second
            .iter()
            .map(|model| model.id.as_str())
            .collect::<Vec<_>>(),
        ids
    );
    assert_eq!(
        mock.requests_of("/v1/models").len(),
        1,
        "a second call within a day sends no list request"
    );
}

// Verifies: gh #732 - a failed list keeps the old same-base list, and stores
// it with a ten-minute backoff so the next start does not immediately retry.
#[test]
fn a_failed_list_keeps_the_old_one_and_waits_ten_minutes() {
    let mock = mock_server();
    let first_payload = serde_json::json!({"data": [{
        "id": "claude-live-one",
        "display_name": "Live One",
        "max_input_tokens": 100000,
        "max_tokens": 10000
    }]})
    .to_string();
    mock.fail_once("/v1/models", 200, Some(&first_payload));
    let cap = live_cap(&mock, "failed-list");
    let first = anthropic::list_models(cap.as_ref());
    assert_eq!(first[0].id, "claude-live-one");

    // Age the cached entry past its day so the next call fetches.
    let stored = credential(&cap, "model_list").expect("stored list");
    let mut aged: serde_json::Value = serde_json::from_str(&stored).expect("json");
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    aged["at"] = serde_json::json!(now.saturating_sub(86_401));
    cap.credentials_set("model_list", &aged.to_string())
        .expect("age");
    mock.fail_once("/v1/models", 500, Some(r#"{"error":{"message":"down"}}"#));

    let kept = anthropic::list_models(cap.as_ref());
    assert_eq!(
        kept.iter()
            .map(|model| model.id.as_str())
            .collect::<Vec<_>>(),
        vec!["claude-live-one"],
        "the old list survives a failed fetch"
    );
    assert_eq!(
        mock.requests_of("/v1/models").len(),
        2,
        "the retry ran once"
    );
    let stored: serde_json::Value =
        serde_json::from_str(&credential(&cap, "model_list").expect("stored")).expect("json");
    let at = stored["at"].as_u64().expect("at");
    assert!(
        now.saturating_sub(at) >= 85_000,
        "the backoff makes the next try wait ten minutes: age {}",
        now.saturating_sub(at)
    );
    // The next call is inside the backoff window: no request, same answer.
    let again = anthropic::list_models(cap.as_ref());
    assert_eq!(again[0].id, "claude-live-one");
    assert_eq!(
        mock.requests_of("/v1/models").len(),
        2,
        "no immediate retry inside the ten-minute backoff"
    );
}

// Verifies: gh #732 - signing out forgets the account's cached list.
#[test]
fn signing_out_forgets_the_list() {
    let mock = mock_server();
    let cap = live_cap(&mock, "logout-list");
    cap.credentials_set("model_list", r#"{"at":1,"base":"x","models":[]}"#)
        .expect("seed");
    let outcome = anthropic::run_logout(cap.as_ref());
    assert_eq!(outcome, lca_protocol::IdentityOutcome::Ok);
    assert!(
        credential(&cap, "model_list").is_none(),
        "logout clears model_list"
    );
}

// Verifies: gh #732 - a stored list from another base is not used; the new
// address is asked and its answer cached.
#[test]
fn a_list_of_another_address_is_not_used() {
    let mock = mock_server();
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let other = serde_json::json!({
        "at": now,
        "base": "https://other.example",
        "models": [{
            "id": "claude-other-address",
            "name": "Other",
            "context": 1,
            "output": 1,
            "adaptive": true,
            "can_turn_off": false,
            "levels": ["low"]
        }]
    })
    .to_string();
    let payload = serde_json::json!({"data": [{
        "id": "claude-fetched-here",
        "display_name": "Fetched Here",
        "max_input_tokens": 200000,
        "max_tokens": 20000
    }]})
    .to_string();
    mock.fail_once("/v1/models", 200, Some(&payload));
    let cap = live_cap(&mock, "other-base");
    cap.credentials_set("model_list", &other).expect("seed");
    let listed = anthropic::list_models(cap.as_ref());
    assert_eq!(
        listed
            .iter()
            .map(|model| model.id.as_str())
            .collect::<Vec<_>>(),
        vec!["claude-fetched-here"],
        "the other address's list is not used"
    );
    assert_eq!(mock.requests_of("/v1/models").len(), 1);
}

// Verifies: gh #183 - the manifest file and the native grants agree:
// the hosts, the loopback path, and the namespace say the same thing
// both ways.
#[test]
fn manifest_toml_and_native_grants_agree() {
    let manifest: toml::Value = anthropic::MANIFEST.parse().expect("MANIFEST parses");
    let hosts = manifest["capabilities"]["net"]["hosts"]
        .as_array()
        .expect("hosts list");
    let names: Vec<&str> = hosts.iter().filter_map(|v| v.as_str()).collect();
    assert_eq!(
        names,
        vec!["api.anthropic.com", "claude.ai", "platform.claude.com"]
    );
    assert_eq!(
        manifest["capabilities"]["oauth"]["redirect_path"].as_str(),
        Some("/callback")
    );
    assert_eq!(
        manifest["capabilities"]["credentials"]["namespace"].as_str(),
        Some("anthropic")
    );
    assert_eq!(manifest["worlds"].as_array().map(Vec::len), Some(1));
    let grants = anthropic::manifest_grants();
    for host in ["api.anthropic.com", "claude.ai", "platform.claude.com"] {
        assert!(
            grants.net.iter().any(|p| p.matches(host, 443)),
            "{host} granted"
        );
    }
    assert!(grants.oauth.is_some(), "the loopback flow is granted");
    assert!(grants.credentials, "the namespace is granted");
}

// Verifies: gh #183 - `/login anthropic` offers all three choices: the
// key, the browser subscription, and the copy-code subscription.
#[test]
fn login_offers_the_key_and_both_subscription_methods() {
    let options = anthropic::login_options();
    let ids: Vec<&str> = options.iter().map(|option| option.id.as_str()).collect();
    assert_eq!(
        ids,
        vec![
            anthropic::CHOICE_API_KEY,
            anthropic::CHOICE_SUBSCRIPTION,
            anthropic::CHOICE_COPY_CODE,
        ]
    );
    assert!(
        options
            .iter()
            .find(|option| option.id == anthropic::CHOICE_API_KEY)
            .is_some_and(|option| option.fields == vec!["api-key".to_string()]),
        "the key asks for its secret"
    );
}

// Verifies: gh #732 - a revoked login leaves neither the credential nor a
// model list behind.
#[test]
fn a_revoked_login_leaves_no_model_list_behind() {
    let mock = mock_server();
    let cap = live_cap(&mock, "revoked-list");
    cap.credentials_set("expires", "0").expect("expired");
    mock.fail_once("/token", 400, Some(r#"{"error":"invalid_grant"}"#));
    let _ = anthropic::list_models(cap.as_ref());
    assert!(credential(&cap, "session").is_none() && credential(&cap, "access").is_none());
    assert!(credential(&cap, "model_list").is_none());
}

// Verifies: gh #732 - a refused refresh also forgets a previously cached
// model list, not only the credential record.
#[test]
fn a_revoked_login_forgets_a_previously_cached_model_list() {
    let mock = mock_server();
    let cap = live_cap(&mock, "revoked-list-cached");
    cap.credentials_set(
        "model_list",
        r#"{"at":1,"base":"https://api.anthropic.com","models":[]}"#,
    )
    .expect("seed list");
    cap.credentials_set("expires", "0").expect("expired");
    mock.fail_once("/token", 400, Some(r#"{"error":"invalid_grant"}"#));
    let _ = anthropic::list_models(cap.as_ref());
    assert!(credential(&cap, "model_list").is_none());
}
