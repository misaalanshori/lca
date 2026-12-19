//! Credential provenance for `/login` picker rows (gh #398 gap 4).
//!
//! A provider extension declares its own credential state on each
//! [`LoginOption`] through the free-form `extras` map (`credential_state`,
//! `credential_env` - see [`lca_protocol::login`]). This module turns those
//! declarations plus the shared credential store into display rows:
//!
//! * a row name its own source - `✓ env: VAR`, `✓ configured`, `• not
//!   configured`, or `• stored key did not resolve`;
//! * when a provider's credential is configured under a **different** kind
//!   (an API key covering the subscription row), the row warns with
//!   `• API key configured` instead of claiming nothing is configured;
//! * rows carry a neutral auth-type label (`API key`, `subscription`, `local`,
//!   `custom`) so the picker can omit the badge when the list is uniform.
//!
//! The shared credential store's session record is the one format the host
//! reads directly (the same `session`/`api_key`/`access` shape documented in
//! `docs/providers/README.md`); provider-specific resolution stays in the
//! extension and arrives as the declared extras.

use std::collections::BTreeMap;
use std::path::Path;

use lca_protocol::{
    CREDENTIAL_CONFIGURED, CREDENTIAL_ENV, CREDENTIAL_NOT_REQUIRED, CREDENTIAL_UNRESOLVED,
    LoginOption,
};
use lca_ui::{CredentialStatus, PickerOption};

/// Internal extra written by the host fallback when another credential kind
/// covers this row.
const CREDENTIAL_COVERED_BY: &str = "credential_covered_by";

/// The display label for an option's neutral `kind`.
pub fn auth_type_label(kind: &str) -> &'static str {
    match kind {
        "api-key" | "api_key" => "API key",
        "oauth" => "subscription",
        "custom" => "custom",
        _ => "other",
    }
}

/// Normalized kind for "is another kind covering this row?" checks.
fn kind_key(kind: &str) -> &str {
    match kind {
        "api_key" => "api-key",
        other => other,
    }
}

/// One row's credential state before rendering.
#[derive(Debug, Clone, PartialEq, Eq)]
enum State {
    NotConfigured,
    Configured,
    Env(String),
    Unresolved,
    Covered(String),
    NotRequired,
}

fn declared(option: &LoginOption) -> State {
    match option.credential_state() {
        Some(CREDENTIAL_CONFIGURED) => State::Configured,
        Some(lca_protocol::CREDENTIAL_NOT_CONFIGURED) => State::NotConfigured,
        Some(CREDENTIAL_ENV) => State::Env(option.credential_env().unwrap_or("").to_string()),
        Some(CREDENTIAL_UNRESOLVED) => State::Unresolved,
        Some(CREDENTIAL_NOT_REQUIRED) => State::NotRequired,
        _ => match option.extras.get(CREDENTIAL_COVERED_BY) {
            Some(label) => State::Covered(label.clone()),
            None => State::NotConfigured,
        },
    }
}

fn set_declared(option: &mut LoginOption, state: &State) {
    match state {
        State::Configured => {
            option.extras.insert(
                lca_protocol::login::EXTRA_CREDENTIAL_STATE.to_string(),
                CREDENTIAL_CONFIGURED.to_string(),
            );
        }
        State::Env(var) => {
            option.extras.insert(
                lca_protocol::login::EXTRA_CREDENTIAL_STATE.to_string(),
                CREDENTIAL_ENV.to_string(),
            );
            option.extras.insert(
                lca_protocol::login::EXTRA_CREDENTIAL_ENV.to_string(),
                var.clone(),
            );
        }
        State::Unresolved => {
            option.extras.insert(
                lca_protocol::login::EXTRA_CREDENTIAL_STATE.to_string(),
                CREDENTIAL_UNRESOLVED.to_string(),
            );
        }
        State::NotRequired => {
            option.extras.insert(
                lca_protocol::login::EXTRA_CREDENTIAL_STATE.to_string(),
                CREDENTIAL_NOT_REQUIRED.to_string(),
            );
        }
        State::Covered(label) => {
            option
                .extras
                .insert(CREDENTIAL_COVERED_BY.to_string(), label.clone());
        }
        State::NotConfigured => {}
    }
}

