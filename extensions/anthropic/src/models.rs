//! The Anthropic model catalog (gh #732): the current fallback table, the
//! account's live `GET /v1/models` list, and the credential-namespace cache.
//!
//! One source of truth for "which models exist, their limits, and how they
//! think": the live list wins whenever a sign-in lets us read it, one page per
//! day; otherwise the table below (checked against Anthropic's deprecation page
//! on 2026-12-25) answers. Prices stay in the host's bundled catalog
//! (`lca_registry::models`) and the user's `catalogs/models.json`.

use lca_protocol::{ModelInfo, ProviderCap, ResponseGuard};
use serde::{Deserialize, Serialize};

/// Credential-namespace key holding the cached live list.
const MODEL_LIST_KEY: &str = "model_list";
/// How long a fetched list is trusted (seconds).
const MODEL_LIST_TTL_SECS: u64 = 86_400;
/// After a failed fetch, retry only after this much of the TTL has passed.
const MODEL_LIST_RETRY_SECS: u64 = 600;
/// Largest response body read for the live list.
const MAX_MODEL_LIST_BYTES: usize = 2 * 1024 * 1024;
/// The effort levels always offered, highest last.
const BASE_LEVELS: [&str; 4] = ["low", "medium", "high", "max"];

/// One model's limits and thinking shape (gh #732).
#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct Model {
    /// Provider model id.
    pub id: String,
    /// Display name for `/model`.
    pub name: String,
    /// Context window in tokens.
    pub context: u32,
    /// Maximum output tokens.
    pub output: u32,
    /// Takes `thinking.type: "adaptive"`; else a token budget.
    pub adaptive: bool,
    /// Takes `thinking.type: "disabled"`.
    pub can_turn_off: bool,
    /// Effort levels it takes, lowest first.
    pub levels: Vec<String>,
}

/// On-disk shape of the cached live list.
#[derive(Clone, Serialize, Deserialize)]
struct StoredList {
    at: u64,
    base: String,
    models: Vec<Model>,
}

fn levels_with_xhigh() -> Vec<String> {
    vec![
        "low".to_string(),
        "medium".to_string(),
        "high".to_string(),
        "xhigh".to_string(),
        "max".to_string(),
    ]
}

fn levels_without_xhigh() -> Vec<String> {
    BASE_LEVELS
        .iter()
        .map(|level| (*level).to_string())
        .collect()
}

fn row(
    id: &str,
    name: &str,
    context: u32,
    output: u32,
    adaptive: bool,
    can_turn_off: bool,
    xhigh: bool,
) -> Model {
    let levels = if adaptive && xhigh {
        levels_with_xhigh()
    } else {
        levels_without_xhigh()
    };
    Model {
        id: id.to_string(),
        name: name.to_string(),
        context,
        output,
        adaptive,
        can_turn_off,
        levels,
    }
}

