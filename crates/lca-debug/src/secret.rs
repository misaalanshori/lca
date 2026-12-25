//! The one credential-pattern engine: `/bug` scrubbing, debug-log redaction,
//! and session `tool-result`/export redaction all call this module.
//!
//! **Two modes** ([`Mode`]):
//! - [`Mode::Assignments`] masks values bound to a credential-shaped key name
//!   (`OPENAI_API_KEY=...`, `Authorization: Bearer ...`, JSON/TOML
//!   `"api_key": "..."`) and whole PEM private-key blocks;
//! - [`Mode::Families`] masks the pasted-secret families `/bug` already
//!   scrubs (provider token prefixes, bearer tokens, JWTs, OAuth query values);
//! - [`Mode::Both`] runs both in one deterministic left-to-right pass.
//!
//! Every match becomes [`REDACTED`] (`<redacted>`); surrounding text, keys,
//! JSON/TOML structure, and non-credential fields stay exactly as written.
//! The scanner is linear and allocation-light (no regex backtracking). Work is
//! capped at [`REDACTION_BUDGET_BYTES`]: an oversized payload is scanned up to
//! the budget and its remainder is replaced by a marker naming the budget, so
//! no unprocessed secret can survive while memory and time stay bounded. The
//! pass is idempotent: running it again on redacted text changes nothing.
//!
//! **What it is not:** a proof. A bare secret with no known prefix and no
//! credential label is out of reach, and the matching deliberately errs toward
//! masking known-shaped strings (a false mask costs one debug line; a false
//! pass leaks a credential).

/// The replacement every match becomes.
pub const REDACTED: &str = "<redacted>";

mod stream;
mod tool_text;
pub use stream::StreamRedactor;
pub use tool_text::{hidden_in, redact_tool_text, ToolText};

/// The maximum bytes one redaction pass scans (1 MiB). A larger payload keeps
/// its redacted head plus a marker naming this budget; the unscanned tail is
/// never copied, so no raw secret rides past the cap.
pub const REDACTION_BUDGET_BYTES: usize = 1024 * 1024;

/// Which pattern family set a pass applies.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Mode {
    /// Key-name-based assignments and PEM private-key blocks only.
    Assignments,
    /// The provider-token / bearer / JWT / OAuth families `/bug` scrubs.
    Families,
    /// Both mode families in one pass (the default for text redaction).
    #[default]
    Both,
}

/// One family of credential shape, with the number of matches.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Scrubbed {
    /// One entry per family that matched: `(kind, count)`.
    families: Vec<(&'static str, usize)>,
}

impl Scrubbed {
    /// The total number of scrubbed strings.
    #[must_use]
    pub fn total(&self) -> usize {
        self.families.iter().map(|(_, count)| count).sum()
    }

    /// The families that matched, in table order.
    #[must_use]
    pub fn families(&self) -> &[(&'static str, usize)] {
        &self.families
    }

    /// The line the inspection screen and the report carry: counts and kinds,
    /// never values.
    #[must_use]
    pub fn summary(&self) -> String {
        if self.total() == 0 {
            return "scrubbed nothing (no secret-shaped strings found)".to_string();
        }
        let parts: Vec<String> = self
            .families
            .iter()
            .map(|(kind, count)| {
                if *count == 1 {
                    format!("1 {kind}")
                } else {
                    format!("{count} {kind}s")
                }
            })
            .collect();
        format!(
            "scrubbed {} secret-shaped string{}: {}",
            self.total(),
            if self.total() == 1 { "" } else { "s" },
            parts.join(", ")
        )
    }

    /// Merge another pass's counts into this one.
    pub fn merge(&mut self, other: Scrubbed) {
        for (kind, count) in other.families() {
            self.add(kind, *count);
        }
    }

    /// Add one family's count.
    fn add(&mut self, family: &'static str, count: usize) {
        if count == 0 {
            return;
        }
        match self.families.iter_mut().find(|(kind, _)| *kind == family) {
            Some((_, existing)) => *existing += count,
            None => self.families.push((family, count)),
        }
    }
}

/// One pattern family. `find` returns the byte range to replace.
struct Family {
    kind: &'static str,
    /// The token prefixes that identify a credential unequivocally.
    prefixes: &'static [&'static str],
    /// The minimum length of the opaque run that follows the prefix.
    min_tail: usize,
}

