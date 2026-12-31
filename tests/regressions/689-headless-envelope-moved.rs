//! Gh #689: the `--mode json` event envelope moved out of `lca-cli` into
//! `lca-protocol::envelope`, so `--mode json`, RPC mode and the web SDK share
//! one mapping. The bytes on stdout are pinned by
//! `tests/golden/headless-envelope.jsonl`; these rows pin the seam itself.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code: a panic here is a failed assertion.

fn headless_source() -> &'static str {
    include_str!("../../crates/lca-cli/src/headless.rs")
}

fn envelope_source() -> &'static str {
    include_str!("../../crates/lca-protocol/src/envelope.rs")
}

fn envelope_tests() -> &'static str {
    include_str!("../../crates/lca-protocol/tests/envelope.rs")
}

// Verifies: gh #689 - no envelope row literal stays in the sink; the sink
// delegates every row to the protocol envelope.
#[test]
fn the_headless_sink_spells_no_envelope_rows() {
    let headless = crate::code_lines(headless_source());
    assert!(
        !headless.contains("\"type\": \""),
        "headless.rs must not spell an envelope row"
    );
    for call in [
        "envelope::turn_event_json",
        "envelope::session_start_json",
        "envelope::queue_queued_json",
        "envelope::queue_flushed_json",
    ] {
        assert!(headless.contains(call), "headless.rs delegates to {call}");
    }
}

// Verifies: gh #689 - the mapping has no catch-all arm, so a new `TurnEvent`
// variant fails to compile instead of silently emitting nothing.
#[test]
fn the_envelope_match_has_no_wildcard_arm() {
    let envelope = crate::code_lines(envelope_source());
    assert!(
        envelope.contains("#[deny(clippy::wildcard_enum_match_arm)]"),
        "the envelope match denies the wildcard lint"
    );
    assert!(
        !envelope.contains("_ =>"),
        "no catch-all arm swallows a new event variant"
    );
}

// Verifies: gh #689 - both source-text drift guards now read the envelope
// source, and the queue guard keeps its type/mode literals.
#[test]
fn the_drift_guards_read_the_envelope_source() {
    let headless_tests = include_str!("../../crates/lca-cli/src/headless_tests.rs");
    assert!(
        headless_tests.contains(r#"include_str!("../../lca-protocol/src/envelope.rs")"#),
        "the documented-event-type guard reads the envelope"
    );
    let queue_guard = include_str!("../../tests/regressions/426-queue-queued-is-emitted.rs");
    assert!(
        queue_guard.contains(r#"include_str!("../../crates/lca-protocol/src/envelope.rs")"#),
        "the queue-queued guard reads the envelope"
    );
    assert!(
        queue_guard.contains("envelope.contains(\"\\\"type\\\": \\\"queue-queued\\\"\")"),
        "the guard's type check still targets the envelope source"
    );
    assert!(
        queue_guard.contains(r##"envelope.contains(r#""mode": mode.marker()"#)"##),
        "the guard's mode check still targets the envelope source"
    );
}

// Verifies: gh #689 - `lca-protocol` can run every envelope row without
// `lca-cli` in its dependency graph.
#[test]
fn lca_protocol_tests_every_envelope_function_without_the_cli() {
    let manifest = include_str!("../../crates/lca-protocol/Cargo.toml");
    assert!(
        !manifest.contains("lca-cli"),
        "lca-protocol must not depend on lca-cli"
    );
    let tests = envelope_tests();
    for function in [
        "EnvelopeContext",
        "turn_event_json",
        "session_start_json",
        "queue_queued_json",
        "queue_flushed_json",
        "turn_outcome_json",
        "stop_reason_name",
    ] {
        assert!(
            tests.contains(function),
            "the protocol envelope tests call {function}"
        );
    }
}
