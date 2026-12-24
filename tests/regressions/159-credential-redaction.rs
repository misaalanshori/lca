//! GitHub #159 (QA-020): tool-result credential redaction at the one write
//! boundary, export parity, and one shared pattern engine for `/bug`, debug
//! logs, and the session log.
//!
//! The behavioural receipts live in the crate suites: `lca-core`'s
//! `loop_redaction.rs` (a real turn persists masked and replays masked),
//! `lca-session`'s `export_redaction.rs` (JSON and HTML exports mask raw old
//! logs and stay idempotent), and `lca-debug`'s `secret.rs`/`redact.rs` rows
//! (bounded, idempotent, counters untouched). These guards pin the wiring and
//! the single source of pattern memory so a later split cannot fork it again.
//!
//! Verifies: gh #159.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code: a panic here is a failed assertion.

fn read(rel: &str) -> String {
    let path = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join(rel);
    std::fs::read_to_string(&path).unwrap_or_else(|err| panic!("read {path:?}: {err}"))
}

fn production(rel: &str) -> String {
    let source = read(rel);
    match source.find("\n#[cfg(test)]\nmod tests {") {
        Some(at) => source[..at].to_string(),
        None => source,
    }
}

// Verifies: gh #159 - the core turn loop redacts a tool result's payload
// before building/persisting the `tool-result` record and before emitting the
// live `ToolFinished` event, so the log, replay, and in-flight model see one
// redacted truth; user/assistant/other record kinds are untouched.
#[test]
fn a_tool_result_carrying_a_key_persists_masked_in_the_session_log() {
    let execute = production("crates/lca-core/src/turn/execute.rs");
    let redact = execute
        .find("redact_tool_result_payload(&mut result)")
        .expect("finish_tool_call redacts the tool result payload");
    let record = execute
        .find("Record::ToolResult {")
        .expect("finish_tool_call persists a tool-result record");
    let sink = execute
        .find("sink.on_event(TurnEvent::ToolFinished(result.clone()))")
        .expect("finish_tool_call emits ToolFinished");
    assert!(
        redact < record && redact < sink,
        "redaction runs before both persistence and the live event"
    );
    assert!(
        !execute.contains("redact_tool_result_payload(&mut result)\n        && false"),
        "the redaction call is unconditional"
    );
    let session = production("crates/lca-session/src/redact.rs");
    assert!(
        session.contains("lca_debug::secret::redact"),
        "session redaction delegates to the shared engine"
    );
    assert!(
        session.contains("Record::ToolResult"),
        "the record helper targets only tool-result payloads"
    );
    assert!(
        !session.contains("Record::User") && !session.contains("Record::Assistant"),
        "user and assistant messages are not rewritten"
    );

    let docs = read("docs/session-log-format.md");
    assert!(
        docs.contains("<redacted>") && docs.contains("redaction budget"),
        "the format doc states the mask form and the budget"
    );
}

// Verifies: gh #159 - both JSON and HTML exports route tool-result payloads
// through the same redaction, after the normal audit stripping, and the HTML
// renderer itself masks direct callers too.
#[test]
fn the_export_redacts_tool_results_and_matches_the_log() {
    let export = production("crates/lca-session/src/export_html.rs");
    assert!(
        export.contains("crate::redact::redact_tool_result_payload")
            || export.contains("crate::redact::redact_text")
            || export.contains("crate::redact::redact_records"),
        "the JSON/HTML export paths call the session redaction module"
    );
    let json_export = export.find("pub fn export_to(").expect("export_to exists");
    let json_tail = &export[json_export..];
    let json_end = json_tail
        .find("pub fn export_html(")
        .expect("export_to ends before export_html");
    assert!(
        json_tail[..json_end].contains("redact"),
        "JSON export applies redaction before writing the document"
    );
    let html_export = export
        .find("pub fn export_html_to(")
        .expect("export_html_to exists");
    let html_tail = &export[html_export..];
    assert!(
        html_tail.contains("render_html(") && export.contains("redact"),
        "HTML export goes through the redacting renderer/path"
    );
    let render = export
        .find("fn tool_card(")
        .expect("tool_card is the single tool-result render seam");
    let render_tail = &export[render..];
    assert!(
        render_tail.contains("redact"),
        "render_html masks tool results even for direct callers"
    );
    assert!(
        export.contains("strip_for_export")
            && export.contains("Permission")
            && export.contains("ExtensionEvent")
            && export.contains("Usage")
            && export.contains("Custom"),
        "audit-only stripping remains intact"
    );
}

