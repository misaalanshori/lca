//! Gh #633 §1: one credential record, one write, one in-flight refresh.
//!
//! The store used to hold `access`, `refresh` and `expires` as three
//! independent keys, written one at a time. Two users-visible failures came
//! out of that:
//!
//! * **the rotation race.** Concurrent `access_token()` calls (a status-bar
//!   probe beside a turn) both read `R1`, both POST, and the loser's `400
//!   invalid_grant` purged the `(A2, R2)` the winner had just saved - the user
//!   was logged out mid-turn by their own agent.
//! * **the torn read.** A reader that ran between the three writes could pair
//!   a new access token with the old refresh token, or the old expiry.
//!
//! The rows below pin the replacement: a single record written in one step, a
//! single-flight refresh keyed per credential (provider plus a fingerprint
//! of the token being refreshed, gh #650), and a rotation whose write fails
//! saying so instead of pretending it landed.
//!
//! Verifies: gh #633 §1.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code: a panic here is a failed assertion.
use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use lca_protocol::{CapabilityError, ProviderCap};
use lca_subscription::{AccountStrategy, Credentials, OAuthSpec};

/// One recorded request: the form body, then its headers.
type Recorded = (String, Vec<(String, String)>);

/// A capability fake with a scripted response queue, a credential drawer, and
/// a hook that snapshots the drawer on **every** write - the reader that runs
/// between writes.
struct FakeCap {
    requests: Mutex<Vec<Recorded>>,
    /// `(status, body)` per refresh, in order.
    responses: Mutex<Vec<(u16, String)>>,
    credentials: Mutex<HashMap<String, String>>,
    /// Every `credentials_set` call, as `(key, drawer snapshot after it)`.
    writes: Mutex<Vec<(String, HashMap<String, String>)>>,
    /// Every drawer state observed *before* a write lands.
    before_writes: Mutex<Vec<HashMap<String, String>>>,
    /// When true, every write fails (a full disk, a read-only home).
    fail_writes: bool,
    /// How long a refresh request blocks, so two callers overlap.
    delay: std::time::Duration,
}

impl FakeCap {
    fn new(responses: Vec<(u16, String)>) -> Self {
        FakeCap {
            requests: Mutex::new(Vec::new()),
            responses: Mutex::new(responses),
            credentials: Mutex::new(HashMap::new()),
            writes: Mutex::new(Vec::new()),
            before_writes: Mutex::new(Vec::new()),
            fail_writes: false,
            delay: std::time::Duration::ZERO,
        }
    }

    fn failing_writes() -> Self {
        FakeCap {
            fail_writes: true,
            ..FakeCap::new(vec![rotated("A2", Some("R2"))])
        }
    }

    fn slow(mut self, delay: std::time::Duration) -> Self {
        self.delay = delay;
        self
    }

    /// A drawer holding the pre-record three-key shape, expired - the state a
    /// user upgrading into this release actually has.
    fn with_legacy_login(self, refresh: &str) -> Self {
        {
            let mut drawer = self.credentials.lock().unwrap();
            drawer.insert("access".to_string(), "stale-access".to_string());
            drawer.insert("refresh".to_string(), refresh.to_string());
            drawer.insert("expires".to_string(), "0".to_string());
        }
        self
    }

    fn refresh_requests(&self) -> usize {
        self.requests
            .lock()
            .unwrap()
            .iter()
            .filter(|(body, _)| body.contains("grant_type=refresh_token"))
            .count()
    }

    fn drawer(&self) -> HashMap<String, String> {
        self.credentials.lock().unwrap().clone()
    }
}

impl ProviderCap for FakeCap {
    fn net_request(
        &self,
        _method: &str,
        _url: &str,
        headers: &[(&str, &str)],
        body: Option<&[u8]>,
    ) -> Result<u32, CapabilityError> {
        if !self.delay.is_zero() {
            std::thread::sleep(self.delay);
        }
        self.requests.lock().unwrap().push((
            String::from_utf8_lossy(body.unwrap_or_default()).into_owned(),
            headers
                .iter()
                .map(|(key, value)| (key.to_string(), value.to_string()))
                .collect(),
        ));
        Ok(1)
    }

