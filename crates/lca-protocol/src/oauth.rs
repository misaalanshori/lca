//! Shared OAuth token-endpoint rules (gh #723): whether a rejected refresh
//! ends the login, and the typed failure a token POST returns so no raw reply
//! body reaches a user-facing message.

use std::fmt;

/// Whether a refresh rejection means the grant itself is dead (gh #315):
/// RFC 6749 §5.2's `invalid_grant`.
///
/// Read from the parsed `error` FIELD, never from the body text: the
/// description of an unrelated failure can contain the same words, and
/// signing a user out over a server-side error is worse than the error.
/// An unparseable body is not a verdict either - the conservative
/// direction is one more failed call, not a forced re-login.
pub fn refresh_grant_is_dead(body: &str) -> bool {
    serde_json::from_str::<serde_json::Value>(body)
        .ok()
        .and_then(|json| {
            json.get("error")
                .and_then(|error| error.as_str())
                .map(str::to_string)
        })
        .is_some_and(|error| error == "invalid_grant")
}

/// The one verdict on a rejected refresh (gh #633 §1): does this end the login?
///
/// `401`/`403` say the client or the grant is not acceptable, and RFC 6749
/// §5.2's `400 invalid_grant` says the refresh token itself is dead or revoked.
/// Everything else - a `429`, a `5xx`, a network failure, a `400` naming a
/// different error - says nothing about the token's validity, and purging there
/// would force a re-login over an outage (the defect anthropic shipped: a
/// transient `503` deleted a good refresh token).
pub fn refresh_rejection_ends_the_login(status: u16, body: &str) -> bool {
    status == 401 || status == 403 || (status == 400 && refresh_grant_is_dead(body))
}

/// Why a token endpoint gave no usable token.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TokenFailure {
    /// It answered with a status other than 2xx.
    Refused {
        /// The HTTP status.
        status: u16,
        /// Whether this rejection ends the saved login.
        ends_the_login: bool,
        /// `<error>: <error_description>` from the JSON body, or `no error code`.
        detail: String,
    },
    /// No usable answer: DNS, connect, TLS, timeout, reset, a denied host.
    Unreachable(String),
    /// 2xx, but not JSON, or without an access token.
    Malformed(String),
}

/// Drop control characters and cut one detail at 200 characters.
fn clip(detail: &str) -> String {
    detail
        .chars()
        .filter(|ch| !ch.is_control())
        .take(200)
        .collect()
}

impl TokenFailure {
    /// A non-2xx answer from the token endpoint: the parsed error fields only,
    /// never the raw reply body.
    pub fn refused(status: u16, body: &str) -> TokenFailure {
        let parsed = serde_json::from_str::<serde_json::Value>(body).ok();
        let field = |name: &str| {
            parsed
                .as_ref()
                .and_then(|json| json.get(name))
                .and_then(|value| value.as_str())
                .map(str::trim)
                .filter(|value| !value.is_empty())
                .map(str::to_string)
        };
        let detail = match (field("error"), field("error_description")) {
            (Some(error), Some(description)) => format!("{error}: {description}"),
            (Some(error), None) => error,
            _ => "no error code".to_string(),
        };
        TokenFailure::Refused {
            status,
            ends_the_login: refresh_rejection_ends_the_login(status, body),
            detail: clip(&detail),
        }
    }

    /// Whether this failure means the saved login is dead.
    pub fn ends_the_login(&self) -> bool {
        matches!(
            self,
            TokenFailure::Refused {
                ends_the_login: true,
                ..
            }
        )
    }
}

impl fmt::Display for TokenFailure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            TokenFailure::Refused { status, detail, .. } => {
                write!(f, "the token endpoint answered {status} ({detail})")
            }
            TokenFailure::Unreachable(detail) => {
                write!(f, "the token endpoint could not be reached: {detail}")
            }
            TokenFailure::Malformed(detail) => {
                write!(f, "the token endpoint sent an unusable answer: {detail}")
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // Verifies: gh #723 - the verdict table for token-endpoint answers.
    #[test]
    fn the_verdict_table() {
        let ends = |status: u16, body: &str| TokenFailure::refused(status, body).ends_the_login();
        assert!(ends(400, r#"{"error":"invalid_grant"}"#));
        assert!(ends(401, "{}"));
        assert!(ends(403, "{}"));
        assert!(!ends(400, r#"{"error":"invalid_client"}"#));
        assert!(!ends(400, "not json"));
        assert!(!ends(429, r#"{"error":"invalid_grant"}"#));
        assert!(!ends(503, "could not check for invalid_grant"));
    }

    // Verifies: gh #723 - the failure text carries the parsed error code and
    // description, never the raw reply body or a token.
    #[test]
    fn a_failure_text_never_contains_the_reply_body() {
        let body = r#"{"error":"invalid_grant","error_description":"expired","access_token":"SECRET-TOKEN","raw":"SECRET-RAW-BODY"}"#;
        let failure = TokenFailure::refused(400, body);
        let text = failure.to_string();
        assert!(text.contains("invalid_grant: expired"), "{text}");
        assert!(!text.contains("SECRET-TOKEN"), "{text}");
        assert!(!text.contains("SECRET-RAW-BODY"), "{text}");
        assert!(!text.contains('{'), "no raw JSON in the text: {text}");
        let unreachable = TokenFailure::Unreachable("connection refused".to_string());
        assert_eq!(
            unreachable.to_string(),
            "the token endpoint could not be reached: connection refused"
        );
        let malformed = TokenFailure::Malformed("bad JSON".to_string());
        assert_eq!(
            malformed.to_string(),
            "the token endpoint sent an unusable answer: bad JSON"
        );
        let refused = TokenFailure::refused(503, "not json");
        assert_eq!(
            refused.to_string(),
            "the token endpoint answered 503 (no error code)"
        );
    }

    // Verifies: gh #723 - a long description is cut at 200 characters and
    // control characters are dropped.
    #[test]
    fn a_long_description_is_cut() {
        let description = "a".repeat(500);
        let body = format!(r#"{{"error":"invalid_grant","error_description":"{description}"}}"#);
        let failure = TokenFailure::refused(400, &body);
        let TokenFailure::Refused { detail, .. } = &failure else {
            panic!("expected a refusal: {failure}");
        };
        assert_eq!(detail.chars().count(), 200, "detail is cut at 200 chars");
        assert!(
            detail.starts_with("invalid_grant: aaa"),
            "the parsed fields stay at the front"
        );
        assert!(!detail.contains(&"a".repeat(201)), "nothing past 200 chars");
        let noisy = TokenFailure::refused(
            400,
            "{\"error\":\"bad\\u0007code\",\"error_description\":\"line\\nbreak\"}",
        )
        .to_string();
        assert!(!noisy.contains('\u{7}') && !noisy.contains('\n'), "{noisy}");
    }
}
