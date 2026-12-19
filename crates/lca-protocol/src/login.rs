//! The provider login surface's neutral types (ADR-0033).
//!
//! The extension supplies display-ready options and consumes the user's
//! answers; the host renders them and persists the opaque settings it is
//! handed. Nothing here is provider-shaped beyond a display string.

use std::collections::BTreeMap;

/// One login choice the host renders.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct LoginOption {
    /// Stable id the host passes back in [`LoginAnswer::choice`].
    pub id: String,
    /// Display name (e.g. `OpenRouter`).
    pub name: String,
    /// `api-key`, `oauth`, or `custom`.
    pub kind: String,
    /// The endpoint host, shown in the `net` consent when known.
    pub host: String,
    /// Field ids to prompt for: `api-key`, `base-url`, `model`.
    pub fields: Vec<String>,
    /// Free-form extras (e.g. a curated model list).
    pub extras: BTreeMap<String, String>,
}

/// The user's answers to one option.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct LoginAnswer {
    /// The chosen option id.
    pub choice: String,
    /// Field id -> value (`api-key` is the secret; the host masks it).
    pub values: BTreeMap<String, String>,
}

impl LoginAnswer {
    /// One field's value, when present.
    pub fn value(&self, field: &str) -> Option<&str> {
        self.values.get(field).map(String::as_str)
    }
}

// ---------------------------------------------------------------------------
// Credential provenance (gh #398 gap 4)
// ---------------------------------------------------------------------------
//
// The login picker's rows name where a credential comes from, so a user can
// tell an environment variable apart from a stored login and can see when
// another login type already covers a provider (`• API key configured`). The
// data is display-neutral and carried in the option's free-form `extras` map,
// so the provider-login world needs no new field (ADR-0033).

/// The `extras` key naming an option's credential state.
pub const EXTRA_CREDENTIAL_STATE: &str = "credential_state";
/// The `extras` key naming the environment variable when the state is `env`.
pub const EXTRA_CREDENTIAL_ENV: &str = "credential_env";
/// The option's credential is configured (stored, or otherwise resolved).
pub const CREDENTIAL_CONFIGURED: &str = "configured";
/// The option's credential is not configured (an explicit answer, so a host
/// fallback can tell it from an option that declared nothing).
pub const CREDENTIAL_NOT_CONFIGURED: &str = "not_configured";
/// The option's credential resolves from an environment variable.
pub const CREDENTIAL_ENV: &str = "env";
/// A credential record exists but cannot be used.
pub const CREDENTIAL_UNRESOLVED: &str = "unresolved";
/// This option needs no credential (`auth = "none"`, a local endpoint).
pub const CREDENTIAL_NOT_REQUIRED: &str = "not_required";

impl LoginOption {
    /// Record that this option has no credential configured.
    pub fn with_credential_not_configured(mut self) -> Self {
        self.extras.insert(
            EXTRA_CREDENTIAL_STATE.to_string(),
            CREDENTIAL_NOT_CONFIGURED.to_string(),
        );
        self
    }

    /// Record that this option's credential is configured (stored).
    pub fn with_credential_configured(mut self) -> Self {
        self.extras.insert(
            EXTRA_CREDENTIAL_STATE.to_string(),
            CREDENTIAL_CONFIGURED.to_string(),
        );
        self
    }

    /// Record that this option's credential resolves from `variable`.
    pub fn with_credential_env(mut self, variable: &str) -> Self {
        self.extras.insert(
            EXTRA_CREDENTIAL_STATE.to_string(),
            CREDENTIAL_ENV.to_string(),
        );
        self.extras
            .insert(EXTRA_CREDENTIAL_ENV.to_string(), variable.to_string());
        self
    }

    /// Record that a stored credential exists but did not resolve.
    pub fn with_credential_unresolved(mut self) -> Self {
        self.extras.insert(
            EXTRA_CREDENTIAL_STATE.to_string(),
            CREDENTIAL_UNRESOLVED.to_string(),
        );
        self
    }

    /// Record that this option needs no credential (a local endpoint).
    pub fn with_credential_not_required(mut self) -> Self {
        self.extras.insert(
            EXTRA_CREDENTIAL_STATE.to_string(),
            CREDENTIAL_NOT_REQUIRED.to_string(),
        );
        self
    }

    /// The credential state this option declared, if any.
    pub fn credential_state(&self) -> Option<&str> {
        self.extras.get(EXTRA_CREDENTIAL_STATE).map(String::as_str)
    }

    /// The environment variable this option's credential resolves from.
    pub fn credential_env(&self) -> Option<&str> {
        self.extras.get(EXTRA_CREDENTIAL_ENV).map(String::as_str)
    }
}