    fn net_response_status(&self, _handle: u32) -> Result<u16, CapabilityError> {
        Ok(self
            .responses
            .lock()
            .unwrap()
            .first()
            .map(|(status, _)| *status)
            .unwrap_or(200))
    }

    fn net_read_body(&self, _handle: u32, _max: usize) -> Result<Option<Vec<u8>>, CapabilityError> {
        let mut responses = self.responses.lock().unwrap();
        match responses.first_mut() {
            Some((_, body)) if !body.is_empty() => {
                let chunk = std::mem::take(body).into_bytes();
                Ok(Some(chunk))
            }
            Some(_) => {
                responses.remove(0);
                Ok(None)
            }
            None => Ok(None),
        }
    }

    fn net_close_response(&self, _handle: u32) -> Result<(), CapabilityError> {
        Ok(())
    }

    fn credentials_get(&self, key: &str) -> Option<String> {
        self.credentials.lock().unwrap().get(key).cloned()
    }

    fn credentials_set(&self, key: &str, value: &str) -> Result<(), CapabilityError> {
        let mut drawer = self.credentials.lock().unwrap();
        self.before_writes.lock().unwrap().push(drawer.clone());
        if self.fail_writes {
            return Err(CapabilityError::Io("no space left on device".to_string()));
        }
        drawer.insert(key.to_string(), value.to_string());
        self.writes
            .lock()
            .unwrap()
            .push((key.to_string(), drawer.clone()));
        Ok(())
    }

    fn credentials_delete(&self, key: &str) -> Result<(), CapabilityError> {
        self.credentials.lock().unwrap().remove(key);
        Ok(())
    }
}

fn spec(name: &'static str) -> OAuthSpec {
    OAuthSpec {
        name,
        auth_endpoint: "https://auth.example.test/authorize",
        token_endpoint: "https://auth.example.test/token",
        revoke_endpoint: None,
        userinfo_endpoint: None,
        api_base: "https://api.example.test",
        client_id: "client-1",
        scope: "offline_access",
        extra_auth_params: &[],
        account: AccountStrategy::JwtClaim {
            claim: "claim",
            field: "account",
        },
    }
}

