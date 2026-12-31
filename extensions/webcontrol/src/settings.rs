//! Persisted webcontrol settings and the password/session cryptography.
//!
//! Non-secret settings live as one JSON document in the extension's own
//! `lca:host/state` key [`SETTINGS_KEY`]. The password hash and the active
//! session token live in the extension's own `lca:host/credentials` namespace;
//! plaintext passwords are never stored, echoed, or written to state.

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::http::Backend;

/// The state-bag key holding the persisted settings JSON.
pub const SETTINGS_KEY: &str = "settings";
/// The credential key holding the salted SHA-256 password record.
pub const PASSWORD_CREDENTIAL: &str = "password_hash";
/// The credential key holding the active browser session token.
pub const SESSION_CREDENTIAL: &str = "session_token";
/// The guest session cookie name; distinct from the gateway's `lca_token`.
pub const SESSION_COOKIE: &str = "lca_webcontrol_session";
/// The cookie attributes used on a fresh session cookie.
pub const SESSION_COOKIE_ATTRIBUTES: &str = "HttpOnly; SameSite=Strict; Path=/";
/// Default for `view_only_requires_password` (the issue's schema).
const fn default_true() -> bool {
    true
}

/// Persisted, non-secret webcontrol settings.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Settings {
    /// Refuse key injection server-side while still serving the frame.
    #[serde(default)]
    pub view_only: bool,
    /// Require a signed-in session for the mirror routes.
    #[serde(default)]
    pub auth_enabled: bool,
    /// The configured sign-in username (empty when unset).
    #[serde(default)]
    pub username: String,
    /// When auth is on and the mirror is view-only, still require sign-in.
    #[serde(default = "default_true")]
    pub view_only_requires_password: bool,
    /// Monotonic counter mixed into salts and session tokens (no RNG in WASM).
    #[serde(default)]
    pub counter: u64,
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            view_only: false,
            auth_enabled: false,
            username: String::new(),
            view_only_requires_password: true,
            counter: 0,
        }
    }
}

impl Settings {
    /// The public settings JSON returned by `GET /settings` (never a secret).
    #[must_use]
    pub fn public_json(&self) -> Value {
        json!({
            "view_only": self.view_only,
            "auth_enabled": self.auth_enabled,
            "username": self.username,
            "view_only_requires_password": self.view_only_requires_password,
        })
    }
}

/// Decode one persisted settings document; absence gives defaults.
///
/// A corrupt document is an error rather than a silent fallback, because
/// falling back to `auth_enabled = false` would open an authenticated mirror.
pub fn decode_settings(bytes: Option<&[u8]>) -> Result<Settings, String> {
    let Some(bytes) = bytes else {
        return Ok(Settings::default());
    };
    serde_json::from_slice(bytes)
        .map_err(|err| format!("webcontrol settings in state are corrupt: {err}"))
}

/// Encode settings as the one JSON document stored in the state bag.
pub fn encode_settings(settings: &Settings) -> Result<Vec<u8>, String> {
    serde_json::to_vec(settings)
        .map_err(|err| format!("could not encode webcontrol settings: {err}"))
}

/// Load settings from the extension's state bag; absence gives defaults.
///
/// A corrupt document is an error rather than a silent fallback, because
/// falling back to `auth_enabled = false` would open an authenticated mirror.
pub fn load_settings(host: &dyn Backend) -> Result<Settings, String> {
    let bytes = host.state_read(SETTINGS_KEY)?;
    decode_settings(bytes.as_deref())
}

/// Persist settings into the extension's state bag as one JSON value.
pub fn save_settings(host: &dyn Backend, settings: &Settings) -> Result<(), String> {
    let bytes = encode_settings(settings)?;
    host.state_write(SETTINGS_KEY, &bytes)
}

/// A salted SHA-256 password record (`sha256$<salt>$<hash>`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PasswordRecord {
    /// Hex salt mixed into the digest.
    pub salt: String,
    /// Hex SHA-256 digest of `<salt>:<password>`.
    pub hash: String,
}

impl PasswordRecord {
    /// Derive a salted record from the seed (clock + counter + username).
    #[must_use]
    pub fn create(password: &str, seed: &str) -> Self {
        let salt = sha256_hex(format!("salt:{seed}").as_bytes());
        let hash = sha256_hex(format!("{salt}:{password}").as_bytes());
        PasswordRecord { salt, hash }
    }

    /// Encode as the stored credential string.
    #[must_use]
    pub fn encode(&self) -> String {
        format!("sha256${}${}", self.salt, self.hash)
    }

    /// Parse a stored credential string; a malformed value is `None`.
    #[must_use]
    pub fn parse(raw: &str) -> Option<Self> {
        let mut parts = raw.trim().split('$');
        if parts.next() != Some("sha256") {
            return None;
        }
        let salt = parts.next()?;
        let hash = parts.next()?;
        if salt.is_empty() || hash.is_empty() || parts.next().is_some() {
            return None;
        }
        Some(PasswordRecord {
            salt: salt.to_string(),
            hash: hash.to_string(),
        })
    }

    /// Constant-time check of a candidate password against this record.
    #[must_use]
    pub fn matches(&self, password: &str) -> bool {
        let candidate = sha256_hex(format!("{}:{password}", self.salt).as_bytes());
        constant_time_eq(self.hash.as_bytes(), candidate.as_bytes())
    }
}

/// Hex-encoded SHA-256 of `bytes` (pure Rust `sha2`, wasm-safe, already a
/// workspace dependency). No KDF stretching: see the threat-model note in
/// `docs/usage.md`; this is a second lock behind the gateway token/cookie.
#[must_use]
pub fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    let mut out = String::with_capacity(digest.len() * 2);
    for byte in digest {
        use std::fmt::Write as _;
        let _ = write!(out, "{byte:02x}");
    }
    out
}

/// Compare two byte strings without early-exit on the first differing byte.
#[must_use]
pub fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    let mut diff = (a.len() ^ b.len()) as u8;
    let max = a.len().max(b.len());
    for index in 0..max {
        let left = a.get(index).copied().unwrap_or(0);
        let right = b.get(index).copied().unwrap_or(0);
        diff |= left ^ right;
    }
    diff == 0
}

/// Generate a session token from host clock, state counter, credential hash
/// and mount URL. There is no RNG import in the sandbox; the credential hash
/// is secret and the counter keeps successive tokens distinct.
#[must_use]
pub fn session_token(now_ms: u64, counter: u64, credential_record: &str, base_url: &str) -> String {
    sha256_hex(format!("session:{now_ms}:{counter}:{credential_record}:{base_url}").as_bytes())
}

/// Extract one named cookie value from the request headers.
#[must_use]
pub fn cookie_value(headers: &[(String, String)], name: &str) -> Option<String> {
    for (header, value) in headers {
        if !header.eq_ignore_ascii_case("cookie") {
            continue;
        }
        for pair in value.split(';') {
            if let Some((key, val)) = pair.trim().split_once('=')
                && key.trim() == name
            {
                return Some(val.trim().to_string());
            }
        }
    }
    None
}