/// The credential families, chosen from what issuers actually mint.
///
/// Every entry is "a known prefix plus an opaque run", which is what makes it
/// safe to scrub aggressively: the prefix is the evidence, so the run after it is
/// a secret by construction.
const FAMILIES: &[Family] = &[
    Family {
        kind: "API key",
        prefixes: &["sk-", "sk_", "rk-", "pk-"],
        min_tail: 16,
    },
    Family {
        kind: "Anthropic key",
        prefixes: &["sk-ant-"],
        min_tail: 16,
    },
    Family {
        kind: "GitHub token",
        prefixes: &["ghp_", "gho_", "ghu_", "ghs_", "ghr_", "github_pat_"],
        min_tail: 16,
    },
    Family {
        kind: "Slack token",
        prefixes: &["xoxb-", "xoxp-", "xoxa-", "xoxr-", "xoxs-"],
        min_tail: 10,
    },
    Family {
        kind: "AWS key id",
        prefixes: &["AKIA", "ASIA", "AGPA", "AIDA"],
        min_tail: 12,
    },
    Family {
        kind: "Google key",
        prefixes: &["AIza"],
        min_tail: 20,
    },
    Family {
        kind: "bearer token",
        prefixes: &["Bearer ", "bearer "],
        min_tail: 16,
    },
    Family {
        kind: "JWT",
        prefixes: &["eyJ"],
        min_tail: 24,
    },
    Family {
        kind: "OAuth code",
        prefixes: &["code=", "access_token=", "refresh_token=", "id_token="],
        min_tail: 12,
    },
];

/// Whether `byte` can appear inside an opaque credential run.
fn is_opaque_byte(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~' | b'+' | b'/' | b'=')
}

/// Whether `byte` can appear in a key name (`OPENAI_API_KEY`, `accessToken`,
/// `x-api-key`).
fn is_key_byte(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'-'
}

/// The normalized key-name tables (gh #343): lowercase, `_`/`-` stripped.
const EXACT: &[&str] = &[
    "key",
    "token",
    "code",
    "secret",
    "password",
    "passwd",
    "credential",
    "credentials",
    "authorization",
    "auth",
    "session",
    "cookie",
    "sid",
    "sessid",
    "sessionid",
    "apikey",
    "jwt",
];
const SUFFIXES: &[&str] = &[
    "token",
    "key",
    "secret",
    "password",
    "passwd",
    "credential",
    "credentials",
    "code",
    "auth",
    "session",
    "accesskeyid",
];

/// Whether a key/parameter/cookie name carries a credential (gh #343).
///
/// Matched on a normalized name (lowercase, `_`/`-` stripped) so
/// `access_token`, `accessToken`, `Access-Token`, and `OPENAI_API_KEY` all
/// match. Exact names cover the short forms (`code`, `auth`, `session`); the
/// suffix rule covers the `*_token`/`*_key`/`*_secret`/`*_code`/`*_auth`
/// family.
///
/// Deliberately does NOT match plural usage counters (`max_tokens`,
/// `input_tokens`, `prompt_tokens`, `completion_tokens`) or `token_type` —
/// those are not credentials and keep wire/session logs readable.
///
/// Accepted over-mask (the direction is right: a false mask costs one debug
/// line, a false pass leaks a credential): `monkey`, `hotkey`, and
/// `zip_code`-style names mask too, because their normalized form ends in a
/// sensitive suffix.
#[must_use]
#[inline(never)]
pub fn is_sensitive_key(key: &str) -> bool {
    let normalized: String = key
        .chars()
        .filter(|c| *c != '_' && *c != '-')
        .map(|c| c.to_ascii_lowercase())
        .collect();
    if normalized.is_empty() {
        return false;
    }
    EXACT.contains(&normalized.as_str()) || SUFFIXES.iter().any(|s| normalized.ends_with(s))
}

