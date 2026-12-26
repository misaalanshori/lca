//! Sensitive-value redaction (gh #258 §4, AGENTS.md Rule 6): secrets
//! never touch scrollback, panes, history — or log files. Every value
//! crossing into a trace passes through here first: header names,
//! schemes, and an identifying key prefix survive so developers can
//! tell *which* credential is active without exposing it.
//!
//! The shared pattern vocabulary lives in [`crate::secret`]: this module
//! keeps the debug-facing formatting rules (header/URL/cookie/JSON) and
//! delegates key-name matching and secret masking to that one engine.

use crate::secret::{is_sensitive_key, mask_secret};

/// Mask a secret, keeping an identifying prefix: 8 chars for keys of
/// 16+ chars, the first half below that, nothing for a 0-1 char value.
#[must_use]
pub fn redact_secret(secret: &str) -> String {
    mask_secret(secret)
}

/// Render one HTTP header line with its value masked: the name always
/// survives, an auth scheme (`Bearer`, `Basic`) survives, cookies mask
/// per-cookie (sessions go, preferences stay), and anything else —
/// `content-type`, `user-agent` — passes through untouched so traces
/// stay readable.
#[must_use]
pub fn redact_header(name: &str, value: &str) -> String {
    let lower = name.to_ascii_lowercase();
    if lower == "cookie" || lower == "set-cookie" {
        return format!("{name}: {}", redact_cookie(value));
    }
    if lower == "authorization" || lower == "proxy-authorization" {
        if let Some((scheme, secret)) = value.split_once(char::is_whitespace) {
            let secret = secret.trim_start();
            if !secret.is_empty() {
                return format!("{name}: {scheme} {}", redact_secret(secret));
            }
        }
        return format!("{name}: {}", redact_secret(value));
    }
    if lower.contains("key") || lower.contains("token") || lower.contains("auth") {
        return format!("{name}: {}", redact_secret(value));
    }
    format!("{name}: {value}")
}

/// Mask a cookie header's session values, keeping preferences readable.
fn redact_cookie(value: &str) -> String {
    value
        .split(';')
        .map(|pair| {
            let pair = pair.trim();
            match pair.split_once('=') {
                Some((key, val)) => {
                    let key = key.trim();
                    if is_sensitive_key(key) {
                        format!("{key}={}", redact_secret(val.trim()))
                    } else {
                        pair.to_string()
                    }
                }
                None => pair.to_string(),
            }
        })
        .collect::<Vec<_>>()
        .join("; ")
}

/// Mask sensitive query parameters, keeping names and every other
/// parameter untouched.
#[must_use]
pub fn redact_url(url: &str) -> String {
    let Some(query_start) = url.find('?') else {
        return url.to_string();
    };
    let (head, query) = url.split_at(query_start + 1);
    format!("{head}{}", redact_pairs(query))
}

/// Mask one `name=value&...` sequence for sensitive names (and the PKCE
/// verifier name, which is not added to the shared tables for #718).
fn redact_pairs(pairs: &str) -> String {
    pairs
        .split('&')
        .map(|pair| match pair.split_once('=') {
            Some((key, val)) => {
                if is_sensitive_key(key) || key == "code_verifier" {
                    format!("{key}={}", redact_secret(val))
                } else {
                    pair.to_string()
                }
            }
            None => pair.to_string(),
        })
        .collect::<Vec<_>>()
        .join("&")
}

/// What a wire-log body may be logged as (gh #761): the first matching rule
/// wins, and anything unrecognized is logged by length only.
///
/// `whole` is true for a request and false for one read of a response.
#[must_use]
pub fn wire_body(content_type: Option<&str>, bytes: &[u8], whole: bool) -> String {
    if bytes.is_empty() {
        return String::new();
    }
    let text = String::from_utf8_lossy(bytes);
    if serde_json::from_str::<serde_json::Value>(&text).is_ok() {
        return redact_json(&text);
    }
    if whole && media_type_is(content_type, "application/x-www-form-urlencoded") {
        return redact_pairs(&text);
    }
    if media_type_is(content_type, "text/event-stream") {
        return crate::secret::redact(&text).0;
    }
    format!("[{} bytes, not logged]", bytes.len())
}

fn media_type_is(content_type: Option<&str>, expected: &str) -> bool {
    content_type.is_some_and(|value| {
        value
            .split(';')
            .next()
            .unwrap_or("")
            .trim()
            .eq_ignore_ascii_case(expected)
    })
}

/// Mask sensitive values in a JSON payload, preserving schema and keys
/// at every depth. Non-JSON input passes through (body previews are
/// often plain text).
#[must_use]
pub fn redact_json(text: &str) -> String {
    let Ok(mut value) = serde_json::from_str::<serde_json::Value>(text) else {
        return text.to_string();
    };
    mask_json(&mut value);
    serde_json::to_string(&value).unwrap_or_else(|_| text.to_string())
}

/// Recursively mask sensitive object values.
///
/// When `within_sensitive` is true (we are inside — or at — a sensitive
/// key), EVERY scalar leaf masks; keys and structure stay visible, so the
/// schema contract holds while no leaf under a sensitive container can
/// leak (gh #343 fix-up). The key predicate is the shared
/// [`crate::secret::is_sensitive_key`], so debug and session redaction
/// cannot disagree about what counts as a credential name.
fn mask_json_at(value: &mut serde_json::Value, within_sensitive: bool) {
    match value {
        serde_json::Value::Object(map) => {
            for (key, val) in map.iter_mut() {
                mask_json_at(val, within_sensitive || is_sensitive_key(key));
            }
        }
        serde_json::Value::Array(items) => {
            for item in items {
                mask_json_at(item, within_sensitive);
            }
        }
        serde_json::Value::String(text) => {
            if within_sensitive {
                *text = redact_secret(text);
            }
        }
        other => {
            if within_sensitive {
                *other = serde_json::Value::String("[REDACTED]".to_string());
            }
        }
    }
}

/// Entry point: nothing is sensitive until a key says so.
fn mask_json(value: &mut serde_json::Value) {
    mask_json_at(value, false);
}

/// One credential-store lookup line: the key name in full, the value
/// as a prefix only (`None` stays `None` — absence is not a secret).
#[must_use]
pub fn redact_credential(label: &str, value: Option<&str>) -> String {
    match value {
        Some(secret) => format!(
            "get_credential(\"{label}\") -> Some({})",
            redact_secret(secret)
        ),
        None => format!("get_credential(\"{label}\") -> None"),
    }
}
