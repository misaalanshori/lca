//! Gh #722: two processes renewing one login send the refresh token once; a
//! rejected refresh keeps a login another process renewed; a revoked login is
//! still cleared; an abandoned claim expires and does not block renewal.
//!
//! Verifies: gh #722's four regression rows.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Barrier, Mutex};
use std::time::{Duration, Instant};

use lca_protocol::{CapabilityError, ProviderCap};
use lca_subscription::{AccountStrategy, Credentials, OAuthSpec};

struct FakeCap {
    credentials: Mutex<HashMap<String, String>>,
    requests: Mutex<Vec<String>>,
    responses: Mutex<Vec<(u16, String)>>,
    on_request: Mutex<Option<HashMap<String, String>>>,
    delay: Duration,
    cancelled: AtomicBool,
}

impl FakeCap {
    fn expired(refresh: &str, responses: Vec<(u16, String)>, delay: Duration) -> Self {
        let credentials = HashMap::from([(
            "session".to_string(),
            format!(
                r#"{{"access":"stale-access","refresh":"{refresh}","expires_at":0,"kind":"oauth"}}"#
            ),
        )]);
        FakeCap {
            credentials: Mutex::new(credentials),
            requests: Mutex::new(Vec::new()),
            responses: Mutex::new(responses),
            on_request: Mutex::new(None),
            delay,
            cancelled: AtomicBool::new(false),
        }
    }

    fn cancel(&self) {
        self.cancelled.store(true, Ordering::SeqCst);
    }

    fn requests(&self) -> usize {
        self.requests.lock().expect("requests").len()
    }

    fn seed(&self, key: &str, value: &str) {
        self.credentials
            .lock()
            .expect("credentials")
            .insert(key.to_string(), value.to_string());
    }

    /// Replace the stored record as another process would, during the request.
    fn rotate_during_request(&self, access: &str, refresh: &str) {
        let record = format!(
            r#"{{"access":"{access}","refresh":"{refresh}","expires_at":{}, "kind":"oauth"}}"#,
            9_999_999_999u64
        );
        *self.on_request.lock().expect("hook") = Some(HashMap::from([
            ("session".to_string(), record),
            ("refresh-claim".to_string(), String::new()),
        ]));
    }
}

impl ProviderCap for FakeCap {
    fn net_request(
        &self,
        _method: &str,
        _url: &str,
        _headers: &[(&str, &str)],
        body: Option<&[u8]>,
    ) -> Result<u32, CapabilityError> {
        if !self.delay.is_zero() {
            std::thread::sleep(self.delay);
        }
        self.requests
            .lock()
            .expect("requests")
            .push(String::from_utf8_lossy(body.unwrap_or_default()).into_owned());
        if let Some(hook) = self.on_request.lock().expect("hook").take() {
            let mut credentials = self.credentials.lock().expect("credentials");
            for (key, value) in hook {
                if key == "refresh-claim" {
                    credentials.remove(&key);
                } else {
                    credentials.insert(key, value);
                }
            }
        }
        Ok(1)
    }

    fn net_response_status(&self, _handle: u32) -> Result<u16, CapabilityError> {
        Ok(self
            .responses
            .lock()
            .expect("responses")
            .first()
            .map(|(status, _)| *status)
            .unwrap_or(200))
    }

