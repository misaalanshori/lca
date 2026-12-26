//! Strip the gateway's own token from every place a guest could see it
//! (gh #761): cookie, query, `Authorization` and `Referer`.
//!
//! The cookie already went (gh #168/gh #626); the token also rode in the query
//! an extension's first page request carries, in a `Bearer` header, and in the
//! `Referer` a page's sub-resource requests send. Every copy is removed before
//! the namespace answers, while an extension's own values under those names
//! stay.

use super::{IncomingRequest, SessionToken, TOKEN_COOKIE, percent_decode};

/// Remove every copy of the gateway's own token before a guest sees the
/// request.
pub(super) fn strip_host_token(request: &mut IncomingRequest, token: &SessionToken) {
    strip_host_token_cookie(&mut request.headers);
    request.query = drop_token_pairs(&request.query, token);
    request.headers.retain(|(name, value)| {
        if !name.eq_ignore_ascii_case("authorization") {
            return true;
        }
        !value
            .strip_prefix("Bearer ")
            .is_some_and(|candidate| token.matches(candidate.trim()))
    });
    for (name, value) in &mut request.headers {
        if !name.eq_ignore_ascii_case("referer") {
            continue;
        }
        let Some((before, query)) = value.split_once('?') else {
            continue;
        };
        let kept = drop_token_pairs(query, token);
        *value = if kept.is_empty() {
            before.to_string()
        } else {
            format!("{before}?{kept}")
        };
    }
}

/// Drop every `token` pair whose decoded value matches the gateway's token.
/// Keep any other value under that name and every other pair.
fn drop_token_pairs(query: &str, token: &SessionToken) -> String {
    query
        .split('&')
        .filter(|pair| {
            !pair
                .split_once('=')
                .is_some_and(|(key, value)| key == "token" && token.matches(&percent_decode(value)))
        })
        .collect::<Vec<_>>()
        .join("&")
}

/// Remove the gateway's token cookie from every `Cookie` header, preserving
/// guest cookie pairs (gh #168 slice 2). A header with no pairs left is dropped.
pub(crate) fn strip_host_token_cookie(headers: &mut Vec<(String, String)>) {
    headers.retain_mut(|(name, value)| {
        if name.as_str() != "cookie" {
            return true;
        }
        let kept: Vec<&str> = value
            .split(';')
            .map(str::trim)
            .filter(|pair| !pair.is_empty())
            .filter(|pair| {
                pair.split_once('=')
                    .is_none_or(|(key, _)| key.trim() != TOKEN_COOKIE)
            })
            .collect();
        if kept.is_empty() {
            return false;
        }
        *value = kept.join("; ");
        true
    });
}