/// The current built-in table. Nothing retired is listed; `claude-opus-4-5`
/// (retiring 2027-01-22), the dated Opus 4.5 id, and the approval-only Mythos
/// models are left out on purpose.
fn table() -> Vec<Model> {
    vec![
        row(
            "claude-opus-5-6",
            "Claude Opus 5.6",
            1_000_000,
            128_000,
            true,
            false,
            true,
        ),
        row(
            "claude-sonnet-5-6",
            "Claude Sonnet 5.6",
            1_000_000,
            128_000,
            true,
            false,
            true,
        ),
        row(
            "claude-haiku-5-5",
            "Claude Haiku 5.5",
            1_000_000,
            128_000,
            true,
            true,
            true,
        ),
        row(
            "claude-fable-5-2",
            "Claude Fable 5.2",
            1_000_000,
            128_000,
            true,
            false,
            true,
        ),
        row(
            "claude-fable-5-1",
            "Claude Fable 5.1",
            1_000_000,
            128_000,
            true,
            false,
            true,
        ),
        row(
            "claude-fable-5",
            "Claude Fable 5",
            1_000_000,
            128_000,
            true,
            false,
            true,
        ),
        row(
            "claude-opus-5-5",
            "Claude Opus 5.5",
            1_000_000,
            128_000,
            true,
            false,
            true,
        ),
        row(
            "claude-opus-5",
            "Claude Opus 5",
            1_000_000,
            128_000,
            true,
            true,
            true,
        ),
        row(
            "claude-opus-4-8",
            "Claude Opus 4.8",
            1_000_000,
            128_000,
            true,
            true,
            true,
        ),
        row(
            "claude-opus-4-7",
            "Claude Opus 4.7",
            1_000_000,
            128_000,
            true,
            true,
            true,
        ),
        row(
            "claude-opus-4-6",
            "Claude Opus 4.6",
            1_000_000,
            128_000,
            true,
            true,
            false,
        ),
        row(
            "claude-sonnet-5-5",
            "Claude Sonnet 5.5",
            1_000_000,
            128_000,
            true,
            false,
            true,
        ),
        row(
            "claude-sonnet-5",
            "Claude Sonnet 5",
            1_000_000,
            128_000,
            true,
            true,
            true,
        ),
        row(
            "claude-sonnet-4-6",
            "Claude Sonnet 4.6",
            1_000_000,
            128_000,
            true,
            true,
            false,
        ),
        row(
            "claude-haiku-4-5-20251001",
            "Claude Haiku 4.5",
            200_000,
            64_000,
            false,
            true,
            false,
        ),
    ]
}

/// The rule for a model id that neither the live list nor the table lists.
fn unknown_model(id: &str) -> Model {
    let budget = id.contains("-4-5");
    Model {
        id: id.to_string(),
        name: id.to_string(),
        context: 0,
        output: 64_000,
        adaptive: !budget,
        can_turn_off: budget,
        levels: if budget {
            levels_without_xhigh()
        } else {
            levels_with_xhigh()
        },
    }
}

/// The inference base: stored `api_base`, else `ANTHROPIC_BASE_URL` on native,
/// else Anthropic's default. Shared by message requests and the live list.
pub(crate) fn inference_base(cap: &dyn ProviderCap) -> String {
    let base = crate::endpoint(cap, "api_base", crate::API_BASE_DEFAULT);
    #[cfg(not(target_arch = "wasm32"))]
    let base = std::env::var("ANTHROPIC_BASE_URL")
        .map(|value| {
            if value.trim().is_empty() {
                base.clone()
            } else {
                value
            }
        })
        .unwrap_or(base);
    base
}

/// Whether the provider has any credential at all (without refreshing a token
/// or making a request).
fn has_credential(cap: &dyn ProviderCap) -> bool {
    if lca_subscription::Credentials::load(cap).is_some() {
        return true;
    }
    #[cfg(not(target_arch = "wasm32"))]
    if std::env::var("ANTHROPIC_API_KEY")
        .ok()
        .is_some_and(|key| !key.trim().is_empty())
    {
        return true;
    }
    !crate::stored(cap, "api_key").trim().is_empty()
}

fn load_stored(cap: &dyn ProviderCap) -> Option<StoredList> {
    let text = cap.credentials_get(MODEL_LIST_KEY)?;
    serde_json::from_str(&text).ok()
}

fn save_stored(cap: &dyn ProviderCap, stored: &StoredList) {
    if let Ok(text) = serde_json::to_string(stored) {
        let _ = cap.credentials_set(MODEL_LIST_KEY, &text);
    }
}

/// Forget the live list after a sign-in or sign-out.
pub(crate) fn forget_stored(cap: &dyn ProviderCap) {
    let _ = cap.credentials_delete(MODEL_LIST_KEY);
}

/// Find `id`, also matching an undated id to the API/table entry that adds
/// `-<8 digits>`.
fn find<'a>(models: &'a [Model], id: &str) -> Option<&'a Model> {
    if let Some(model) = models.iter().find(|model| model.id == id) {
        return Some(model);
    }
    let prefix = format!("{id}-");
    models.iter().find(|model| {
        model.id.strip_prefix(&prefix).is_some_and(|suffix| {
            suffix.len() == 8 && suffix.bytes().all(|byte| byte.is_ascii_digit())
        })
    })
}

