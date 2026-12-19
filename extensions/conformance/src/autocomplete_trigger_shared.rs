//! The shared autocomplete-trigger script both delivery modes run (gh #408,
//! NFR-25): one function answers, so the WASM guest and the native twin cannot
//! disagree on rows, refusal or the over-cap verdict.

use lca_protocol::AutocompleteRow;

/// The trigger prefixes the conformance guest declares.
///
/// Two shapes the seam must support: a single character (`#`) and a namespaced
/// word (`issue:`). The first is the common case pi's example uses; the second
/// proves a prefix may be longer than one character and is matched whole.
#[must_use]
pub fn prefixes() -> Vec<String> {
    vec!["#".to_string(), "issue:".to_string()]
}

/// The rows for one `(prefix, token)` query, identical in both delivery modes.
///
/// Special tokens exercise the failure and cap paths without a clock:
/// `fail` is a guest refusal; `oversize` returns one more than the host cap so
/// the host's refusal-by-name is observable across the boundary. Every other
/// token filters a small fixed pool, with an empty token showing the pool.
///
/// # Errors
///
/// `token == "fail"` returns a guest refusal naming the probe.
pub fn query(prefix: &str, token: &str) -> Result<Vec<AutocompleteRow>, String> {
    if token == "fail" {
        return Err("the conformance trigger refused this token".to_string());
    }
    if token == "oversize" {
        return Ok((0..=lca_protocol::MAX_TRIGGER_ROWS)
            .map(|index| AutocompleteRow {
                value: format!("#{index}"),
                label: format!("#{index}"),
                description: Some("conformance oversize probe".to_string()),
            })
            .collect());
    }
    let pool: &[(&str, &str)] = if prefix == "issue:" {
        &[
            ("issue:open", "conformance open issue"),
            ("issue:closed", "conformance closed issue"),
        ]
    } else {
        &[
            ("#1", "conformance one"),
            ("#12", "conformance twelve"),
            ("#99", "conformance ninety-nine"),
        ]
    };
    Ok(pool
        .iter()
        .filter(|(value, description)| {
            token.is_empty() || value.contains(token) || description.contains(token)
        })
        .map(|(value, description)| AutocompleteRow {
            value: (*value).to_string(),
            label: (*value).to_string(),
            description: Some((*description).to_string()),
        })
        .collect())
}
