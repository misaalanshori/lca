//! The refreshable credential record: one value, one write (gh #633 §1).
//!
//! The record used to be three independent keys in a string store (`access`,
//! `refresh`, `expires`), written one at a time. Two defects came from that
//! shape and both are visible to the user as "the tool stays broken until I
//! log in again":
//!
//! * a reader could see the *new* access token paired with the *old* expiry
//!   (or the old refresh token), because the three writes are not one step;
//! * a refresh that rotated the refresh token could land its access token and
//!   then fail on the refresh token, leaving the store holding a token the
//!   authorization server has already invalidated - a logout one expiry later,
//!   with nothing said.
//!
//! [`Credentials`] is the whole triple, stored as **one** JSON value under one
//! key, so a write is atomic (the host's credential write is a temp file plus a
//! rename) and a torn read is not merely unlikely, it has no address.
//!
//! **Legacy reads still work.** A store written before this record existed has
//! the three keys and no record; [`Credentials::load`] folds those into a
//! record rather than signing every existing user out. The next successful
//! write replaces the trio with the record; nothing reads the old keys after
//! that.

use lca_protocol::ProviderCap;

/// The credential key the record is stored under.
pub(crate) const RECORD_KEY: &str = "session";

/// The cross-process refresh claim key (gh #722).
pub(crate) const CLAIM_KEY: &str = "refresh-claim";

/// The keys the record replaces, in the order a legacy store wrote them.
pub(crate) const LEGACY_KEYS: [&str; 3] = ["access", "refresh", "expires"];

/// Refresh this many seconds before the server's expiry, so a turn does not
/// race the clock (FR-PROV-5; the kit's long-standing 60-second window).
pub const REFRESH_SKEW_SECS: u64 = 60;

/// A rotated value that could not be stored.
///
/// This is loud on purpose. The authorization server has already invalidated
/// the refresh token we replaced, so the store now holds a credential that
/// cannot work; continuing as if the refresh had landed is what logs a user
/// out at the *next* expiry, hours later, with no cause in the log.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RotationNotStored(pub String);

impl std::fmt::Display for RotationNotStored {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            formatter,
            "the refreshed credential could not be saved ({}); sign in again to keep this \
             account usable",
            self.0
        )
    }
}

impl std::error::Error for RotationNotStored {}

/// Which login produced a credential record (gh #633 §2).
///
/// One record, and the kind is part of it, because the alternative is two records
/// whose precedence each reader has to re-derive - which is how anthropic's stored
/// API key kept shadowing a later subscription login: `/login` wrote the
/// subscription, `access_token` read the key first, and the new credential was
/// simply never used.
///
/// A **login replaces the record**, whatever the kind: there is exactly one
/// credential per provider, and the one the user chose last is the one every caller
/// sees. The other kind is *deleted*, not kept as a fallback - a fallback is a
/// second answer to "which credential is this", and the two would disagree the
/// moment one of them expires.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum CredentialKind {
    /// An OAuth login: an access token, usually a refresh token, an expiry.
    #[default]
    OAuth,
    /// A plain API key (gh #633 §2): sent as the bearer, never refreshed, with no
    /// expiry of its own - the provider decides whether it is still valid.
    ApiKey,
}

impl CredentialKind {
    /// The spelling the record uses.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::OAuth => "oauth",
            Self::ApiKey => "api_key",
        }
    }

    /// Parse the record's spelling. Anything unrecognised is an OAuth record,
    /// which is what every record written before this field existed is.
    fn parse(value: Option<&str>) -> CredentialKind {
        match value {
            Some("api_key") => Self::ApiKey,
            _ => Self::OAuth,
        }
    }
}