/// The model the provider knows for `id`: the stored list at any age, then the
/// table, then the unknown-id rule. Never makes a request (gh #732).
pub(crate) fn model(cap: &dyn ProviderCap, id: &str) -> Model {
    if let Some(stored) = load_stored(cap)
        && let Some(found) = find(&stored.models, id)
    {
        return found.clone();
    }
    let table = table();
    if let Some(found) = find(&table, id) {
        return found.clone();
    }
    unknown_model(id)
}

fn to_info(model: &Model) -> ModelInfo {
    let mut extras = std::collections::BTreeMap::new();
    if model.adaptive {
        let mut levels = model.levels.clone();
        if model.can_turn_off {
            levels.insert(0, "off".to_string());
        }
        extras.insert(
            lca_protocol::THINKING_LEVELS_EXTRA.to_string(),
            levels.join(","),
        );
    }
    ModelInfo {
        id: model.id.clone(),
        name: model.name.clone(),
        context_window: model.context,
        max_tokens: model.output,
        extras,
    }
}

fn table_models() -> Vec<Model> {
    table()
}

/// The name to show for one API entry.
fn entry_name(entry: &serde_json::Value, id: &str) -> String {
    entry
        .get("display_name")
        .and_then(serde_json::Value::as_str)
        .filter(|name| !name.trim().is_empty())
        .unwrap_or(id)
        .to_string()
}

fn entry_u32(entry: &serde_json::Value, key: &str) -> Option<u32> {
    entry
        .get(key)
        .and_then(serde_json::Value::as_u64)
        .and_then(|value| u32::try_from(value).ok())
}

/// Map one API `data` entry to a model, filling missing facts from `fallback`.
fn parse_entry(entry: &serde_json::Value, fallback: &Model) -> Option<Model> {
    if entry.get("lifecycle").and_then(serde_json::Value::as_str) == Some("retired") {
        return None;
    }
    let id = entry
        .get("id")
        .and_then(serde_json::Value::as_str)
        .filter(|id| !id.is_empty())?;
    let capabilities = entry.get("capabilities");
    let thinking = capabilities.and_then(|caps| caps.get("thinking"));
    let supported = |path: &[&str]| -> Option<bool> {
        let mut value = thinking?;
        for key in path {
            value = value.get(key)?;
        }
        value.as_bool()
    };
    let adaptive = supported(&["types", "adaptive", "supported"]).unwrap_or(fallback.adaptive);
    let can_turn_off =
        supported(&["types", "disabled", "supported"]).unwrap_or(fallback.can_turn_off);
    let levels = capabilities
        .and_then(|caps| caps.get("effort"))
        .and_then(serde_json::Value::as_object)
        .map(|effort| {
            ["low", "medium", "high", "xhigh", "max"]
                .iter()
                .filter(|level| {
                    effort
                        .get(**level)
                        .and_then(|value| value.get("supported"))
                        .and_then(serde_json::Value::as_bool)
                        .unwrap_or(false)
                })
                .map(|level| (*level).to_string())
                .collect::<Vec<_>>()
        })
        .unwrap_or_else(|| fallback.levels.clone());
    Some(Model {
        id: id.to_string(),
        name: entry_name(entry, id),
        context: entry_u32(entry, "max_input_tokens").unwrap_or(fallback.context),
        output: entry_u32(entry, "max_tokens").unwrap_or(fallback.output),
        adaptive,
        can_turn_off,
        levels,
    })
}

