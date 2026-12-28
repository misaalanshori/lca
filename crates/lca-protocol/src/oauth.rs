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

/// How long one refresh claim lasts (gh #722).
pub const CLAIM_TTL_MS: u64 = 15_000;
/// How long a claimant waits after writing its claim to see whether another
/// claimant won the race.
pub const CLAIM_SETTLE: std::time::Duration = std::time::Duration::from_millis(250);
/// How often a waiter re-reads the store for the result or a free claim.
pub const CLAIM_POLL: std::time::Duration = std::time::Duration::from_millis(100);
/// The longest a waiter waits before going ahead without a claim.
pub const CLAIM_WAIT: std::time::Duration = std::time::Duration::from_secs(20);

/// A parsed claim: which process holds the right to renew, and until when.
struct Claim {
    owner: String,
    until: u64,
}

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_millis() as u64)
        .unwrap_or(0)
}

fn owner_id() -> String {
    use std::collections::hash_map::RandomState;
    use std::hash::{BuildHasher, Hasher};
    let state = RandomState::new();
    let mut first = state.build_hasher();
    first.write_u64(1);
    let mut second = state.build_hasher();
    second.write_u64(2);
    format!("{:016x}{:016x}", first.finish(), second.finish())
}

fn read_claim(cap: &dyn crate::ProviderCap, key: &str) -> Option<Claim> {
    let text = cap.credentials_get(key)?;
    let json: serde_json::Value = serde_json::from_str(&text).ok()?;
    let owner = json.get("owner")?.as_str()?.to_string();
    if owner.is_empty() {
        return None;
    }
    let until = json.get("until")?.as_u64()?;
    Some(Claim { owner, until })
}

fn write_claim(cap: &dyn crate::ProviderCap, key: &str, owner: &str) -> bool {
    let value = serde_json::json!({
        "owner": owner,
        "until": now_ms().saturating_add(CLAIM_TTL_MS),
    });
    cap.credentials_set(key, &value.to_string()).is_ok()
}

fn release_claim(cap: &dyn crate::ProviderCap, key: &str, owner: &str) {
    if read_claim(cap, key).is_some_and(|claim| claim.owner == owner) {
        let _ = cap.credentials_delete(key);
    }
}

/// The right to renew one login. Dropping it releases the claim if it is still
/// ours (gh #722).
pub struct RefreshClaim<'a> {
    cap: &'a dyn crate::ProviderCap,
    key: String,
    owner: Option<String>,
}

impl RefreshClaim<'_> {
    /// Push the claim's expiry out before one more HTTP attempt.
    pub fn renew(&self) {
        if let Some(owner) = &self.owner {
            let _ = write_claim(self.cap, &self.key, owner);
        }
    }
}

impl Drop for RefreshClaim<'_> {
    fn drop(&mut self) {
        if let Some(owner) = &self.owner {
            release_claim(self.cap, &self.key, owner);
        }
    }
}

/// What [`claim_refresh`] answered: the caller owns the renewal, or another
/// claimant already produced the result.
pub enum Claimed<'a, T> {
    /// The claim is held; release happens on drop.
    Mine(RefreshClaim<'a>),
    /// Another process saved the login while this one waited.
    Landed(T),
}