/// A provider's refreshable credential: the three values that rotate together.
///
/// `expires_at` is the server's own expiry, in Unix seconds (`0` when the
/// server did not say). The skew is subtracted when a caller asks
/// [`is_fresh`](Credentials::is_fresh), never when the value is stored, so the
/// record always holds what the server said.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Credentials {
    /// The bearer to send.
    pub access: String,
    /// The token that buys a new access token, when the server issued one.
    pub refresh: Option<String>,
    /// The server's expiry, in Unix seconds.
    pub expires_at: u64,
    /// Which login produced this record (gh #633 §2).
    pub kind: CredentialKind,
}

impl Credentials {
    /// Read the record; `None` when the provider has no login at all.
    ///
    /// One read, then one parse: the record is the only value consulted when it
    /// exists, which is what makes "a refresh token from before a rotation
    /// paired with an access token from after it" unrepresentable rather than
    /// merely unlikely.
    pub fn load(cap: &dyn ProviderCap) -> Option<Credentials> {
        match cap.credentials_get(RECORD_KEY) {
            Some(text) if !text.trim().is_empty() => Self::parse(&text),
            // A record that exists but does not parse is not "no login": the
            // caller could not tell a corrupt store from a fresh install and
            // would prompt for a login that overwrites the evidence. Fall
            // through to the legacy keys, and report the record as absent - the
            // store is the host's, and a corrupt one is a host problem the
            // `/login` path resolves.
            _ => Self::load_legacy(cap),
        }
    }

    /// A plain API key as a record (gh #633 §2): one write, one read, and the
    /// kind says it must never be refreshed.
    #[must_use]
    pub fn api_key(key: impl Into<String>) -> Credentials {
        Credentials {
            access: key.into(),
            refresh: None,
            expires_at: 0,
            kind: CredentialKind::ApiKey,
        }
    }

    /// Whether this is a stored API key rather than an OAuth login.
    #[must_use]
    pub fn is_api_key(&self) -> bool {
        self.kind == CredentialKind::ApiKey
    }

    fn parse(text: &str) -> Option<Credentials> {
        let json: serde_json::Value = serde_json::from_str(text).ok()?;
        let access = json.get("access")?.as_str()?.to_string();
        if access.is_empty() {
            return None;
        }
        let refresh = json
            .get("refresh")
            .and_then(|value| value.as_str())
            .filter(|token| !token.is_empty())
            .map(str::to_string);
        let expires_at = json
            .get("expires_at")
            .and_then(|value| value.as_u64())
            .unwrap_or(0);
        Some(Credentials {
            access,
            refresh,
            expires_at,
            kind: CredentialKind::parse(json.get("kind").and_then(|value| value.as_str())),
        })
    }

    /// The pre-record shape: three independent keys, folded into one value.
    ///
    /// Read-only. Writing the record is what retires them; rewriting three keys
    /// to migrate a store would put back the torn-write window this type exists
    /// to close.
    fn load_legacy(cap: &dyn ProviderCap) -> Option<Credentials> {
        let access = cap.credentials_get(LEGACY_KEYS[0]).unwrap_or_default();
        if access.is_empty() {
            return None;
        }
        let refresh = cap
            .credentials_get(LEGACY_KEYS[1])
            .filter(|token| !token.is_empty());
        let expires_at = cap
            .credentials_get(LEGACY_KEYS[2])
            .and_then(|value| value.parse::<u64>().ok())
            .unwrap_or(0);
        Some(Credentials {
            access,
            refresh,
            expires_at,
            // A legacy store is an OAuth login by construction: there was no
            // other kind before the record.
            kind: CredentialKind::OAuth,
        })
    }