fn parse_live(body: &[u8]) -> Result<Vec<Model>, String> {
    let json: serde_json::Value =
        serde_json::from_slice(body).map_err(|err| format!("bad model list JSON: {err}"))?;
    let data = json
        .get("data")
        .and_then(serde_json::Value::as_array)
        .ok_or_else(|| "the model list carried no data array".to_string())?;
    let table = table();
    let mut models = Vec::new();
    let mut moved_opus = false;
    for entry in data {
        let Some(id) = entry.get("id").and_then(serde_json::Value::as_str) else {
            continue;
        };
        let fallback = find(&table, id)
            .cloned()
            .unwrap_or_else(|| unknown_model(id));
        let Some(model) = parse_entry(entry, &fallback) else {
            continue;
        };
        let is_opus =
            !moved_opus && entry.get("line").and_then(serde_json::Value::as_str) == Some("opus");
        if is_opus {
            moved_opus = true;
            models.insert(0, model);
        } else {
            models.push(model);
        }
    }
    Ok(models)
}

fn fetch_models(
    cap: &dyn ProviderCap,
    base: &str,
    token: &str,
    oauth: bool,
) -> Result<Vec<Model>, String> {
    let headers = crate::headers(token, oauth, false);
    let refs: Vec<(&str, &str)> = headers
        .iter()
        .map(|(name, value)| (name.as_str(), value.as_str()))
        .collect();
    let url = format!("{}/v1/models?limit=1000", base.trim_end_matches('/'));
    let handle = cap
        .net_request("GET", &url, &refs, None)
        .map_err(|err| format!("model list request failed: {err}"))?;
    let guard = ResponseGuard::new(cap, handle);
    let handle = guard.handle();
    let result = (|| -> Result<Vec<Model>, String> {
        let status = cap
            .net_response_status(handle)
            .map_err(|err| format!("model list status failed: {err}"))?;
        if status != 200 {
            return Err(format!("model list answered HTTP {status}"));
        }
        let mut body = Vec::new();
        while let Some(chunk) = cap
            .net_read_body(handle, 64 * 1024)
            .map_err(|err| format!("model list read failed: {err}"))?
        {
            if body.len() + chunk.len() > MAX_MODEL_LIST_BYTES {
                return Err("model list was over 2 MiB".to_string());
            }
            body.extend_from_slice(&chunk);
        }
        parse_live(&body)
    })();
    guard.close();
    result
}

/// The backup after a failed fetch: the old same-base list, else the table;
/// stored with a ten-minute backoff so the next try waits.
fn fallback_after_failure(
    cap: &dyn ProviderCap,
    base: &str,
    now: u64,
    stored: Option<StoredList>,
) -> Vec<Model> {
    let chosen = stored
        .filter(|stored| stored.base == base)
        .map(|stored| stored.models)
        .unwrap_or_else(table_models);
    if has_credential(cap) {
        save_stored(
            cap,
            &StoredList {
                at: now.saturating_sub(MODEL_LIST_TTL_SECS - MODEL_LIST_RETRY_SECS),
                base: base.to_string(),
                models: chosen.clone(),
            },
        );
    }
    chosen
}

/// List the account's models: the live endpoint when a credential exists and
/// the cache is stale, otherwise the same-base cached list or the built-in
/// table. With no credential, nothing is sent.
pub fn list_models(cap: &dyn ProviderCap) -> Vec<ModelInfo> {
    if !has_credential(cap) {
        return table_models().iter().map(to_info).collect();
    }
    let base = inference_base(cap);
    let now = crate::now_epoch();
    let stored = load_stored(cap);
    if let Some(stored) = &stored
        && stored.base == base
        && now.saturating_sub(stored.at) < MODEL_LIST_TTL_SECS
    {
        return stored.models.iter().map(to_info).collect();
    }
    let (token, oauth) = match crate::access_token(cap) {
        Ok(found) => found,
        Err(_) => {
            return fallback_after_failure(cap, &base, now, stored)
                .iter()
                .map(to_info)
                .collect();
        }
    };
    match fetch_models(cap, &base, &token, oauth) {
        Ok(models) => {
            save_stored(
                cap,
                &StoredList {
                    at: now,
                    base: base.clone(),
                    models: models.clone(),
                },
            );
            models.iter().map(to_info).collect()
        }
        Err(_) => fallback_after_failure(cap, &base, now, stored)
            .iter()
            .map(to_info)
            .collect(),
    }
}