/// Take the right to renew one login across processes (gh #722).
///
/// `landed` answers when the store already holds the wanted result; `wait`
/// sleeps the requested span (and may cancel). A malformed claim, one whose
/// `until` is further away than [`CLAIM_TTL_MS`], or an expired one counts as
/// free. If the claim store refuses the write, the caller proceeds without a
/// claim.
pub fn claim_refresh<'a, T, E>(
    cap: &'a dyn crate::ProviderCap,
    key: &str,
    landed: &mut dyn FnMut() -> Option<T>,
    wait: &mut dyn FnMut(std::time::Duration) -> Result<(), E>,
) -> Result<Claimed<'a, T>, E> {
    let mut spent = std::time::Duration::ZERO;
    loop {
        if let Some(value) = landed() {
            return Ok(Claimed::Landed(value));
        }
        if spent >= CLAIM_WAIT {
            return Ok(Claimed::Mine(RefreshClaim {
                cap,
                key: key.to_string(),
                owner: None,
            }));
        }
        let now = now_ms();
        if let Some(claim) = read_claim(cap, key)
            && claim.until > now
            && claim.until <= now.saturating_add(CLAIM_TTL_MS)
        {
            spent = spent.saturating_add(CLAIM_POLL);
            wait(CLAIM_POLL)?;
            continue;
        }
        let owner = owner_id();
        if !write_claim(cap, key, &owner) {
            return Ok(Claimed::Mine(RefreshClaim {
                cap,
                key: key.to_string(),
                owner: None,
            }));
        }
        spent = spent.saturating_add(CLAIM_SETTLE);
        if let Err(err) = wait(CLAIM_SETTLE) {
            release_claim(cap, key, &owner);
            return Err(err);
        }
        if !read_claim(cap, key).is_some_and(|claim| claim.owner == owner) {
            continue;
        }
        if let Some(value) = landed() {
            release_claim(cap, key, &owner);
            return Ok(Claimed::Landed(value));
        }
        return Ok(Claimed::Mine(RefreshClaim {
            cap,
            key: key.to_string(),
            owner: Some(owner),
        }));
    }
}

