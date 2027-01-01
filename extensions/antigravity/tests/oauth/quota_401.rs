//! Gh #722 quota-401 rows for the Antigravity extension; split from
//! `oauth.rs` for the 1,200-line file ceiling.
//!
//! Verifies: a quota 401 keeps a login another process replaced, and clears
//! one nobody replaced.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code: a panic here is a failed assertion.

use super::{mock_server, record, sandbox};

// Verifies: gh #722 - a 401 on the quota address does not purge a login
// that another process replaced while the request was in flight.
#[test]
fn a_quota_401_keeps_a_login_another_process_replaced() {
    let mock = mock_server();
    let cap = sandbox("quota-401-replaced", &mock);
    lca_subscription::Credentials {
        access: "quota-stale".to_string(),
        refresh: Some("quota-stale-refresh".to_string()),
        expires_at: 9_999_999_999,
        ..Default::default()
    }
    .store(cap.as_ref())
    .expect("seed");
    let for_hook = cap.clone();
    mock.on_request("retrieveUserQuotaSummary", move || {
        lca_subscription::Credentials {
            access: "quota-new".to_string(),
            refresh: Some("quota-new-refresh".to_string()),
            expires_at: 9_999_999_999,
            ..Default::default()
        }
        .store(for_hook.as_ref())
        .expect("another process replaces the login");
    });
    mock.fail_once(
        "retrieveUserQuotaSummary",
        401,
        Some(r#"{"error":{"message":"Request had invalid credentials."}}"#),
    );
    let err = antigravity::run_usage(cap.as_ref()).expect_err("quota 401 fails");
    assert!(err.0.contains("quota summary failed"), "{err:?}");
    let replaced = record(&cap).expect("the replaced login survives");
    assert_eq!(replaced.access, "quota-new");
}

// Verifies: gh #722 - a 401 on the quota address clears the login when
// nobody replaced it.
#[test]
fn a_quota_401_clears_a_login_nobody_replaced() {
    let mock = mock_server();
    let cap = sandbox("quota-401-revoked", &mock);
    lca_subscription::Credentials {
        access: "quota-revoked".to_string(),
        refresh: Some("quota-revoked-refresh".to_string()),
        expires_at: 9_999_999_999,
        ..Default::default()
    }
    .store(cap.as_ref())
    .expect("seed");
    mock.fail_once(
        "retrieveUserQuotaSummary",
        401,
        Some(r#"{"error":{"message":"Request had invalid credentials."}}"#),
    );
    let err = antigravity::run_usage(cap.as_ref()).expect_err("quota 401 fails");
    assert!(err.0.contains("quota summary failed"), "{err:?}");
    assert!(
        record(&cap).is_none(),
        "the rejected login is cleared when nobody replaced it"
    );
}
