//! Secret-shaped string redaction for the diagnostic bundle (gh #411 gap 3).
//!
//! `/bug`'s trust foundation (gh #57) is that the credential *store* never enters
//! the bundle. But a key the user **pasted into the chat** lives in
//! `session.jsonl` raw, and that bundle is designed to be shared - so "no secrets"
//! meant "no *stored* secrets", a weaker claim than the docs make.
//!
//! Gh #159: the pattern vocabulary and scanner now live in the one shared engine
//! [`lca_debug::secret`], which also serves debug-log redaction and the session
//! `tool-result`/export boundary. This module keeps the `/bug` API and re-exports
//! the engine's result type; it owns no pattern table of its own.
//!
//! # The rule this table follows
//!
//! **Err toward scrubbing.** A false redaction costs a maintainer one round-trip
//! (they ask, the user re-sends, or the surrounding context is enough). A missed
//! secret is a leaked credential. So the patterns are deliberately loose, each
//! ambiguous match is *counted* rather than silently dropped, and there is no
//! precision-tuning pass. The report says how many and of what kind, never the
//! value - not even truncated, because a truncated key is still a key.
//!
//! # What it does not try to be
//!
//! It is not a credential detector for arbitrary prose. It finds the shapes that
//! credential issuers actually mint (a known prefix plus a long opaque run), and
//! it finds an opaque value sitting next to a credential-ish word. A secret with
//! no recognisable shape and no label around it - a bare password in a sentence -
//! is out of reach, and pretending otherwise would be the worst kind of false
//! assurance. `docs/usage.md` says so in the user's own words.

pub use lca_debug::secret::{REDACTED, Scrubbed};

/// Redact every recognised secret shape in `text`, returning the new text and
/// what was scrubbed.
///
/// Structure is preserved: only the matched run becomes [`REDACTED`]. Roles,
/// timestamps, tool names, and the surrounding sentences are untouched, because a
/// bundle a maintainer cannot read is no better than no bundle.
pub fn redact(text: &str) -> (String, Scrubbed) {
    lca_debug::secret::redact(text)
}