/// Mask a secret for debug lines, keeping an identifying prefix: 8 chars for
/// keys of 16+ chars, the first half below that, nothing for a 0-1 char value.
#[must_use]
#[inline(never)]
pub fn mask_secret(secret: &str) -> String {
    let len = secret.chars().count();
    if len <= 1 {
        return "[REDACTED]".to_string();
    }
    let visible = if len >= 16 { 8 } else { len / 2 };
    let prefix: String = secret.chars().take(visible).collect();
    format!("{prefix}...[REDACTED]")
}

/// The minimum length of an opaque run beside a credential label.
const LABELLED_RUN_MIN: usize = 16;

/// Redact every recognised secret shape in `text`, returning the new text and
/// what was scrubbed. This is the one entry point for text: both modes, the
/// shared budget, and the same mask form.
#[must_use]
#[inline(never)]
pub fn redact(text: &str) -> (String, Scrubbed) {
    redact_with(text, Mode::Both)
}

/// [`redact`] with an explicit [`Mode`].
#[must_use]
#[inline(never)]
pub fn redact_with(text: &str, mode: Mode) -> (String, Scrubbed) {
    redact_bounded(text, mode, REDACTION_BUDGET_BYTES)
}

/// [`redact_with`] under an explicit byte budget (tests probe the cap through
/// this seam; production uses [`REDACTION_BUDGET_BYTES`]).
#[must_use]
#[inline(never)]
pub fn redact_bounded(text: &str, mode: Mode, budget: usize) -> (String, Scrubbed) {
    if text.len() <= budget {
        return redact_core(text, mode, false);
    }
    let marker = format!("\n<redacted: payload exceeded {budget}-byte redaction budget>");
    let head_cap = budget.saturating_sub(marker.len());
    let mut cut = head_cap.min(text.len());
    while cut > 0 && !text.is_char_boundary(cut) {
        cut -= 1;
    }
    let (mut out, mut scrubbed) = redact_core(&text[..cut], mode, true);
    out.push_str(&marker);
    scrubbed.add("oversized payload", 1);
    (out, scrubbed)
}

/// The linear scanner over one bounded slice. `truncated` tells the matchers
/// the slice ended at the budget boundary, so a credential cut in half at the
/// edge is still consumed rather than leaking its prefix.
#[inline(never)]
fn redact_core(text: &str, mode: Mode, truncated: bool) -> (String, Scrubbed) {
    let mut scrubbed = Scrubbed::default();
    let mut out = String::with_capacity(text.len());
    let bytes = text.as_bytes();
    let mut index = 0usize;
    while index < text.len() {
        if matches!(mode, Mode::Assignments | Mode::Both) {
            if let Some(end) = pem_match(text, index) {
                out.push_str(REDACTED);
                scrubbed.add("PEM private key", 1);
                index = end;
                continue;
            }
            if let Some(found) = assignment_match(text, index, truncated) {
                out.push_str(&text[index..found.value_start]);
                out.push_str(REDACTED);
                scrubbed.add(found.kind, 1);
                index = found.value_end;
                continue;
            }
        }
        if matches!(mode, Mode::Families | Mode::Both) {
            if let Some((end, kind)) = prefix_match(text, bytes, index, truncated) {
                out.push_str(REDACTED);
                scrubbed.add(kind, 1);
                index = end;
                continue;
            }
        }
        let Some(ch) = text[index..].chars().next() else {
            break;
        };
        out.push(ch);
        index += ch.len_utf8();
    }
    (out, scrubbed)
}

