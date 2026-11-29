//! The probe's declared **output schema** and the payloads it returns (gh #353,
//! ADR-0053).
//!
//! Split out of `lib.rs` for the 1,200-line ceiling; every name is re-exported
//! from the crate root, so `crate::OUTPUT_SCHEMA` and friends keep the paths
//! their callers (the two WIT bridges, the native twin, the conformance diff)
//! already use.
//!
//! The declaration is the **typed** `output-schema` field: the extras key gh #49
//! established survives only as the host's compatibility read, and
//! `tests/regressions/353-declared-output-schema.rs` fails if any guest in the
//! tree goes back to it.

/// The output schema the probe declares (gh #353): JSON Schema text for its
/// structured result. It is the **typed** `output-schema` field now; the extras
/// key gh #49 established is only read as the compatibility fallback, and this
/// fixture - the boundary's proof - must not keep using it
/// (`tests/regressions/353-*` scans every guest for it).
pub const OUTPUT_SCHEMA: &str = r#"{"type":"object","properties":{"answer":{"type":"integer"},"unit":{"type":"string"}},"required":["answer"]}"#;

/// The extras the probe's spec carries. Empty on purpose since gh #353: a
/// declaration that rides the typed field cannot silently disagree with what the
/// model was shown, and the compat-shaped extras map is exercised by the host's
/// own rows instead of by the fixture.
pub fn schema_extras() -> std::collections::BTreeMap<String, String> {
    std::collections::BTreeMap::new()
}

/// [`OUTPUT_SCHEMA`] as a value. Parsed with a fallback rather than an `expect`:
/// the fixture's own literal is valid by construction, and the crate forbids the
/// panic anyway (`unwrap_used`/`expect_used` are denied outside tests), so a
/// hypothetical typo degrades to the empty schema - which validates everything and
/// therefore makes a stale expectation visible instead of fatal.
pub fn output_schema_value() -> serde_json::Value {
    serde_json::from_str(OUTPUT_SCHEMA).unwrap_or_else(|_| serde_json::json!({}))
}

/// The structured payload a conforming `structured-ok` call returns.
pub fn structured_ok() -> String {
    r#"{"answer":42,"unit":"probes"}"#.to_string()
}

/// A payload that violates the declared schema (`answer` is a string, not an
/// integer). The host must refuse the whole result, naming `$.answer`.
pub fn structured_bad() -> String {
    r#"{"answer":"not a number"}"#.to_string()
}
