//! Sensitive-name escalation (gh #215, gh #630): credential filenames whose
//! reads - and writes - prompt even in-workspace, amending FR-PERM-27's
//! fatigue cut. Matching reads the file name only (never the directory), with
//! the crate's own shell glob; exemptions win over patterns.
//!
//! The comparison is **case-insensitive** (gh #630). It used to be
//! byte-for-byte, so on Windows and macOS - where the filesystem is
//! case-insensitive, so `.ENV` *is* `.env` - `Path::file_name()` returned the
//! spelling the caller happened to use and `.ENV`, `ID_RSA` and `.Envrc` walked
//! past both the escalation and the in-workspace write gate. Which spelling
//! arrives depends on the model, on a glob, and on the user's own typing, so a
//! credential file's protection cannot depend on it. The cost is a prompt for a
//! file genuinely named `.ENV` on a case-sensitive filesystem, which is the
//! cheap direction.

use std::path::Path;

use crate::rules::wildcard_match;

/// Safe templates that never escalate, even though they share the
/// `.env` shape (checked before every sensitive pattern).
const EXEMPTIONS: &[&str] = &[
    "*.env.example",
    "*.env.sample",
    "*.env.template",
    "*.env.dist",
];

/// Credential filename patterns (gh #215 §1).
const PATTERNS: &[&str] = &[
    "*.env",
    "*.env.*",
    ".envrc",
    "*.pem",
    "*.key",
    "*.pkcs12",
    "*.pfx",
    "*.p12",
    "id_rsa*",
    "id_ed25519*",
    "id_ecdsa*",
    "id_dsa*",
    "credentials.json",
    "service-account*.json",
    ".npmrc",
    ".pypirc",
    ".netrc",
];

/// Whether this path names a credential file: the file name matches a
/// sensitive pattern and no exemption, **compared case-insensitively**.
pub fn is_sensitive(path: &Path) -> bool {
    let Some(name) = path.file_name().and_then(|name| name.to_str()) else {
        return false;
    };
    let name = name.to_ascii_lowercase();
    if EXEMPTIONS
        .iter()
        .any(|pattern| wildcard_match(pattern, &name))
    {
        return false;
    }
    PATTERNS
        .iter()
        .any(|pattern| wildcard_match(pattern, &name))
}
