//! The OpenAI-family failure vocabulary: the status classification and the
//! vendor-envelope message, beside a re-export of the **one**
//! [`lca_protocol::StreamFailure`] every kit now shares.
//!
//! Gh #576 moved the type itself to `lca-protocol`, next to `CapabilityError`,
//! because two kits defined it and `lca-subscription` depended on this kit only
//! to name it. The re-export keeps every existing path
//! (`lca_wire_openai::StreamFailure`, `lca_wire_openai::error::StreamFailure`)
//! working; the fields and the one `From<CapabilityError>` live there now.

pub use lca_protocol::StreamFailure;

/// Whether a **streamed** provider error is worth retrying, from the vendor's
/// `code` and message (gh #641).
///
/// A streamed failure has no HTTP status line, so the same table `classify_status`
/// applies to a status is applied to the vendor's own classification:
///
/// * a **terminal** quota/billing answer is not retried even when it wears a
///   rate-limit code (`insufficient_quota`, "usage limit reached") - pi's
///   `isTerminalRateLimitError`, and the reason a retry loop would otherwise burn
///   a paid quota it can never satisfy;
/// * an auth or request-shape refusal is not retried (`401`/`403`/`4xx` in the
///   status table);
/// * rate limits, overload/capacity, and server-side failures are retried
///   (`429`, `408`, `5xx` in the status table).
///
/// Capacity wording keeps the shared [`lca_protocol::is_capacity_error`] predicate,
/// so the mid-stream rule and this one cannot drift apart on the word that both
/// kits already share.
#[must_use]
pub fn stream_error_is_retryable(code: Option<&str>, message: &str) -> bool {
    let code = code.unwrap_or_default().to_ascii_lowercase();
    let text = message.to_ascii_lowercase();
    let haystack = format!("{code} {text}");
    let says = |needles: &[&str]| needles.iter().any(|needle| haystack.contains(needle));
    if says(&[
        "insufficient_quota",
        "usage limit",
        "monthly usage",
        "out of budget",
        "quota exceeded",
        "available balance",
        "billing",
    ]) {
        return false;
    }
    if says(&[
        "invalid_api_key",
        "invalid api key",
        "authentication",
        "unauthorized",
        "invalid_token",
        "auth_error",
        "permission denied",
        "forbidden",
    ]) {
        return false;
    }
    lca_protocol::is_capacity_error(message)
        || says(&[
            "rate limit",
            "rate_limit",
            "ratelimit",
            "too many requests",
            "server_error",
            "internal server",
            "internal error",
            "service_unavailable",
            "service unavailable",
            "upstream",
            "connection refused",
            "timed out",
            "timeout",
            "temporarily unavailable",
        ])
}

/// Whether an HTTP status is worth retrying (FR-CORE-6).
pub fn classify_status(status: u16) -> bool {
    status == 429 || status == 408 || (500..=599).contains(&status)
}

/// Classify an HTTP status into the headless envelope's classes.
pub fn failure_for_status(status: u16, detail: &str) -> StreamFailure {
    let class = match status {
        401 | 403 => "auth",
        400..=499 => "invalid",
        _ => "transport",
    };
    StreamFailure {
        message: format!("provider returned HTTP {status}: {detail}"),
        class,
        retryable: classify_status(status),
    }
}

/// The one-line error inside a vendor JSON error envelope, else the
/// first 200 chars of the body.
pub fn json_error_message(text: &str) -> String {
    let json: serde_json::Value = serde_json::from_str(text).unwrap_or_default();
    json.get("error")
        .and_then(|error| error.get("message"))
        .and_then(|message| message.as_str())
        .map(str::to_string)
        .unwrap_or_else(|| {
            let text = text.trim();
            if text.is_empty() {
                "unknown error".to_string()
            } else {
                text.chars().take(200).collect()
            }
        })
}