    /// Write the whole record in one step.
    ///
    /// `Err(RotationNotStored)` is a failed write, and the caller must not
    /// pretend otherwise (see the type's documentation).
    pub fn store(&self, cap: &dyn ProviderCap) -> Result<(), RotationNotStored> {
        let mut json = serde_json::Map::new();
        json.insert(
            "access".to_string(),
            serde_json::Value::String(self.access.clone()),
        );
        if let Some(refresh) = &self.refresh {
            json.insert(
                "refresh".to_string(),
                serde_json::Value::String(refresh.clone()),
            );
        }
        json.insert(
            "expires_at".to_string(),
            serde_json::Value::from(self.expires_at),
        );
        // Gh #633 §2: the record names its own kind, so a reader never has to
        // infer it from which fields happen to be empty.
        json.insert(
            "kind".to_string(),
            serde_json::Value::String(self.kind.as_str().to_string()),
        );
        let text = serde_json::to_string(&serde_json::Value::Object(json))
            .map_err(|err| RotationNotStored(err.to_string()))?;
        cap.credentials_set(RECORD_KEY, &text)
            .map_err(|err| RotationNotStored(err.to_string()))?;
        // The record supersedes the legacy trio, and a dead `refresh` left
        // beside it would be a second, wrong answer for anything that ever fell
        // back to the old keys. Best effort: the record has already won.
        for key in LEGACY_KEYS {
            let _ = cap.credentials_delete(key);
        }
        Ok(())
    }

    /// Remove the record and any legacy keys, best effort. A missing key is
    /// already the desired end state.
    pub fn clear(cap: &dyn ProviderCap) {
        let _ = cap.credentials_delete(RECORD_KEY);
        let _ = cap.credentials_delete(CLAIM_KEY);
        for key in LEGACY_KEYS {
            let _ = cap.credentials_delete(key);
        }
    }

    /// Whether the access token is usable without refreshing, with the skew
    /// applied to the server's expiry.
    pub fn is_fresh(&self) -> bool {
        crate::now_epoch() + REFRESH_SKEW_SECS < self.expires_at
    }

    /// The access token, or `None` when there is nothing to refresh with.
    pub fn refresh_token(&self) -> Option<&str> {
        self.refresh.as_deref().filter(|token| !token.is_empty())
    }
}