/// What the shared credential file says about one provider's stored login.
#[derive(Debug, Clone, PartialEq, Eq)]
enum StoredLogin {
    None,
    Configured(&'static str),
    Unresolved,
}

fn stored_login(data: &Path, provider: &str) -> StoredLogin {
    let path = data.join("credentials").join(format!("{provider}.json"));
    let Ok(text) = std::fs::read_to_string(path) else {
        return StoredLogin::None;
    };
    if text.trim().is_empty() {
        return StoredLogin::None;
    }
    let Ok(value) = serde_json::from_str::<serde_json::Value>(&text) else {
        return StoredLogin::Unresolved;
    };
    let Some(object) = value.as_object() else {
        return StoredLogin::Unresolved;
    };
    let nonempty = |key: &str| {
        object
            .get(key)
            .and_then(serde_json::Value::as_str)
            .is_some_and(|value| !value.trim().is_empty())
    };
    if let Some(session) = object
        .get("session")
        .and_then(serde_json::Value::as_str)
        .filter(|session| !session.trim().is_empty())
    {
        let Ok(record) = serde_json::from_str::<serde_json::Value>(session) else {
            return StoredLogin::Unresolved;
        };
        if record
            .get("access")
            .and_then(serde_json::Value::as_str)
            .is_some_and(|access| !access.trim().is_empty())
        {
            let kind = if record.get("kind").and_then(serde_json::Value::as_str) == Some("api_key")
            {
                "api-key"
            } else {
                "oauth"
            };
            return StoredLogin::Configured(kind);
        }
        return StoredLogin::Unresolved;
    }
    if nonempty("api_key") {
        return StoredLogin::Configured("api-key");
    }
    if nonempty("access") || nonempty("refresh") || nonempty("github_token") {
        return StoredLogin::Configured("oauth");
    }
    StoredLogin::None
}

/// Annotate options that did not carry their own provenance (synthesized
/// identity rows and user-defined preset overrides) from the credential store.
pub fn annotate_missing(options: &mut [(String, LoginOption)], data: &Path) {
    let mut cache: BTreeMap<String, StoredLogin> = BTreeMap::new();
    for (provider, option) in options.iter_mut() {
        if option.credential_state().is_some() || option.extras.contains_key(CREDENTIAL_COVERED_BY)
        {
            continue;
        }
        if option.kind == "custom" && option.fields.is_empty() {
            set_declared(option, &State::NotRequired);
            continue;
        }
        let stored = cache
            .entry(provider.clone())
            .or_insert_with(|| stored_login(data, provider))
            .clone();
        // User preset overrides store per-profile keys under openai-compatible's
        // namespace, and the custom endpoint uses the bare default-profile slot.
        let profile_key = format!("profile.{}.api_key", option.id);
        let profile_url = format!("profile.{}.base_url", option.id);
        let state = match stored {
            StoredLogin::Unresolved => State::Unresolved,
            _ => {
                let kind = match stored {
                    StoredLogin::Configured(kind) => Some(kind),
                    _ => None,
                };
                let own_kind = kind_key(&option.kind);
                let own_stored = own_kind == "api-key"
                    && (stored_value(data, provider, &profile_key)
                        || (option.id == "custom" || option.id == "default")
                            && stored_value(data, provider, "api_key"));
                let custom_stored = option.kind == "custom"
                    && (stored_value(data, provider, &profile_url)
                        || option.id == "custom" && stored_value(data, provider, "base_url"));
                if own_stored
                    || custom_stored
                    || kind.is_some_and(|kind| kind_key(kind) == own_kind)
                {
                    State::Configured
                } else if let Some(kind) = kind.filter(|kind| kind_key(kind) != own_kind) {
                    State::Covered(auth_type_label(kind).to_string())
                } else {
                    State::NotConfigured
                }
            }
        };
        set_declared(option, &state);
    }
}

fn stored_value(data: &Path, provider: &str, key: &str) -> bool {
    let path = data.join("credentials").join(format!("{provider}.json"));
    let Ok(text) = std::fs::read_to_string(path) else {
        return false;
    };
    let Ok(value) = serde_json::from_str::<serde_json::Value>(&text) else {
        return false;
    };
    value
        .get(key)
        .and_then(serde_json::Value::as_str)
        .is_some_and(|value| !value.trim().is_empty())
}

fn to_status(state: &State) -> CredentialStatus {
    match state {
        State::NotConfigured => CredentialStatus::NotConfigured,
        State::Configured => CredentialStatus::Configured,
        State::Env(var) => CredentialStatus::Env(var.clone()),
        State::Unresolved => CredentialStatus::Unresolved,
        State::Covered(label) => CredentialStatus::CoveredBy(label.clone()),
        State::NotRequired => CredentialStatus::NotRequired,
    }
}

/// Build the picker's display rows from the gathered options (gh #398 gap 4).
///
/// Cross-type coverage is computed over each provider's rows: when one row's
/// kind is configured (stored or environment), every other-kind row of that
/// provider carries `CoveredBy(configured kind label)` as a warning instead of
/// `not configured`.
pub fn rows(options: &[(String, LoginOption)]) -> Vec<PickerOption> {
    let states: Vec<State> = options.iter().map(|(_, option)| declared(option)).collect();
    let mut configured: BTreeMap<String, BTreeMap<String, String>> = BTreeMap::new();
    for ((provider, option), state) in options.iter().zip(states.iter()) {
        if matches!(state, State::Configured | State::Env(_)) {
            configured
                .entry(provider.clone())
                .or_default()
                .entry(kind_key(&option.kind).to_string())
                .or_insert_with(|| auth_type_label(&option.kind).to_string());
        }
    }
    options
        .iter()
        .zip(states)
        .map(|((provider, option), state)| {
            let effective = if matches!(state, State::NotConfigured)
                && let Some(kinds) = configured.get(provider)
            {
                kinds
                    .iter()
                    .find(|(kind, _)| kind.as_str() != kind_key(&option.kind))
                    .map(|(_, label)| State::Covered(label.clone()))
                    .unwrap_or(State::NotConfigured)
            } else {
                state
            };
            let hint = if option.host.is_empty() {
                if option.kind == "oauth" {
                    "browser or device sign-in".to_string()
                } else {
                    "base URL + key + model".to_string()
                }
            } else {
                option.host.clone()
            };
            PickerOption {
                provider: provider.clone(),
                id: option.id.clone(),
                label: option.name.clone(),
                hint,
                auth_type: auth_type_label(&option.kind).to_string(),
                credential: to_status(&effective),
            }
        })
        .collect()
}

/// The host's single-option row for one option (kept for the login module's
/// tests; cross-type coverage needs the full option list and lives in [`rows`]).
pub fn picker_row(provider: &str, option: &LoginOption) -> PickerOption {
    rows(&[(provider.to_string(), option.clone())])
        .into_iter()
        .next()
        .unwrap_or(PickerOption {
            provider: provider.to_string(),
            id: option.id.clone(),
            label: option.name.clone(),
            hint: option.host.clone(),
            auth_type: auth_type_label(&option.kind).to_string(),
            credential: CredentialStatus::NotConfigured,
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use lca_protocol::LoginOption;
    use lca_ui::CredentialStatus;

    fn option(id: &str, kind: &str) -> LoginOption {
        LoginOption {
            id: id.to_string(),
            name: id.to_string(),
            kind: kind.to_string(),
            host: format!("{id}.example.test"),
            fields: vec!["api-key".to_string()],
            extras: Default::default(),
        }
    }

    fn scratch(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "lca-login-status-{name}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        std::fs::create_dir_all(dir.join("credentials")).expect("mkdir");
        dir
    }

    // Verifies: gh #398 acceptance 4 - declared provenance (env wins, stored is
    // configured) and cross-type coverage across a provider's rows: an API key
    // configured elsewhere makes the OAuth row warn instead of reading unset.
    #[test]
    fn login_rows_name_their_credential_source_and_cross_type_coverage() {
        let options = vec![
            (
                "anthropic".to_string(),
                option("api-key", "api-key").with_credential_env("ANTHROPIC_API_KEY"),
            ),
            ("anthropic".to_string(), option("subscription", "oauth")),
            (
                "stored".to_string(),
                option("key", "api-key").with_credential_configured(),
            ),
            ("oauth-only".to_string(), option("sub", "oauth")),
        ];
        let rows = rows(&options);
        assert_eq!(
            rows[0].credential,
            CredentialStatus::Env("ANTHROPIC_API_KEY".into())
        );
        assert_eq!(
            rows[1].credential,
            CredentialStatus::CoveredBy("API key".into()),
            "the subscription row warns that the API key covers it"
        );
        assert_eq!(rows[2].credential, CredentialStatus::Configured);
        assert_eq!(rows[3].credential, CredentialStatus::NotConfigured);
        assert_eq!(rows[0].auth_type, "API key");
        assert_eq!(rows[1].auth_type, "subscription");
    }

    // Verifies: gh #398 gap 4 - synthesized identity rows and user presets get
    // their provenance from the shared credential store: a stored session
    // record names its kind, and a user preset's profile key marks its row
    // configured without touching another preset's row.
    #[test]
    fn stored_credentials_provide_fallback_provenance_for_identity_and_override_rows() {
        let dir = scratch("fallback");
        std::fs::write(
            dir.join("credentials").join("codex.json"),
            r#"{"session":"{\"access\":\"tok\",\"kind\":\"oauth\"}"}"#,
        )
        .expect("write codex");
        std::fs::write(
            dir.join("credentials").join("openai-compatible.json"),
            r#"{"profile.my-proxy.api_key":"sk-fake","profile.my-proxy.base_url":"https://proxy.example/v1"}"#,
        )
        .expect("write preset");
        let mut options = vec![
            ("codex".to_string(), option("sign-in", "oauth")),
            (
                "openai-compatible".to_string(),
                option("my-proxy", "api-key"),
            ),
            ("openai-compatible".to_string(), option("other", "api-key")),
        ];
        annotate_missing(&mut options, &dir);
        let rendered = rows(&options);
        assert_eq!(rendered[0].credential, CredentialStatus::Configured);
        assert_eq!(rendered[1].credential, CredentialStatus::Configured);
        assert_eq!(rendered[2].credential, CredentialStatus::NotConfigured);
        let _ = std::fs::remove_dir_all(&dir);
    }

    // Verifies: gh #398 gap 4 - an API-key record in the shared store covers a
    // provider's subscription row when the extension did not declare extras
    // itself (the fallback path still warns across kinds).
    #[test]
    fn a_stored_api_key_covers_a_fallback_subscription_row() {
        let dir = scratch("cover");
        std::fs::write(
            dir.join("credentials").join("anthropic.json"),
            r#"{"session":"{\"access\":\"sk-fake\",\"kind\":\"api_key\"}"}"#,
        )
        .expect("write");
        let mut options = vec![
            ("anthropic".to_string(), option("api-key", "api-key")),
            ("anthropic".to_string(), option("subscription", "oauth")),
        ];
        annotate_missing(&mut options, &dir);
        let rendered = rows(&options);
        assert_eq!(rendered[0].credential, CredentialStatus::Configured);
        assert_eq!(
            rendered[1].credential,
            CredentialStatus::CoveredBy("API key".into())
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
