//! Gh #650: the single flight is keyed by the credential, not the provider.
//!
//! `single_flight` dedupes concurrent refreshes of the **same** single-use
//! refresh token. Keying it by provider name alone made every login under one
//! provider share a flight, so parallel `cargo test` antigravity oauth rows
//! joined whichever refresh happened to be leader and inherited its outcome
//! (including the revoked-grant row's `invalid_grant`). These rows run in one
//! process: two credentials under one provider must stay separate, while two
//! callers for one credential still exchange once.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code: a panic here is a failed assertion.
use std::collections::HashMap;
use std::sync::{Arc, Barrier, Mutex};
use std::time::Duration;

use lca_protocol::{CapabilityError, ProviderCap};
use lca_subscription::{AccountStrategy, Credentials, OAuthSpec};

/// A capability fake holding one expired legacy credential and one scripted
/// refresh reply; `delay` keeps the exchange in flight long enough for the
/// parallel caller to arrive.
struct FlightCap {
    credentials: Mutex<HashMap<String, String>>,
    requests: Mutex<usize>,
    response: Mutex<Option<String>>,
    delay: Duration,
}

impl FlightCap {
    fn expired(refresh: &str, new_access: &str, delay: Duration) -> Self {
        let credentials = HashMap::from([
            ("access".to_string(), "stale-access".to_string()),
            ("refresh".to_string(), refresh.to_string()),
            ("expires".to_string(), "0".to_string()),
        ]);
        let response = format!(
            r#"{{"access_token":"{new_access}","refresh_token":"rotated-{new_access}","expires_in":3600}}"#
        );
        Self {
            credentials: Mutex::new(credentials),
            requests: Mutex::new(0),
            response: Mutex::new(Some(response)),
            delay,
        }
    }

    fn requests(&self) -> usize {
        *self.requests.lock().unwrap()
    }
}

impl ProviderCap for FlightCap {
    fn net_request(
        &self,
        _method: &str,
        _url: &str,
        _headers: &[(&str, &str)],
        _body: Option<&[u8]>,
    ) -> Result<u32, CapabilityError> {
        *self.requests.lock().unwrap() += 1;
        std::thread::sleep(self.delay);
        Ok(1)
    }

    fn net_response_status(&self, _handle: u32) -> Result<u16, CapabilityError> {
        Ok(200)
    }

    fn net_read_body(&self, _handle: u32, _max: usize) -> Result<Option<Vec<u8>>, CapabilityError> {
        Ok(self.response.lock().unwrap().take().map(String::into_bytes))
    }

    fn net_close_response(&self, _handle: u32) -> Result<(), CapabilityError> {
        Ok(())
    }

    fn credentials_get(&self, key: &str) -> Option<String> {
        self.credentials.lock().unwrap().get(key).cloned()
    }

    fn credentials_set(&self, key: &str, value: &str) -> Result<(), CapabilityError> {
        self.credentials
            .lock()
            .unwrap()
            .insert(key.to_string(), value.to_string());
        Ok(())
    }

    fn credentials_delete(&self, key: &str) -> Result<(), CapabilityError> {
        self.credentials.lock().unwrap().remove(key);
        Ok(())
    }
}

fn spec() -> OAuthSpec {
    OAuthSpec {
        name: "shared-provider",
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

// Verifies: gh #650 - two credentials under one provider exchange separately
// and each caller receives its own refreshed token.
#[test]
fn concurrent_refreshes_for_two_credentials_under_one_provider_stay_separate() {
    let delay = Duration::from_millis(150);
    let cap_a = Arc::new(FlightCap::expired("refresh-a", "access-a", delay));
    let cap_b = Arc::new(FlightCap::expired("refresh-b", "access-b", delay));
    let start = Arc::new(Barrier::new(2));
    let spawn = |cap: Arc<FlightCap>| {
        let start = start.clone();
        std::thread::spawn(move || {
            let spec = spec();
            start.wait();
            lca_subscription::access_token(cap.as_ref(), &spec).expect("refreshed")
        })
    };
    let a = spawn(cap_a.clone());
    let b = spawn(cap_b.clone());
    assert_eq!(a.join().expect("thread"), "access-a");
    assert_eq!(b.join().expect("thread"), "access-b");
    assert_eq!(cap_a.requests(), 1, "credential A exchanged once");
    assert_eq!(cap_b.requests(), 1, "credential B exchanged once");
    assert_eq!(
        Credentials::load(cap_a.as_ref()).expect("record A").access,
        "access-a"
    );
    assert_eq!(
        Credentials::load(cap_b.as_ref()).expect("record B").access,
        "access-b"
    );
}

// Verifies: gh #650 - the same credential still shares one in-flight exchange.
#[test]
fn concurrent_refreshes_for_one_credential_share_one_exchange() {
    let cap = Arc::new(FlightCap::expired(
        "one-refresh",
        "shared-access",
        Duration::from_millis(150),
    ));
    let start = Arc::new(Barrier::new(2));
    let spawn = || {
        let cap = cap.clone();
        let start = start.clone();
        std::thread::spawn(move || {
            let spec = spec();
            start.wait();
            lca_subscription::access_token(cap.as_ref(), &spec).expect("refreshed")
        })
    };
    let a = spawn();
    let b = spawn();
    assert_eq!(a.join().expect("thread"), "shared-access");
    assert_eq!(b.join().expect("thread"), "shared-access");
    assert_eq!(
        cap.requests(),
        1,
        "one exchange for one credential in flight"
    );
    assert_eq!(
        Credentials::load(cap.as_ref()).expect("record").access,
        "shared-access"
    );
}