/// If a PEM private-key block starts at `index`, its end byte.
#[inline(never)]
fn pem_match(text: &str, index: usize) -> Option<usize> {
    if text.as_bytes().get(index) != Some(&b'-') || !text[index..].starts_with("-----BEGIN ") {
        return None;
    }
    let rest = &text[index + "-----BEGIN ".len()..];
    let line_end = rest.find('\n').unwrap_or(rest.len());
    let header = rest[..line_end].trim_end_matches('\r');
    if !header.ends_with("-----") || !header.contains("PRIVATE KEY") {
        return None;
    }
    // Consume through the matching END marker when present; a truncated block
    // still masks to the end of the text (the key is secret either way).
    let after = index + "-----BEGIN ".len() + line_end;
    let Some(rel) = text[after..].find("-----END ") else {
        return Some(text.len());
    };
    let end_start = after + rel;
    let Some(close) = text[end_start + "-----END ".len()..].find("-----") else {
        return Some(text.len());
    };
    Some(end_start + "-----END ".len() + close + "-----".len())
}

/// One assignment span: bytes to keep before the value and where the value ends.
struct Assignment {
    value_start: usize,
    value_end: usize,
    kind: &'static str,
}

/// If a credential-named assignment starts at `index`, its value span.
#[inline(never)]
fn assignment_match(text: &str, index: usize, truncated: bool) -> Option<Assignment> {
    // A key only starts at a word boundary, so `mytokens` is not `token` and
    // `task` does not reach `sk-`; an underscore/hyphen continues a key.
    let previous = text[..index].chars().next_back();
    if previous.is_some_and(|ch| ch.is_alphanumeric() || ch == '_' || ch == '-') {
        return None;
    }
    let bytes = text.as_bytes();
    let mut key_end = index;
    while key_end < bytes.len() && is_key_byte(bytes[key_end]) && key_end - index < 64 {
        key_end += 1;
    }
    if key_end == index || key_end - index > 64 {
        return None;
    }
    let key = &text[index..key_end];
    let mut cursor = key_end;
    // A quoted key's closing quote, then whitespace, then `=` or `:`.
    if matches!(bytes.get(cursor), Some(b'"' | b'\'')) {
        cursor += 1;
    }
    while matches!(bytes.get(cursor), Some(b' ' | b'\t' | b'\r' | b'\n')) {
        cursor += 1;
    }
    let operator = match bytes.get(cursor) {
        Some(b'=' | b':') => bytes[cursor],
        _ => return None,
    };
    cursor += 1;
    while matches!(bytes.get(cursor), Some(b' ' | b'\t' | b'\r' | b'\n')) {
        cursor += 1;
    }
    let normalized = key
        .chars()
        .filter(|c| *c != '_' && *c != '-')
        .map(|c| c.to_ascii_lowercase())
        .collect::<String>();
    // Session ids are identifiers, not credentials (gh #159: plain ids stay),
    // even though debug's key-name table masks session cookies/containers.
    if !is_sensitive_key(key)
        || matches!(
            normalized.as_str(),
            "session" | "sid" | "sessid" | "sessionid"
        )
        || cursor >= bytes.len()
    {
        return None;
    }
    let quote = matches!(bytes[cursor], b'"' | b'\'').then(|| bytes[cursor]);
    if quote.is_some() {
        cursor += 1;
    }
    let value_start = cursor;
    if let Some(quote) = quote {
        let mut end = cursor;
        while end < bytes.len() && bytes[end] != quote && bytes[end] != b'\n' {
            end += 1;
        }
        let closed = end < bytes.len() && bytes[end] == quote;
        if closed || truncated {
            let value = &text[value_start..end];
            if value.chars().count() >= LABELLED_RUN_MIN || (truncated && !value.is_empty()) {
                return Some(Assignment {
                    value_start,
                    value_end: end,
                    kind: "labelled credential",
                });
            }
        }
        return None;
    }
    // `Authorization: Bearer ...` keeps the scheme readable and masks only the
    // credential token after it.
    let mut value_start = value_start;
    if matches!(normalized.as_str(), "authorization" | "proxyauthorization") && operator == b':' {
        let mut scheme_end = value_start;
        while scheme_end < bytes.len() && bytes[scheme_end].is_ascii_alphabetic() {
            scheme_end += 1;
        }
        let scheme = &text[value_start..scheme_end];
        let known_scheme = matches!(
            scheme.to_ascii_lowercase().as_str(),
            "bearer" | "basic" | "token" | "digest" | "negotiate" | "oauth"
        );
        if known_scheme && bytes.get(scheme_end) == Some(&b' ') {
            let mut next = scheme_end + 1;
            while matches!(bytes.get(next), Some(b' ')) {
                next += 1;
            }
            value_start = next;
        }
    }
    let mut value_end = value_start;
    while value_end < bytes.len() && is_opaque_byte(bytes[value_end]) {
        value_end += 1;
    }
    let run = value_end - value_start;
    if run >= LABELLED_RUN_MIN || (truncated && value_end == bytes.len() && run > 0) {
        return Some(Assignment {
            value_start,
            value_end,
            kind: "labelled credential",
        });
    }
    None
}