fn rotated(access: &str, refresh: Option<&str>) -> (u16, String) {
    let refresh = refresh
        .map(|token| format!(r#","refresh_token":"{token}""#))
        .unwrap_or_default();
    (
        200,
        format!(r#"{{"access_token":"{access}","expires_in":3600{refresh}}}"#),
    )
}

// Verifies: gh #633 §1 - THE defect. Two callers on one expired single-use
// refresh token perform exactly one exchange, and both receive the winner's
// access token. Before the single flight both POSTed, and the loser's
// `invalid_grant` purged what the winner had saved.
#[test]
fn two_concurrent_refreshes_produce_one_request() {
    let cap = Arc::new(
        FakeCap::new(vec![rotated("A2", Some("R2"))])
            .with_legacy_login("R1-two-concurrent")
            .slow(std::time::Duration::from_millis(150)),
    );
    let spec = Arc::new(spec("codex"));
    let start = Arc::new(std::sync::Barrier::new(2));
    let tokens: Vec<String> = (0..2)
        .map(|_| {
            let (cap, spec, start) = (cap.clone(), spec.clone(), start.clone());
            std::thread::spawn(move || {
                start.wait();
                lca_subscription::access_token(cap.as_ref(), spec.as_ref()).expect("refreshed")
            })
        })
        .collect::<Vec<_>>()
        .into_iter()
        .map(|handle| handle.join().expect("thread"))
        .collect();
    assert_eq!(
        cap.refresh_requests(),
        1,
        "exactly one refresh exchange, not one per caller"
    );
    assert_eq!(tokens, vec!["A2".to_string(), "A2".to_string()]);
    let stored = Credentials::load(cap.as_ref()).expect("record");
    assert_eq!(stored.access, "A2");
    assert_eq!(
        stored.refresh.as_deref(),
        Some("R2"),
        "the rotated refresh token is stored, so the loser cannot replay R1"
    );
}

// Verifies: gh #633 §1 - the torn read is impossible, not unlikely. The old
// shape wrote three keys; a reader landing between write one and write three
// saw a new access token beside the old refresh token. This asserts the
// replacement writes **one** key, and that every state a concurrent reader
// could have observed is wholly-old or wholly-new.
#[test]
fn a_rotated_credential_is_never_read_half_updated() {
    let cap = FakeCap::new(vec![rotated("A2", Some("R2"))]).with_legacy_login("R1-half-updated");
    let token =
        lca_subscription::access_token(&cap, &spec("codex")).expect("refreshed after rotation");
    assert_eq!(token, "A2");

    let writes = cap.writes.lock().unwrap();
    let record_writes: Vec<_> = writes.iter().filter(|(key, _)| key == "session").collect();
    assert_eq!(
        record_writes.len(),
        1,
        "one record write for the whole rotation (gh #722 adds claim writes): {writes:?}"
    );
    assert!(
        writes
            .iter()
            .all(|(key, _)| key == "session" || key == "refresh-claim"),
        "only the record and the claim key are written: {writes:?}"
    );

    // Every snapshot taken immediately before a write (the window a second
    // reader could observe) pairs an access token with the refresh token that
    // was valid at the same time.
    // The invariant: a *new* access token never appears beside an *old* refresh
    // token. Either nothing has rotated yet (the legacy trio, still wholly old)
    // or the record carries both halves of the rotation.
    let coherent = |drawer: &HashMap<String, String>| {
        let legacy_access = drawer.get("access").map(String::as_str);
        let record = drawer
            .get("session")
            .and_then(|text| serde_json::from_str::<serde_json::Value>(text).ok())
            .map(|json| {
                (
                    json.get("access")
                        .and_then(|value| value.as_str())
                        .unwrap_or_default()
                        .to_string(),
                    json.get("refresh")
                        .and_then(|value| value.as_str())
                        .unwrap_or_default()
                        .to_string(),
                )
            });
        match record {
            // Rotated: both halves are the new pair, and any legacy access left
            // behind is the superseded one.
            Some((access, refresh)) => {
                access == "A2"
                    && refresh == "R2"
                    && legacy_access.is_none_or(|access| access == "stale-access")
            }
            // Not rotated yet: the old trio, or nothing at all.
            None => legacy_access.is_none_or(|access| access == "stale-access"),
        }
    };
    for snapshot in cap.before_writes.lock().unwrap().iter() {
        assert!(
            coherent(snapshot),
            "a reader saw a half-rotated credential: {snapshot:?}"
        );
    }
    for (_, snapshot) in writes.iter() {
        assert!(
            coherent(snapshot),
            "a write left a mixed state: {snapshot:?}"
        );
    }
}

// Verifies: gh #633 §1 - a rotation that cannot be stored is loud. Silently
// continuing leaves the store holding a refresh token the server has already
// invalidated, and the user is logged out at the next expiry with no cause in
// the log.
#[test]
fn a_failed_store_write_does_not_silently_continue() {
    let cap = FakeCap::failing_writes().with_legacy_login("R1-failing-write");
    let err = lca_subscription::access_token(&cap, &spec("codex"))
        .expect_err("the rotation could not be stored, so the call cannot succeed");
    let text = err.0.clone();
    assert!(
        text.contains("could not be saved") && text.contains("run /login codex"),
        "the copy names what happened and what to do, got: {text}"
    );
    assert!(
        cap.drawer().contains_key("refresh"),
        "a failed write changes nothing: the old record is still there"
    );
}

// Verifies: gh #633 §1 - `logout` revokes the refresh token held in the
// **record**. Reading the old `refresh` key would find nothing there and skip
// the server-side revoke silently, which leaves a live token at the IdP after
// the user asked to sign out.
#[test]
fn logout_revokes_the_refresh_token_held_in_the_record() {
    let cap = FakeCap::new(Vec::new());
    Credentials {
        kind: lca_subscription::CredentialKind::OAuth,
        access: "A1".to_string(),
        refresh: Some("R1".to_string()),
        expires_at: 9_999_999_999,
    }
    .store(&cap)
    .expect("seed");
    let mut with_revoke = spec("codex");
    with_revoke.revoke_endpoint = Some("https://auth.example.test/revoke");
    assert_eq!(
        lca_subscription::run_logout(&cap, &with_revoke),
        lca_subscription::IdentityOutcome::Ok
    );
    let requests = cap.requests.lock().unwrap();
    assert_eq!(requests.len(), 1, "one revoke call: {requests:?}");
    assert!(
        requests[0].0.contains("token=R1"),
        "the revoke carries the record's refresh token: {}",
        requests[0].0
    );
    assert!(Credentials::load(&cap).is_none(), "the record is cleared");
}

// Verifies: gh #633 §2 - the kit's 401 recovery: a rejected access token is
// refreshed once and the request retried with the new bearer, and the second
// attempt succeeds.
#[test]
fn a_401_refreshes_once_and_retries_the_request() {
    let cap = FakeCap::new(vec![rotated("A2", Some("R2"))]);
    {
        let mut drawer = cap.credentials.lock().unwrap();
        drawer.insert(
            "session".to_string(),
            r#"{"access":"A1","refresh":"R1-401-retry","expires_at":99999999999}"#.to_string(),
        );
    }
    let spec = spec("codex");
    // The clock says A1 is fresh; the server disagrees. `force_refresh` is what
    // the retry rule calls, and it must not be gated on the clock.
    let sent = Arc::new(AtomicUsize::new(0));
    let opened: Result<&str, lca_protocol::StreamFailure> = lca_subscription::with_401_retry(
        "codex",
        Some("A1"),
        |bearer| {
            sent.fetch_add(1, Ordering::SeqCst);
            let bearer = bearer.expect("a bearer is sent");
            if bearer == "A1" {
                Err(lca_subscription::AttemptFailure::answered(
                    401,
                    lca_protocol::StreamFailure {
                        message: "provider returned HTTP 401".to_string(),
                        class: "auth",
                        retryable: false,
                    },
                ))
            } else {
                Ok("driver")
            }
        },
        || lca_subscription::force_refresh(&cap, &spec),
    );
    assert_eq!(opened.expect("retried with the new bearer"), "driver");
    assert_eq!(sent.load(Ordering::SeqCst), 2, "the request was sent twice");
    assert_eq!(cap.refresh_requests(), 1, "one refresh, not a loop");
    let stored = Credentials::load(&cap).expect("record");
    assert_eq!(stored.access, "A2");
    assert_eq!(stored.refresh.as_deref(), Some("R2"));
}

// Verifies: gh #633 §1 - RFC 6749 §6: a refresh reply that omits
// `refresh_token` keeps the stored one. Treating the absence as an error is
// what made kimi-coding re-POST a consumed token and log the user out.
#[test]
fn a_refresh_that_omits_the_refresh_token_keeps_the_stored_one() {
    let cap = FakeCap::new(vec![rotated("A2", None)]).with_legacy_login("R1-omit-refresh");
    let token = lca_subscription::access_token(&cap, &spec("codex")).expect("refreshed");
    assert_eq!(token, "A2");
    let stored = Credentials::load(&cap).expect("record");
    assert_eq!(
        stored.refresh.as_deref(),
        Some("R1-omit-refresh"),
        "the old refresh token is still the only one the server knows"
    );
}

// Verifies: gh #633 §1 - a caller that arrives after the flight completed
// reads the record and does not refresh again, which is what makes the flight
// a rotation guard rather than a rate limit.
#[test]
fn a_caller_after_the_flight_reads_the_store_instead_of_refreshing() {
    let cap = FakeCap::new(vec![rotated("A2", Some("R2"))]).with_legacy_login("R1-after-flight");
    let spec = spec("codex");
    assert_eq!(
        lca_subscription::access_token(&cap, &spec).expect("first"),
        "A2"
    );
    assert_eq!(
        lca_subscription::access_token(&cap, &spec).expect("second"),
        "A2"
    );
    assert_eq!(
        cap.refresh_requests(),
        1,
        "the fresh record short-circuits the second call"
    );
}
