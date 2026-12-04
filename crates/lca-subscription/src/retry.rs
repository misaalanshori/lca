use lca_protocol::StreamFailure;

use crate::IdentityFailure;

/// One request attempt that failed before a stream existed, re-exported from
/// `lca-protocol` so a caller of the rule does not need two imports.
pub use lca_protocol::AttemptFailure;

/// Send a request, refreshing once if the bearer is rejected with a 401.
///
/// `bearer` is `Some` only for a credential a refresh can replace: an access
/// token from a refreshable login. An API key passes `None` (a key cannot be
/// refreshed), and so does a keyless endpoint; a 401 then surfaces as it
/// arrived.
///
/// `attempt` performs one request and returns the driver built on success.
///
/// `refresh` performs the single refresh (through the provider's own
/// single-flight, so concurrent callers share one exchange) and returns the new
/// bearer.
pub fn with_401_retry<D>(
    provider: &str,
    bearer: Option<&str>,
    attempt: impl Fn(Option<&str>) -> Result<D, AttemptFailure>,
    refresh: impl FnOnce() -> Result<String, IdentityFailure>,
) -> Result<D, StreamFailure> {
    match attempt(bearer) {
        Ok(driver) => Ok(driver),
        Err(first) => {
            // Only a 401 with a refreshable bearer is an expiry signal.
            let rejected = first.status == Some(401) && bearer.is_some();
            if !rejected {
                return Err(first.failure);
            }
            let token = refresh().map_err(StreamFailure::from)?;
            match attempt(Some(&token)) {
                Ok(driver) => Ok(driver),
                // The refresh worked and the request was still refused: the
                // login is not the problem, and deleting it would be a lie.
                Err(second) if second.status == Some(401) => {
                    Err(sign_in_again(provider, &second.failure))
                }
                Err(second) => Err(second.failure),
            }
        }
    }
}

/// The failure shown when a freshly minted access token is refused as well.
fn sign_in_again(provider: &str, second: &StreamFailure) -> StreamFailure {
    StreamFailure {
        message: format!(
            "{provider} rejected a freshly refreshed login; run /login {provider} to sign in \
             again (your stored login is kept). The provider said: {}",
            second.message
        ),
        class: "auth",
        retryable: false,
    }
}

#[cfg(test)]
// Test code: a panic here is a failed assertion.
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use std::cell::{Cell, RefCell};

    use super::*;

    fn failure(status: u16) -> StreamFailure {
        StreamFailure {
            message: format!("provider returned HTTP {status}"),
            class: if status == 401 { "auth" } else { "invalid" },
            retryable: false,
        }
    }

    #[test]
    fn a_401_refreshes_and_retries_exactly_once() {
        let sent: RefCell<Vec<Option<String>>> = RefCell::new(Vec::new());
        let refreshes = Cell::new(0);
        let result: Result<&str, StreamFailure> = with_401_retry(
            "acme",
            Some("old"),
            |bearer| {
                sent.borrow_mut().push(bearer.map(str::to_string));
                if sent.borrow().len() == 1 {
                    Err(AttemptFailure::answered(401, failure(401)))
                } else {
                    Ok("driver")
                }
            },
            || {
                refreshes.set(refreshes.get() + 1);
                Ok("new".to_string())
            },
        );
        assert_eq!(result.expect("retried"), "driver");
        assert_eq!(refreshes.get(), 1, "exactly one refresh");
        assert_eq!(
            sent.borrow().as_slice(),
            [Some("old".to_string()), Some("new".to_string())],
            "the retry carries the refreshed token"
        );
    }

    #[test]
    fn a_second_401_asks_the_user_to_sign_in_again_and_keeps_the_credential() {
        let refreshes = Cell::new(0);
        let err = with_401_retry::<()>(
            "acme",
            Some("old"),
            |_| Err(AttemptFailure::answered(401, failure(401))),
            || {
                refreshes.set(refreshes.get() + 1);
                Ok("new".to_string())
            },
        )
        .expect_err("still refused");
        assert_eq!(refreshes.get(), 1, "one refresh, not a loop");
        assert_eq!(err.class, "auth");
        assert!(!err.retryable);
        assert!(
            err.message.contains("/login acme") && err.message.contains("kept"),
            "the copy says what to do and that nothing was deleted, got: {}",
            err.message
        );
    }

    #[test]
    fn a_401_on_an_unauthenticated_endpoint_does_not_refresh() {
        let refreshes = Cell::new(0);
        let err = with_401_retry::<()>(
            "local",
            None,
            |_| Err(AttemptFailure::answered(401, failure(401))),
            || {
                refreshes.set(refreshes.get() + 1);
                Ok("unused".to_string())
            },
        )
        .expect_err("surfaced");
        assert_eq!(
            refreshes.get(),
            0,
            "a keyless endpoint has nothing to refresh"
        );
        assert_eq!(err.message, "provider returned HTTP 401");
    }

    #[test]
    fn a_non_401_failure_is_surfaced_without_refreshing() {
        let refreshes = Cell::new(0);
        for status in [400u16, 403, 429, 500, 503] {
            let err = with_401_retry::<()>(
                "acme",
                Some("old"),
                |_| Err(AttemptFailure::answered(status, failure(status))),
                || {
                    refreshes.set(refreshes.get() + 1);
                    Ok("new".to_string())
                },
            )
            .expect_err("surfaced");
            assert_eq!(err.message, format!("provider returned HTTP {status}"));
        }
        assert_eq!(refreshes.get(), 0, "only a 401 refreshes");
    }

    #[test]
    fn a_transport_failure_is_surfaced_without_refreshing() {
        let refreshes = Cell::new(0);
        let err = with_401_retry::<()>(
            "acme",
            Some("old"),
            |_| Err(AttemptFailure::transport(failure(500))),
            || {
                refreshes.set(refreshes.get() + 1);
                Ok("new".to_string())
            },
        )
        .expect_err("surfaced");
        assert_eq!(err.message, "provider returned HTTP 500");
        assert_eq!(refreshes.get(), 0);
    }

    #[test]
    fn a_failed_refresh_surfaces_its_own_error() {
        let err = with_401_retry::<()>(
            "acme",
            Some("old"),
            |_| Err(AttemptFailure::answered(401, failure(401))),
            || {
                Err(IdentityFailure(
                    "the session has expired; run /login acme".into(),
                ))
            },
        )
        .expect_err("refresh failed");
        assert!(
            err.message.contains("run /login acme"),
            "the refresh's own copy wins, got: {}",
            err.message
        );
    }

    #[test]
    fn a_retry_that_fails_for_another_reason_surfaces_that_reason() {
        let calls = Cell::new(0);
        let err = with_401_retry::<()>(
            "acme",
            Some("old"),
            |_| {
                calls.set(calls.get() + 1);
                if calls.get() == 1 {
                    Err(AttemptFailure::answered(401, failure(401)))
                } else {
                    Err(AttemptFailure::answered(503, failure(503)))
                }
            },
            || Ok("new".to_string()),
        )
        .expect_err("surfaced");
        assert_eq!(calls.get(), 2);
        assert_eq!(
            err.message, "provider returned HTTP 503",
            "the second attempt's own failure is the news"
        );
    }
}