/// If a known provider-token prefix starts at `index`, the end of the run to
/// replace.
#[inline(never)]
fn prefix_match(
    text: &str,
    bytes: &[u8],
    index: usize,
    truncated: bool,
) -> Option<(usize, &'static str)> {
    let first = *bytes.get(index)?;
    if !matches!(
        first,
        b's' | b'r' | b'p' | b'g' | b'x' | b'A' | b'B' | b'b' | b'e' | b'c' | b'a' | b'i'
    ) {
        return None;
    }
    let rest = &text[index..];
    for family in FAMILIES {
        for prefix in family.prefixes {
            if !rest.starts_with(prefix) {
                continue;
            }
            let start = index + prefix.len();
            let mut end = start;
            while end < bytes.len() && is_opaque_byte(bytes[end]) {
                end += 1;
            }
            let tail = end - start;
            if tail >= family.min_tail || (truncated && end == bytes.len() && tail > 0) {
                return Some((end, family.kind));
            }
        }
    }
    None
}

/// Redact one tool-result text under the shared engine (the write/export
/// boundary's one call into the pattern table).
#[must_use]
#[inline(never)]
pub fn redact_text(text: &str) -> String {
    redact(text).0
}

#[cfg(test)]
mod tests {
    use super::*;

    fn kinds(text: &str) -> Vec<(&'static str, usize)> {
        redact(text).1.families().to_vec()
    }

    // Verifies: gh #159 - the acceptance assignment masks the value and leaves
    // the key/separator and surrounding text intact; a second pass is a no-op.
    #[test]
    fn an_assignment_is_masked_once_and_surrounding_text_stays() {
        let (out, scrubbed) = redact("before OPENAI_API_KEY=sk-proj-1234567890abcdef after");
        assert_eq!(out, "before OPENAI_API_KEY=<redacted> after");
        assert_eq!(scrubbed.total(), 1, "{:?}", scrubbed.families());
        let (again, second) = redact(&out);
        assert_eq!(again, out, "redaction is idempotent");
        assert_eq!(second.total(), 0, "second pass finds nothing");
    }

    // Verifies: gh #159 - Authorization keeps its scheme, JSON/TOML keep their
    // keys and quotes, and PEM private-key blocks become one mask.
    #[test]
    fn headers_json_toml_and_pem_blocks_are_masked() {
        let (out, _) = redact(
            "Authorization: Bearer sk-live-abcdefghijklmnopqrstuvwxyz\n\
             {\"api_key\":\"sk-proj-1234567890abcdef\",\"model\":\"m\"}\n\
             token = \"0123456789abcdef0123456789abcdef\"\n\
             -----BEGIN RSA PRIVATE KEY-----\nMIIEowIBAAKCAQEA\n-----END RSA PRIVATE KEY-----\n",
        );
        assert!(
            out.contains("Authorization: Bearer <redacted>"),
            "scheme kept: {out}"
        );
        assert!(
            out.contains("{\"api_key\":\"<redacted>\",\"model\":\"m\"}"),
            "JSON structure kept: {out}"
        );
        assert!(
            out.contains("token = \"<redacted>\""),
            "TOML quote kept: {out}"
        );
        assert!(!out.contains("-----BEGIN"), "PEM block gone: {out}");
        assert!(!out.contains("MIIEowIBAAKCAQEA"), "key body gone: {out}");
        let (again, second) = redact(&out);
        assert_eq!(again, out);
        assert_eq!(second.total(), 0);
    }

