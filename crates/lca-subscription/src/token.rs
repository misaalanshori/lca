//! Credential lifecycle: reading, refreshing, purging, and the account id
//! (gh #567 split this out of `lib.rs` by OAuth concern; gh #633 §1 replaced
//! the three-key store with one record and one in-flight refresh).

use std::collections::BTreeMap;
use std::sync::{Arc, Condvar, Mutex, MutexGuard};

use lca_protocol::ProviderCap;
use sha2::{Digest, Sha256};

use crate::IdentityFailure;
use crate::credentials::{Credentials, RotationNotStored};
use crate::crypto::base64url_decode;
use crate::json_error_message;
use crate::spec::{OAuthSpec, endpoint};

/// Clear the stored login after a rejection: a revoked or expired token must
/// not short-circuit the next login or poison the next call. Best effort — the
/// caller's error carries the news.
///
/// Clears the record and the legacy keys it replaced (gh #633 §1), so a purge
/// cannot leave a half of the old trio behind for a later fallback read.
pub fn purge_tokens(cap: &dyn ProviderCap) {
    Credentials::clear(cap);
}

use lca_protocol::oauth::{
    Claimed, RefreshClaim, await_replacement, claim_refresh, refresh_rejection_ends_the_login,
};

/// The access token, refreshed first when it is within the skew window of its
/// expiry and a refresh token exists (FR-PROV-5). A rejected refresh purges, so
/// the next call re-authenticates instead of looping.
pub fn access_token(cap: &dyn ProviderCap, spec: &OAuthSpec) -> Result<String, IdentityFailure> {
    let stored = Credentials::load(cap).ok_or_else(|| no_login(spec))?;
    if stored.is_fresh() {
        return Ok(stored.access);
    }
    refresh_flight(cap, spec, false)
}

/// Refresh the login even though the store believes the access token is fresh.
///
/// This is what a 401 on a model request calls (gh #633 §2): the server
/// rejected a token the clock still trusts, so the clock is not the authority.
///
/// Shares the single flight with [`access_token`]: a concurrent expiry refresh
/// and a concurrent 401 refresh for one provider are one exchange, not two, and
/// the losers of the OAuth 2.1 refresh-token rotation receive the winner's
/// token rather than replaying a token the server has already invalidated.
pub fn force_refresh(cap: &dyn ProviderCap, spec: &OAuthSpec) -> Result<String, IdentityFailure> {
    refresh_flight(cap, spec, true)
}

fn no_login(spec: &OAuthSpec) -> IdentityFailure {
    IdentityFailure(format!(
        "no {} login yet; run /login {}",
        spec.name, spec.name
    ))
}

fn expired_without_refresh(spec: &OAuthSpec) -> IdentityFailure {
    IdentityFailure(format!(
        "the stored {} token is expired and there is no refresh token; run /login {}",
        spec.name, spec.name
    ))
}

/// One in-flight refresh for one provider.
///
/// Followers do not touch the store: they await the leader's outcome and
/// receive the same value. A mutex around the write would let every waiter
/// re-read the store and start its own exchange on a stale read, which is
/// exactly the rotation race this type exists to remove.
struct Flight {
    outcome: Mutex<Option<Result<String, IdentityFailure>>>,
    ready: Condvar,
}

/// The refresh currently in flight, per credential. A `static` because the
/// provider's capability views are per-instance objects over one shared
/// credential store: two of them refreshing at once must still be one exchange.
///
/// The key is the provider **and** a fingerprint of the credential being
/// refreshed, not the provider alone: a process can hold two logins for one
/// provider (two tests, or a future multi-account switch), and a refresh for
/// one must never return the other's outcome (gh #650). The token is hashed so
/// the process-global map never holds a live secret.
static FLIGHTS: Mutex<BTreeMap<FlightKey, Arc<Flight>>> = Mutex::new(BTreeMap::new());

/// One credential's flight key: the provider it belongs to plus a SHA-256
/// fingerprint of the token being rotated (the refresh token, or the access
/// token when there is nothing to refresh and no exchange can happen). Hashed,
/// not a cheap hash, because a collision would merge two credentials' flights.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct FlightKey {
    provider: &'static str,
    credential: [u8; 32],
}

impl FlightKey {
    fn new(provider: &'static str, credential: &Credentials) -> Self {
        let identity = credential.refresh_token().unwrap_or(&credential.access);
        let digest = Sha256::digest(identity.as_bytes());
        let mut fingerprint = [0u8; 32];
        fingerprint.copy_from_slice(&digest);
        Self {
            provider,
            credential: fingerprint,
        }
    }
}