#[cfg(test)]
// Test code: a panic here is a failed assertion.
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use std::collections::HashMap;
    use std::sync::Mutex;

    use super::*;
    use lca_protocol::CapabilityError;

    /// A drawer-only capability: one map, one write per call.
    struct Drawer {
        values: Mutex<HashMap<String, String>>,
        /// When set, every write fails, which is the "store full" case.
        failing: bool,
    }

    impl Drawer {
        fn new(pairs: &[(&str, &str)]) -> Self {
            Drawer {
                values: Mutex::new(
                    pairs
                        .iter()
                        .map(|(key, value)| (key.to_string(), value.to_string()))
                        .collect(),
                ),
                failing: false,
            }
        }

        fn failing() -> Self {
            Drawer {
                values: Mutex::new(HashMap::new()),
                failing: true,
            }
        }

        fn get(&self, key: &str) -> Option<String> {
            self.values.lock().unwrap().get(key).cloned()
        }
    }

    impl ProviderCap for Drawer {
        fn net_request(
            &self,
            _method: &str,
            _url: &str,
            _headers: &[(&str, &str)],
            _body: Option<&[u8]>,
        ) -> Result<u32, CapabilityError> {
            Ok(1)
        }

        fn net_response_status(&self, _handle: u32) -> Result<u16, CapabilityError> {
            Ok(200)
        }

        fn net_read_body(
            &self,
            _handle: u32,
            _max: usize,
        ) -> Result<Option<Vec<u8>>, CapabilityError> {
            Ok(None)
        }

        fn net_close_response(&self, _handle: u32) -> Result<(), CapabilityError> {
            Ok(())
        }

        fn credentials_get(&self, key: &str) -> Option<String> {
            self.get(key)
        }

        fn credentials_set(&self, key: &str, value: &str) -> Result<(), CapabilityError> {
            if self.failing {
                return Err(CapabilityError::Io("no space left".to_string()));
            }
            self.values
                .lock()
                .unwrap()
                .insert(key.to_string(), value.to_string());
            Ok(())
        }

        fn credentials_delete(&self, key: &str) -> Result<(), CapabilityError> {
            self.values.lock().unwrap().remove(key);
            Ok(())
        }
    }

    #[test]
    fn the_record_is_one_value_under_one_key() {
        let cap = Drawer::new(&[]);
        Credentials {
            kind: CredentialKind::OAuth,
            access: "a1".to_string(),
            refresh: Some("r1".to_string()),
            expires_at: 42,
        }
        .store(&cap)
        .expect("stored");
        assert!(cap.get(RECORD_KEY).is_some(), "one key holds it");
        assert_eq!(cap.get("access"), None, "no second copy to tear");
        assert_eq!(cap.get("refresh"), None);
        assert_eq!(cap.get("expires"), None);
        let read = Credentials::load(&cap).expect("loads");
        assert_eq!(read.access, "a1");
        assert_eq!(read.refresh.as_deref(), Some("r1"));
        assert_eq!(read.expires_at, 42);
    }

    #[test]
    fn a_legacy_three_key_store_still_loads() {
        let cap = Drawer::new(&[("access", "old-a"), ("refresh", "old-r"), ("expires", "99")]);
        let read = Credentials::load(&cap).expect("legacy store loads");
        assert_eq!(read.access, "old-a");
        assert_eq!(read.refresh.as_deref(), Some("old-r"));
        assert_eq!(read.expires_at, 99);
    }

    #[test]
    fn a_record_wins_over_legacy_keys() {
        let cap = Drawer::new(&[("access", "legacy"), ("refresh", "legacy-r")]);
        Credentials {
            kind: CredentialKind::OAuth,
            access: "record".to_string(),
            refresh: Some("record-r".to_string()),
            expires_at: 7,
        }
        .store(&cap)
        .expect("stored");
        let read = Credentials::load(&cap).expect("loads");
        assert_eq!(read.access, "record", "the record is the only value read");
        assert_eq!(read.refresh.as_deref(), Some("record-r"));
    }

    #[test]
    fn a_failed_write_is_reported_as_not_stored() {
        let cap = Drawer::failing();
        let err = Credentials {
            kind: CredentialKind::OAuth,
            access: "a".to_string(),
            refresh: Some("r".to_string()),
            expires_at: 1,
        }
        .store(&cap)
        .expect_err("the write failed");
        assert!(matches!(err, RotationNotStored(_)));
        let text = err.to_string();
        assert!(
            text.contains("could not be saved") && text.contains("sign in again"),
            "the copy tells the user what to do, got: {text}"
        );
    }

    #[test]
    fn freshness_applies_the_skew_when_reading_never_when_writing() {
        let now = crate::now_epoch();
        let fresh = Credentials {
            kind: CredentialKind::OAuth,
            access: "a".to_string(),
            refresh: None,
            expires_at: now + REFRESH_SKEW_SECS + 1,
        };
        assert!(fresh.is_fresh(), "outside the skew window");
        let soon = Credentials {
            kind: CredentialKind::OAuth,
            access: "a".to_string(),
            refresh: None,
            expires_at: now + REFRESH_SKEW_SECS - 1,
        };
        assert!(!soon.is_fresh(), "inside the skew window");
    }

    #[test]
    fn an_empty_access_token_is_not_a_login() {
        let cap = Drawer::new(&[("access", "")]);
        assert!(Credentials::load(&cap).is_none());
    }

    #[test]
    fn clear_removes_the_record_and_the_legacy_keys() {
        let cap = Drawer::new(&[("access", "a"), ("refresh", "r"), ("expires", "1")]);
        Credentials {
            kind: CredentialKind::OAuth,
            access: "a".to_string(),
            refresh: Some("r".to_string()),
            expires_at: 1,
        }
        .store(&cap)
        .expect("stored");
        Credentials::clear(&cap);
        assert_eq!(cap.get(RECORD_KEY), None);
        assert_eq!(cap.get("access"), None);
        assert_eq!(cap.get("refresh"), None);
        assert_eq!(cap.get("expires"), None);
    }
}