    // Verifies: gh #159 - a payload over the budget finishes bounded, never
    // panics, and leaves no raw secret from the scanned head or the dropped tail.
    #[test]
    fn an_oversized_payload_is_capped_and_safe() {
        let mut big = String::new();
        big.push_str("OPENAI_API_KEY=sk-proj-1234567890abcdef\n");
        big.push_str(&"x".repeat(REDACTION_BUDGET_BYTES));
        big.push_str("\nsk-proj-tail-abcdefghijklmnopqrstuvwxyz\n");
        let (out, scrubbed) = redact(&big);
        assert!(
            out.len() <= REDACTION_BUDGET_BYTES,
            "bounded: {}",
            out.len()
        );
        assert!(!out.contains("sk-proj-1234567890abcdef"));
        assert!(!out.contains("sk-proj-tail-abcdefghijklmnopqrstuvwxyz"));
        assert!(
            out.contains("redaction budget"),
            "the cap is named: {out:?}"
        );
        assert!(scrubbed
            .families()
            .iter()
            .any(|(kind, _)| *kind == "oversized payload"));
        assert!(redact_with(&big, Mode::Assignments).0.len() <= REDACTION_BUDGET_BYTES);
    }

    // Verifies: gh #159 - counters, token_type, plain hashes and ids stay
    // untouched; the deliberate over-mask for suffix names is unchanged.
    #[test]
    fn counters_hashes_and_ids_stay_unmasked() {
        let clean = concat!(
            "{\"max_tokens\":4096,\"input_tokens\":123,\"prompt_tokens\":100,",
            "\"completion_tokens\":23,\"token_type\":\"Bearer\",",
            "\"sha256\":\"0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef\",",
            "\"id\":\"sess_0123456789abcdef\",\"commit\":\"deadbeef0123456789abcdef\",",
            "\"session_id\":\"delegate-1168253-1798088195517-0\"}"
        );
        let (out, scrubbed) = redact(clean);
        assert_eq!(out, clean, "non-credential fields are not masked");
        assert_eq!(scrubbed.total(), 0);
        let summary = "session_id: delegate-1168253-1798088195517-0 (resume with: lca --resume it)";
        let (out, _) = redact(summary);
        assert_eq!(out, summary, "session ids in prose summaries stay");
        // Existing accepted over-mask (gh #343): a long opaque value under a
        // sensitive suffix name masks even when the name is a compound word.
        let (over, _) = redact("monkey = 0123456789abcdef0123456789abcdef");
        assert!(over.contains("<redacted>"));
    }

    // Verifies: gh #159 - the two modes are selectable, and Families keeps the
    // legacy /bug family coverage intact.
    #[test]
    fn both_modes_are_selectable_and_families_match_legacy_shapes() {
        let text =
            "OPENAI_API_KEY=sk-proj-1234567890abcdef ghp_DONOTUSE0000000000000000000000000000";
        let (assignments, _) = redact_with(text, Mode::Assignments);
        assert!(assignments.contains("OPENAI_API_KEY=<redacted>"));
        assert!(assignments.contains("ghp_DONOTUSE"));
        let (families, _) = redact_with(text, Mode::Families);
        assert!(families.contains("OPENAI_API_KEY=<redacted>"));
        assert!(!families.contains("ghp_DONOTUSE"));
        assert_eq!(
            kinds("my key is sk-test-DONOTUSE-abcdefghijklmnop"),
            vec![("API key", 1)]
        );
    }
}