/// Lock without panicking: poisoning is a previous holder's panic, and the map
/// (or the slot) is still perfectly usable (S3: one poison-tolerant style).
fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// Run `refresh` once for this credential, or await the run already in flight
/// (gh #633 §1, gh #650).
///
/// Public because a provider that keeps its own refresh exchange (antigravity's
/// Google token endpoint, kimi's backoff, anthropic's JSON body) still needs the
/// same rotation guard: two concurrent refreshes of one single-use refresh token
/// is the defect, wherever the exchange lives. The key is the provider **and the
/// credential** (a fingerprint of the token being refreshed), so two providers
/// never share a flight and neither do two different logins under one provider.
pub fn single_flight(
    provider: &'static str,
    credential: &Credentials,
    refresh: impl FnOnce() -> Result<String, IdentityFailure>,
) -> Result<String, IdentityFailure> {
    let key = FlightKey::new(provider, credential);
    let (flight, leading) = {
        let mut flights = lock(&FLIGHTS);
        match flights.get(&key) {
            Some(existing) => (Arc::clone(existing), false),
            None => {
                let fresh = Arc::new(Flight {
                    outcome: Mutex::new(None),
                    ready: Condvar::new(),
                });
                flights.insert(key, Arc::clone(&fresh));
                (fresh, true)
            }
        }
    };
    if leading {
        let outcome = refresh();
        {
            let mut slot = lock(&flight.outcome);
            *slot = Some(outcome.clone());
        }
        flight.ready.notify_all();
        // Publish nothing to a later caller: the next one must re-read the
        // store (which now holds the result), not inherit a stale verdict. Only
        // our own entry is removed - a concurrent purge/refresh cycle cannot
        // have replaced it while we held it.
        let mut flights = lock(&FLIGHTS);
        if flights
            .get(&key)
            .is_some_and(|current| Arc::ptr_eq(current, &flight))
        {
            flights.remove(&key);
        }
        return outcome;
    }
    let mut slot = lock(&flight.outcome);
    loop {
        if let Some(outcome) = slot.clone() {
            return outcome;
        }
        slot = flight
            .ready
            .wait(slot)
            .unwrap_or_else(|poisoned| poisoned.into_inner());
    }
}

/// Read the record, decide whether it needs a refresh, and perform one - all
/// inside the flight, so a caller that waited on someone else's refresh does
/// not refresh again on a value it read before the rotation landed.
fn refresh_flight(
    cap: &dyn ProviderCap,
    spec: &OAuthSpec,
    force: bool,
) -> Result<String, IdentityFailure> {
    // Read once to identify the credential for the flight key (gh #650), then
    // re-read inside the flight: another caller's refresh may have landed
    // between the first read and this one, and a follower must not refresh
    // again on a value it read before the rotation landed.
    let current = Credentials::load(cap).ok_or_else(|| no_login(spec))?;
    refresh_once(cap, spec.name, &current, force, |stored, claim| {
        let refresh = stored
            .refresh_token()
            .ok_or_else(|| expired_without_refresh(spec))?
            .to_string();
        exchange(cap, spec, stored, &refresh, claim)
    })
}