// Verifies: gh #159 - the engine is idempotent and bounded: one budget
// constant, a single linear scan, no regex crate, and a path that masks or
// truncates an oversized payload without panicking.
#[test]
fn redaction_is_idempotent_and_bounded() {
    let secret = production("crates/lca-debug/src/secret.rs");
    assert!(
        secret.contains("pub const REDACTION_BUDGET_BYTES"),
        "the budget is one documented constant"
    );
    assert!(
        secret.contains("redact_bounded") || secret.contains("budget"),
        "large payloads are bounded by the budget"
    );
    assert!(
        !secret.contains("regex::") && !secret.contains("use regex"),
        "the engine is a linear scanner, not a backtracking regex engine"
    );
    assert!(
        secret.contains("REDACTED") && secret.contains("\"<redacted>\""),
        "the replacement is the documented mask form"
    );
    let docs = read("docs/session-log-format.md");
    assert!(
        docs.contains("idempotent") || docs.contains("byte-identical"),
        "the doc states repeat passes are no-ops"
    );

    let text = "before OPENAI_API_KEY=sk-proj-1234567890abcdef after";
    let (once, first) = lca_debug::secret::redact(text);
    assert_eq!(once, "before OPENAI_API_KEY=<redacted> after");
    assert_eq!(first.total(), 1);
    let (twice, second) = lca_debug::secret::redact(&once);
    assert_eq!(twice, once, "double pass leaves the text unchanged");
    assert_eq!(second.total(), 0, "second pass carries no match");

    let mut huge = String::from("OPENAI_API_KEY=sk-proj-1234567890abcdef\n");
    huge.push_str(&"x".repeat(lca_debug::secret::REDACTION_BUDGET_BYTES + 64));
    let (bounded, report) = lca_debug::secret::redact(&huge);
    assert!(
        bounded.len() <= lca_debug::secret::REDACTION_BUDGET_BYTES,
        "oversized payload output stays within the budget"
    );
    assert!(!bounded.contains("sk-proj-1234567890abcdef"));
    assert!(
        report
            .families()
            .iter()
            .any(|(kind, _)| *kind == "oversized payload")
    );
    let (again, second) = lca_debug::secret::redact(&bounded);
    assert_eq!(again, bounded, "bounded output is idempotent too");
    assert_eq!(second.total(), 0);
}

// Verifies: gh #159 - non-credential names (usage counters, token_type,
// hashes/ids) are not masked; the shared key predicate keeps the existing
// #343 counter exceptions and the secret families keep pure hash strings alone.
#[test]
fn non_credential_hashes_and_counters_are_not_masked() {
    let secret = production("crates/lca-debug/src/secret.rs");
    assert!(
        secret.contains("max_tokens")
            || secret.contains("prompt_tokens")
            || secret.contains("token_type")
            || secret.contains("token_type"),
        "the shared key vocabulary names the counter/token_type exceptions"
    );
    assert!(
        secret.contains("EXACT") && secret.contains("SUFFIXES"),
        "the shared key predicate keeps the #343 exact/suffix tables"
    );
    let debug = production("crates/lca-debug/src/redact.rs");
    assert!(
        debug.contains("crate::secret::"),
        "debug redaction calls the shared engine module"
    );
    assert!(
        !debug.contains("const EXACT") && !debug.contains("const SUFFIXES"),
        "the key tables are not duplicated in redact.rs"
    );

    let clean = concat!(
        "{\"max_tokens\":4096,\"prompt_tokens\":100,\"token_type\":\"Bearer\",",
        "\"hash\":\"0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef\",",
        "\"id\":\"sess_0123456789abcdef\",\"session_id\":\"delegate-1168253-1798088195517-0\"}"
    );
    let (out, scrubbed) = lca_debug::secret::redact(clean);
    assert_eq!(out, clean, "counters, token_type, hashes and ids stay");
    assert_eq!(scrubbed.total(), 0);
    let payload =
        r#"{"max_tokens":4096,"token_type":"Bearer","api_key":"sk-proj-1234567890abcdef"}"#;
    let masked = lca_debug::redact::redact_json(payload);
    assert!(
        masked.contains("\"max_tokens\":4096")
            && masked.contains("\"token_type\":\"Bearer\"")
            && !masked.contains("sk-proj-1234567890abcdef"),
        "debug JSON masks the credential and keeps counters: {masked}"
    );
}

// Verifies: gh #159 - the one pattern engine is the source `/bug` (bug_redact),
// debug redaction, and session tool-result/export redaction all call; no third
// family table lives in `bug_redact.rs` or `lca-session`.
#[test]
fn the_shared_pattern_engine_is_the_one_source_for_bug_debug_and_session_redaction() {
    let bug = production("crates/lca-cli/src/bug_redact.rs");
    assert!(
        bug.contains("lca_debug::secret::redact"),
        "bug_redact delegates to the shared engine"
    );
    assert!(
        !bug.contains("struct Family") && !bug.contains("const FAMILIES"),
        "bug_redact carries no second copy of the pattern table"
    );
    let debug = production("crates/lca-debug/src/redact.rs");
    assert!(
        debug.contains("crate::secret::is_sensitive_key")
            || debug.contains("crate::secret::mask_secret"),
        "debug redaction uses the shared key predicate/mask"
    );
    let session = production("crates/lca-session/src/redact.rs");
    assert!(
        session.contains("lca_debug::secret::redact"),
        "session redaction uses the shared engine"
    );
    let secret = production("crates/lca-debug/src/secret.rs");
    assert!(
        secret.contains("FAMILIES")
            && secret.contains("Mode::Assignments")
            && secret.contains("Mode::Families"),
        "the one engine owns both modes and the one family table"
    );
}