/// After a refusal: look nine times, 250 ms apart, for a login another process
/// saved (gh #722).
pub fn await_replacement<T, E>(
    replaced: &mut dyn FnMut() -> Option<T>,
    wait: &mut dyn FnMut(std::time::Duration) -> Result<(), E>,
) -> Result<Option<T>, E> {
    for attempt in 0..9 {
        if let Some(value) = replaced() {
            return Ok(Some(value));
        }
        if attempt < 8 {
            wait(CLAIM_SETTLE)?;
        }
    }
    Ok(None)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ProviderCap;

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
    /// A map-backed capability for the claim rows.
    struct MapCap {
        values: std::sync::Mutex<std::collections::HashMap<String, String>>,
        failing: bool,
    }
    impl MapCap {
        fn new() -> MapCap {
            MapCap {
                values: std::sync::Mutex::new(std::collections::HashMap::new()),
                failing: false,
            }
        }
        fn failing() -> MapCap {
            MapCap {
                values: std::sync::Mutex::new(std::collections::HashMap::new()),
                failing: true,
            }
        }
    }
    impl crate::ProviderCap for MapCap {
        fn net_request(
            &self,
            _method: &str,
            _url: &str,
            _headers: &[(&str, &str)],
            _body: Option<&[u8]>,
        ) -> Result<u32, crate::CapabilityError> {
            Err(crate::CapabilityError::NotFound("no net".to_string()))
        }
        fn net_response_status(&self, _handle: u32) -> Result<u16, crate::CapabilityError> {
            Err(crate::CapabilityError::NotFound("no net".to_string()))
        }
        fn net_read_body(
            &self,
            _handle: u32,
            _max: usize,
        ) -> Result<Option<Vec<u8>>, crate::CapabilityError> {
            Err(crate::CapabilityError::NotFound("no net".to_string()))
        }
        fn net_close_response(&self, _handle: u32) -> Result<(), crate::CapabilityError> {
            Ok(())
        }
        fn credentials_get(&self, key: &str) -> Option<String> {
            self.values.lock().ok()?.get(key).cloned()
        }
        fn credentials_set(&self, key: &str, value: &str) -> Result<(), crate::CapabilityError> {
            if self.failing {
                return Err(crate::CapabilityError::NotFound("store full".to_string()));
            }
            self.values
                .lock()
                .map_err(|_| crate::CapabilityError::NotFound("poisoned".to_string()))?
                .insert(key.to_string(), value.to_string());
            Ok(())
        }
        fn credentials_delete(&self, key: &str) -> Result<(), crate::CapabilityError> {
            if let Ok(mut values) = self.values.lock() {
                values.remove(key);
            }
            Ok(())
        }
    }

    // Verifies: gh #722 - a claim whose `until` is further ahead than the TTL
    // counts as free and the caller takes it.
    #[test]
    fn a_claim_from_the_future_counts_as_free() {
        let cap = MapCap::new();
        let future = now_ms().saturating_add(CLAIM_TTL_MS * 4);
        cap.credentials_set(
            "claim",
            &format!(r#"{{"owner":"future","until":{future}}}"#),
        )
        .unwrap();
        let mut waits = 0usize;
        let mut landed = || None::<String>;
        let mut wait = |_span: std::time::Duration| {
            waits += 1;
            Ok::<(), ()>(())
        };
        let claimed = claim_refresh(&cap, "claim", &mut landed, &mut wait).expect("claim");
        let stored = cap.credentials_get("claim").expect("claim stored");
        assert!(
            !stored.contains("future"),
            "the future claim was replaced: {stored}"
        );
        match claimed {
            Claimed::Mine(claim) => {
                assert!(claim.owner.is_some(), "we hold the claim");
            }
            Claimed::Landed(_) => panic!("nothing landed"),
        }
        assert_eq!(waits, 1, "only the settle wait ran");
    }

    // Verifies: gh #722 - dropping a claim releases only when it is still ours.
    #[test]
    fn only_the_owner_releases_a_claim() {
        let cap = MapCap::new();
        cap.credentials_set(
            "claim",
            &format!(
                r#"{{"owner":"other","until":{}}}"#,
                now_ms().saturating_add(CLAIM_TTL_MS)
            ),
        )
        .unwrap();
        {
            let _claim = RefreshClaim {
                cap: &cap,
                key: "claim".to_string(),
                owner: Some("ours".to_string()),
            };
        }
        assert!(
            cap.credentials_get("claim").is_some(),
            "another owner's claim stays"
        );
        cap.credentials_set(
            "claim",
            &format!(
                r#"{{"owner":"ours","until":{}}}"#,
                now_ms().saturating_add(CLAIM_TTL_MS)
            ),
        )
        .unwrap();
        {
            let _claim = RefreshClaim {
                cap: &cap,
                key: "claim".to_string(),
                owner: Some("ours".to_string()),
            };
        }
        assert!(
            cap.credentials_get("claim").is_none(),
            "our claim is released"
        );
    }

    // Verifies: gh #722 - a store that refuses the claim does not block renewal.
    #[test]
    fn a_store_that_refuses_the_claim_does_not_block_the_renewal() {
        let cap = MapCap::failing();
        let mut landed = || None::<String>;
        let mut wait = |_span: std::time::Duration| Ok::<(), ()>(());
        match claim_refresh(&cap, "claim", &mut landed, &mut wait).expect("claim") {
            Claimed::Mine(claim) => assert!(claim.owner.is_none(), "proceeds without a claim"),
            Claimed::Landed(_) => panic!("nothing landed"),
        }
    }

    // Verifies: gh #722 - a claim held by another owner ends the wait after
    // twenty seconds of logical time and the caller proceeds without a claim.
    #[test]
    fn waiting_ends_after_twenty_seconds() {
        let cap = MapCap::new();
        cap.credentials_set(
            "claim",
            &format!(
                r#"{{"owner":"other","until":{}}}"#,
                now_ms().saturating_add(CLAIM_TTL_MS)
            ),
        )
        .unwrap();
        let mut waits = 0usize;
        let mut landed = || None::<String>;
        let mut wait = |_span: std::time::Duration| {
            waits += 1;
            Ok::<(), ()>(())
        };
        match claim_refresh(&cap, "claim", &mut landed, &mut wait).expect("claim") {
            Claimed::Mine(claim) => assert!(claim.owner.is_none(), "no claim after the wait"),
            Claimed::Landed(_) => panic!("nothing landed"),
        }
        assert_eq!(waits, 200, "20 seconds / 100 ms poll");
    }
}