/// Renew one login once, whoever else is trying. `current` is the record the
/// caller read (gh #722).
pub fn refresh_once(
    cap: &dyn ProviderCap,
    provider: &'static str,
    current: &Credentials,
    force: bool,
    exchange: impl FnOnce(&Credentials, &RefreshClaim<'_>) -> Result<String, IdentityFailure>,
) -> Result<String, IdentityFailure> {
    single_flight(provider, current, || {
        let mut landed = || {
            let stored = Credentials::load(cap)?;
            if (!force && stored.is_fresh()) || (force && stored.access != current.access) {
                Some(stored.access)
            } else {
                None
            }
        };
        let mut wait = |span| {
            crate::wait::wait_sliced(cap, span).map_err(|_| {
                IdentityFailure(format!(
                    "cancelled while another LCA process renewed the {provider} login"
                ))
            })
        };
        match claim_refresh(cap, crate::credentials::CLAIM_KEY, &mut landed, &mut wait)? {
            Claimed::Landed(token) => Ok(token),
            Claimed::Mine(claim) => {
                let stored = Credentials::load(cap).ok_or_else(|| {
                    IdentityFailure(format!(
                        "the {provider} login was removed; run /login {provider}"
                    ))
                })?;
                exchange(&stored, &claim)
            }
        }
    })
}

/// The server refused `sent` for good. `Some(access)` when another process
/// renewed the login meanwhile (gh #722).
pub fn purge_if_unchanged(
    cap: &dyn ProviderCap,
    sent: &str,
) -> Result<Option<String>, IdentityFailure> {
    let mut replaced = || match Credentials::load(cap) {
        None => Some(None),
        Some(stored) => {
            if stored.refresh_token() != Some(sent) {
                Some(Some(stored.access))
            } else {
                None
            }
        }
    };
    let mut wait = |span| {
        crate::wait::wait_sliced(cap, span).map_err(|_| {
            IdentityFailure("cancelled while another LCA process renewed the login".to_string())
        })
    };
    match await_replacement(&mut replaced, &mut wait)? {
        Some(Some(access)) => Ok(Some(access)),
        Some(None) => Ok(None),
        None => {
            Credentials::clear(cap);
            Ok(None)
        }
    }
}

/// The refresh POST and the record write.
fn exchange(
    cap: &dyn ProviderCap,
    spec: &OAuthSpec,
    stored: &Credentials,
    refresh: &str,
    claim: &RefreshClaim<'_>,
) -> Result<String, IdentityFailure> {
    claim.renew();
    let url = endpoint(cap, "token_endpoint", spec.token_endpoint);
    let (status, text) = post_form_refresh(cap, &url, spec, refresh)?;
    if !(200..300).contains(&status) {
        if refresh_rejection_ends_the_login(status, &text) {
            if let Some(access) = purge_if_unchanged(cap, refresh)? {
                return Ok(access);
            }
            return Err(IdentityFailure(format!(
                "the {} session has expired or was revoked; run /login {} to sign in again",
                spec.name, spec.name
            )));
        }
        return Err(IdentityFailure(format!(
            "token refresh failed: {}",
            json_error_message(&text)
        )));
    }
    let json: serde_json::Value =
        serde_json::from_str(&text).map_err(|err| IdentityFailure(format!("refresh: {err}")))?;
    let access = json
        .get("access_token")
        .and_then(|value| value.as_str())
        .filter(|token| !token.is_empty())
        .ok_or_else(|| IdentityFailure("refresh returned no access token".to_string()))?
        .to_string();
    let expires_in = json
        .get("expires_in")
        .and_then(|value| value.as_u64())
        .unwrap_or(3600);
    // RFC 6749 §6: a new refresh token MAY be issued, and when it is, the old
    // one is spent. When it is not, the old one stays valid and **must** be
    // kept - treating its absence as an error is what made kimi-coding re-POST
    // a consumed token and log the user out (gh #633).
    let rotated = json
        .get("refresh_token")
        .and_then(|value| value.as_str())
        .filter(|token| !token.is_empty())
        .map(str::to_string)
        .or_else(|| stored.refresh.clone());
    let next = Credentials {
        kind: crate::credentials::CredentialKind::OAuth,
        access: access.clone(),
        refresh: rotated,
        expires_at: crate::now_epoch() + expires_in,
    };
    next.store(cap)
        .map_err(|RotationNotStored(detail)| rotation_not_stored(spec, &detail))?;
    Ok(access)
}

/// The failure a lost rotation write produces (gh #633 §1).
fn rotation_not_stored(spec: &OAuthSpec, detail: &str) -> IdentityFailure {
    IdentityFailure(format!(
        "the {} credential was refreshed but could not be saved ({detail}); the previous refresh \
         token is no longer valid server-side, so run /login {} to sign in again",
        spec.name, spec.name
    ))
}

/// The refresh form POST, kept beside the exchange so the two cannot drift.
fn post_form_refresh(
    cap: &dyn ProviderCap,
    url: &str,
    spec: &OAuthSpec,
    refresh: &str,
) -> Result<(u16, String), IdentityFailure> {
    crate::transport::post_form(
        cap,
        url,
        &[
            ("grant_type", "refresh_token"),
            ("client_id", spec.client_id),
            ("refresh_token", refresh),
        ],
    )
}

/// Decode the account id from the access token's JWT payload.
/// Exported for live smokes, which seed a scratch namespace from an
/// operator-provided token.
pub fn account_from_jwt(token: &str, claim: &str, field: &str) -> Option<String> {
    let payload = token.split('.').nth(1)?;
    let json: serde_json::Value = serde_json::from_slice(&base64url_decode(payload)?).ok()?;
    json.get(claim)?.get(field)?.as_str().map(str::to_string)
}

/// GET the userinfo endpoint with the token and read one field.
pub(crate) fn account_from_userinfo(
    cap: &dyn ProviderCap,
    url: &str,
    token: &str,
    field: &str,
) -> Result<String, IdentityFailure> {
    let bearer = format!("Bearer {token}");
    let handle = cap
        .net_request("GET", url, &[("authorization", bearer.as_str())], None)
        .map_err(|err| IdentityFailure(err.to_string()))?;
    let status = cap
        .net_response_status(handle)
        .map_err(|err| IdentityFailure(err.to_string()))?;
    let mut text = Vec::new();
    while let Some(chunk) = cap
        .net_read_body(handle, 64 * 1024)
        .map_err(|err| IdentityFailure(err.to_string()))?
    {
        text.extend_from_slice(&chunk);
        if text.len() > 1024 * 1024 {
            break;
        }
    }
    let _ = cap.net_close_response(handle);
    if !(200..300).contains(&status) {
        return Err(IdentityFailure(format!(
            "account lookup failed: {}",
            json_error_message(&String::from_utf8_lossy(&text))
        )));
    }
    serde_json::from_slice::<serde_json::Value>(&text)
        .ok()
        .and_then(|json| json.get(field)?.as_str().map(str::to_string))
        .ok_or_else(|| IdentityFailure("account lookup returned no account".to_string()))
}
