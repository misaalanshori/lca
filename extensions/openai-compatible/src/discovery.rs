//! Endpoint model discovery (gh #34, gh #742).
//!
//! Split out of `lib.rs` for the file ceiling. The one distinction callers
//! need is a 401: the endpoint understood the request and refused the key, so
//! sign-in must report its message; every other failure is "no list right
//! now" and falls back to the preset.

use lca_protocol::ProviderCap;

/// Why model discovery did not return a list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DiscoveryError {
    /// The endpoint answered 401. The text is its own message.
    KeyRefused(String),
    /// Everything else: no answer, another status, an unreadable list.
    Unavailable,
}

/// Ask the endpoint for its model list, with each model's own context limit
/// when the response carries one. A 401 is [`DiscoveryError::KeyRefused`];
/// every other failure is [`DiscoveryError::Unavailable`].
pub fn try_discover_models(
    cap: &dyn ProviderCap,
    base_url: &str,
    key: Option<&str>,
) -> Result<Vec<(String, Option<u32>)>, DiscoveryError> {
    let url = format!("{}/models", base_url.trim_end_matches('/'));
    let mut headers = vec![("accept", "application/json")];
    let auth = key.map(|key| format!("Bearer {key}"));
    if let Some(auth) = &auth {
        headers.push(("authorization", auth.as_str()));
    }
    // Gh #577: the guard goes on the line after the request, so the optional reads
    // below cannot leave the handle open when model discovery bails.
    let handle = cap
        .net_request("GET", &url, &headers, None)
        .map_err(|_| DiscoveryError::Unavailable)?;
    let guard = lca_protocol::ResponseGuard::new(cap, handle);
    let status = cap.net_response_status(guard.handle()).ok();
    let mut body = Vec::new();
    // One megabyte and one hundred chunks: discovery is a convenience, and
    // a response that never ends must not pin the login flow.
    for _ in 0..100 {
        match cap.net_read_body(guard.handle(), 64 * 1024) {
            Ok(Some(chunk)) => {
                body.extend_from_slice(&chunk);
                if body.len() > 1024 * 1024 {
                    break;
                }
            }
            _ => break,
        }
    }
    guard.close();
    let Some(status) = status else {
        return Err(DiscoveryError::Unavailable);
    };
    if !matches!(status, 200..=299) {
        if status == 401 {
            let text = crate::error_message(&String::from_utf8_lossy(&body), status);
            return Err(DiscoveryError::KeyRefused(text));
        }
        return Err(DiscoveryError::Unavailable);
    }
    let json: serde_json::Value =
        serde_json::from_slice(&body).map_err(|_| DiscoveryError::Unavailable)?;
    let data = json
        .get("data")
        .and_then(|value| value.as_array())
        .ok_or(DiscoveryError::Unavailable)?;
    let mut found: Vec<(String, Option<u32>)> = data
        .iter()
        .filter_map(|entry| {
            let model = entry.get("id")?.as_str()?.to_string();
            // The one limit field an OpenAI-shaped `GET /models` actually
            // carries: OpenRouter's answer reads `context_length`
            // (`openai/gpt-4o` -> 128000, checked live 2026-10-03, and
            // matching the catalog below), which is the field pi's own
            // catalog generator reads. The endpoint gh #34 reports
            // against sends no limit at all - id/object/created/owned_by
            // only - so absence is the normal case and reads as "no
            // window", never as a guess (gh #34's ground-truth rule).
            let window = entry
                .get("context_length")
                .and_then(|value| value.as_u64())
                .and_then(|value| u32::try_from(value).ok())
                .filter(|value| *value > 0);
            Some((model, window))
        })
        .collect();
    found.sort_by(|left, right| left.0.cmp(&right.0));
    found.dedup_by(|left, right| left.0 == right.0);
    if found.is_empty() {
        Err(DiscoveryError::Unavailable)
    } else {
        Ok(found)
    }
}

/// The list or nothing, for callers that treat it as a convenience.
pub fn discover_models(
    cap: &dyn ProviderCap,
    base_url: &str,
    key: Option<&str>,
) -> Option<Vec<(String, Option<u32>)>> {
    try_discover_models(cap, base_url, key).ok()
}