    fn net_read_body(&self, _handle: u32, _max: usize) -> Result<Option<Vec<u8>>, CapabilityError> {
        let mut responses = self.responses.lock().expect("responses");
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

    fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::SeqCst)
    }

    fn credentials_get(&self, key: &str) -> Option<String> {
        self.credentials
            .lock()
            .expect("credentials")
            .get(key)
            .cloned()
    }

    fn credentials_set(&self, key: &str, value: &str) -> Result<(), CapabilityError> {
        self.credentials
            .lock()
            .expect("credentials")
            .insert(key.to_string(), value.to_string());
        Ok(())
    }

    fn credentials_delete(&self, key: &str) -> Result<(), CapabilityError> {
        self.credentials.lock().expect("credentials").remove(key);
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

fn rotated() -> (u16, String) {
    (
        200,
        r#"{"access_token":"A2","refresh_token":"R2","expires_in":3600}"#.to_string(),
    )
}

fn invalid_grant() -> (u16, String) {
    (400, r#"{"error":"invalid_grant"}"#.to_string())
}

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

// Verifies: gh #722 - two callers with distinct provider names over one store
// (standing for two processes) send the refresh token once and share the result.
#[test]
fn two_processes_renewing_at_once_send_the_refresh_token_once() {
    let cap = Arc::new(FakeCap::expired(
        "R1",
        vec![rotated()],
        Duration::from_millis(300),
    ));
    let specs = [spec("proc-a"), spec("proc-b")];
    let barrier = Arc::new(Barrier::new(2));
    let handles: Vec<_> = specs
        .into_iter()
        .map(|spec| {
            let cap = cap.clone();
            let barrier = barrier.clone();
            std::thread::spawn(move || {
                barrier.wait();
                lca_subscription::access_token(cap.as_ref(), &spec).expect("renewed")
            })
        })
        .collect();
    let tokens: Vec<String> = handles
        .into_iter()
        .map(|handle| handle.join().expect("thread"))
        .collect();
    assert_eq!(cap.requests(), 1, "the server saw one refresh request");
    assert_eq!(tokens, vec!["A2".to_string(), "A2".to_string()]);
    let stored = Credentials::load(cap.as_ref()).expect("record");
    assert_eq!(stored.access, "A2");
    assert_eq!(stored.refresh.as_deref(), Some("R2"));
}

// Verifies: gh #722 - an invalid_grant keeps a login another process saved
// during the request, and returns its access token.
#[test]
fn a_rejected_refresh_keeps_a_login_another_process_renewed() {
    let cap = Arc::new(FakeCap::expired(
        "R1",
        vec![invalid_grant()],
        Duration::ZERO,
    ));
    cap.rotate_during_request("A2", "R2");
    let token = lca_subscription::access_token(cap.as_ref(), &spec("codex"))
        .expect("the renewed login answers");
    assert_eq!(token, "A2");
    let stored = Credentials::load(cap.as_ref()).expect("record survives");
    assert_eq!(stored.refresh.as_deref(), Some("R2"));
    assert_eq!(stored.access, "A2");
}

// Verifies: gh #722 - an invalid_grant with an unchanged record still clears
// the login within 3 seconds and names /login.
#[test]
fn a_revoked_login_is_still_cleared() {
    let cap = Arc::new(FakeCap::expired(
        "R1-revoked",
        vec![invalid_grant()],
        Duration::ZERO,
    ));
    let started = Instant::now();
    let err = lca_subscription::access_token(cap.as_ref(), &spec("codex"))
        .expect_err("a revoked login fails");
    assert!(err.0.contains("/login codex"), "{err:?}");
    assert!(
        started.elapsed() < Duration::from_secs(3),
        "cleared within 3 seconds: {:?}",
        started.elapsed()
    );
    assert!(
        Credentials::load(cap.as_ref()).is_none(),
        "the revoked login is gone"
    );
}

// Verifies: gh #722 - a claim left by a dead process runs out and renewal
// waits for it, not before.
#[test]
fn an_abandoned_claim_expires() {
    let cap = Arc::new(FakeCap::expired("R1", vec![rotated()], Duration::ZERO));
    let until = now_ms() + 1_000;
    cap.seed(
        "refresh-claim",
        &format!(r#"{{"owner":"dead-process","until":{until}}}"#),
    );
    let started = Instant::now();
    let token = lca_subscription::access_token(cap.as_ref(), &spec("codex")).expect("renewed");
    assert_eq!(token, "A2");
    assert!(
        started.elapsed() >= Duration::from_millis(900),
        "the renewal waited for the abandoned claim: {:?}",
        started.elapsed()
    );
    assert_eq!(cap.requests(), 1);
}

// Verifies: gh #722 - cancelling while another process's claim is waited on
// returns at once with the cancellation message and deletes nothing.
#[test]
fn a_cancel_while_waiting_returns_at_once_and_deletes_nothing() {
    let cap = Arc::new(FakeCap::expired("R1", vec![], Duration::ZERO));
    cap.seed(
        "refresh-claim",
        &format!(r#"{{"owner":"other","until":{}}}"#, now_ms() + 14_000),
    );
    let started = Instant::now();
    std::thread::spawn({
        let cap = cap.clone();
        move || {
            std::thread::sleep(Duration::from_millis(200));
            cap.cancel();
        }
    });
    let err = lca_subscription::access_token(cap.as_ref(), &spec("codex")).expect_err("cancelled");
    assert!(
        err.0
            .contains("cancelled while another LCA process renewed"),
        "{err:?}"
    );
    assert!(started.elapsed() < Duration::from_secs(2));
    assert!(Credentials::load(cap.as_ref()).is_some() && cap.requests() == 0);
}

// Verifies: gh #722 - clearing a login also removes the refresh claim.
#[test]
fn clearing_a_login_removes_its_claim() {
    let cap = FakeCap::expired("R1", vec![], Duration::ZERO);
    cap.seed("refresh-claim", r#"{"owner":"dead","until":1}"#);
    Credentials::clear(&cap);
    assert!(cap.credentials_get("refresh-claim").is_none());
}
