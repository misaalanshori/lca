//! Tool-call accumulator tests: the host joins argument fragments keyed by
//! call id and reports every failure path (ADR-0004, FR-PROV-7, FR-PROV-8).

use lca_protocol::StreamEvent;
use lca_provider::{ProtocolError, ToolCallAccumulator};

fn start(call_id: &str, name: &str) -> StreamEvent {
    StreamEvent::ToolCallStart {
        call_id: call_id.into(),
        name: name.into(),
    }
}

fn delta(call_id: &str, fragment: &str) -> StreamEvent {
    StreamEvent::ToolCallArgDelta {
        call_id: call_id.into(),
        delta: fragment.into(),
    }
}

#[test]
fn joins_fragments_into_one_complete_call() {
    let mut acc = ToolCallAccumulator::default();
    acc.handle(start("c1", "read"));
    acc.handle(delta("c1", r#"{"pa"#));
    acc.handle(delta("c1", r#"th":"a.txt"}"#));
    acc.handle(StreamEvent::ToolCallEnd {
        call_id: "c1".into(),
    });
    let done = acc.finish();
    assert!(done.errors.is_empty());
    assert!(done.incomplete.is_empty());
    let calls = done.calls;
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].call_id, "c1");
    assert_eq!(calls[0].name, "read");
    assert_eq!(calls[0].arguments, r#"{"path":"a.txt"}"#);
}

// Verifies: FR-PROV-8 (a delta with no open start is discarded and a
// protocol error is recorded)
#[test]
fn discards_a_delta_with_no_open_start() {
    let mut acc = ToolCallAccumulator::default();
    acc.handle(delta("c1", "orphan"));
    let done = acc.finish();
    assert!(done.calls.is_empty(), "the fragment never becomes a call");
    assert_eq!(done.errors.len(), 1);
    assert!(
        matches!(&done.errors[0], ProtocolError::DeltaWithoutStart { call_id } if call_id == "c1")
    );
}

// Verifies: gh #641 - a parameterless call closes with the wire's own empty
// object, so the host can validate and run it instead of failing on `EOF while
// parsing a value`.
#[test]
fn a_parameterless_call_closes_with_an_empty_object() {
    let mut acc = ToolCallAccumulator::default();
    acc.handle(start("c1", "list"));
    acc.handle(StreamEvent::ToolCallEnd {
        call_id: "c1".into(),
    });
    let done = acc.finish();
    assert!(done.errors.is_empty(), "a normal close is not a violation");
    assert_eq!(done.calls.len(), 1);
    assert_eq!(
        done.calls[0].arguments, "{}",
        "the empty argument string defaults to the wire's empty object"
    );
}

#[test]
fn end_without_a_start_is_a_protocol_error() {
    let mut acc = ToolCallAccumulator::default();
    acc.handle(StreamEvent::ToolCallEnd {
        call_id: "c1".into(),
    });
    let done = acc.finish();
    assert!(done.calls.is_empty());
    assert!(
        matches!(&done.errors[..], [ProtocolError::EndWithoutStart { call_id }] if call_id == "c1")
    );
}

#[test]
fn two_starts_for_one_id_record_an_error() {
    let mut acc = ToolCallAccumulator::default();
    acc.handle(start("c1", "read"));
    acc.handle(start("c1", "grep"));
    acc.handle(StreamEvent::ToolCallEnd {
        call_id: "c1".into(),
    });
    let done = acc.finish();
    assert_eq!(done.errors.len(), 1);
    assert!(
        matches!(&done.errors[0], ProtocolError::DuplicateStart { call_id } if call_id == "c1")
    );
    // SANCTIONED CHANGE (gh #305): this row used to assert one call survived
    // "with the last name" - which was the defect itself. Renaming the open
    // call and clearing its fragments made `ToolCallEnd` publish a call
    // stitched from fragments that belonged to the earlier start, and the
    // host ran it. A duplicated start now poisons the call.
    assert!(
        done.calls.is_empty(),
        "a duplicated start poisons the call so truncated fragments never run"
    );
}

// The flows document: a stream that ends with a tool call still open is a
// protocol error; the call is discarded rather than run with partial
// arguments.
#[test]
fn stream_ending_with_an_open_call_discards_it() {
    let mut acc = ToolCallAccumulator::default();
    acc.handle(start("c1", "shell"));
    acc.handle(delta("c1", r#"{"command":"ech"#));
    let done = acc.finish();
    assert!(done.calls.is_empty(), "partial arguments never run");
    assert!(done.errors.iter().any(
        |e| matches!(e, ProtocolError::StreamEndedWithOpenCall { call_id } if call_id == "c1")
    ));
    assert_eq!(
        done.incomplete,
        vec!["c1".to_string()],
        "and the stream is reported as cut, not as a completed call (gh #624)"
    );
}

#[test]
fn one_stream_can_carry_several_calls() {
    let mut acc = ToolCallAccumulator::default();
    acc.handle(start("c1", "read"));
    acc.handle(delta("c1", r#"{"path":"a"}"#));
    acc.handle(StreamEvent::ToolCallEnd {
        call_id: "c1".into(),
    });
    acc.handle(start("c2", "write"));
    acc.handle(delta("c2", r#"{"path":"b"}"#));
    acc.handle(StreamEvent::ToolCallEnd {
        call_id: "c2".into(),
    });
    let done = acc.finish();
    assert!(done.errors.is_empty());
    assert!(done.incomplete.is_empty());
    let ids: Vec<&str> = done.calls.iter().map(|c| c.call_id.as_str()).collect();
    assert_eq!(ids, vec!["c1", "c2"], "order follows first start");
}

#[test]
fn fragments_that_are_not_json_are_reported_after_joining() {
    let mut acc = ToolCallAccumulator::default();
    acc.handle(start("c1", "read"));
    acc.handle(delta("c1", "not json"));
    acc.handle(StreamEvent::ToolCallEnd {
        call_id: "c1".into(),
    });
    let done = acc.finish();
    assert_eq!(done.calls.len(), 1);
    assert!(
        lca_provider::validate_arguments(&done.calls[0]).is_err(),
        "the host parses the joined string (ADR-0004)"
    );
}

// Gh #624: a wire's terminal argument event (`response.function_call_arguments.done`)
// is the provider's last word on the payload, so it **replaces** the streamed
// fragments rather than appending to them. The call the host runs carries what
// the provider says it produced, not a stale fragment prefix.
// Verifies: FR-PROV-8 (the terminal payload reaches the call the host runs)
#[test]
fn a_terminal_argument_payload_replaces_the_streamed_fragments() {
    let mut acc = ToolCallAccumulator::default();
    acc.handle(start("c1", "write"));
    acc.handle(delta("c1", r#"{"path":"a.txt","#));
    acc.handle(StreamEvent::ToolCallArgsReplace {
        call_id: "c1".into(),
        arguments: r#"{"path":"b.txt"}"#.into(),
    });
    acc.handle(StreamEvent::ToolCallEnd {
        call_id: "c1".into(),
    });
    let done = acc.finish();
    assert!(
        done.errors.is_empty(),
        "a replace is not a violation: {:?}",
        done.errors
    );
    assert_eq!(done.calls.len(), 1);
    assert_eq!(
        done.calls[0].arguments, r#"{"path":"b.txt"}"#,
        "the terminal payload replaces the fragments instead of extending them"
    );
}

// A replace for a call that already ended is as orphaned as a delta for one:
// the tombstone keeps the id unusable for the rest of the response (gh #624).
// Verifies: FR-PROV-8 (a replace cannot attach to a closed call)
#[test]
fn a_terminal_payload_for_a_closed_call_is_a_protocol_error() {
    let mut acc = ToolCallAccumulator::default();
    acc.handle(start("c1", "read"));
    acc.handle(StreamEvent::ToolCallEnd {
        call_id: "c1".into(),
    });
    acc.handle(StreamEvent::ToolCallArgsReplace {
        call_id: "c1".into(),
        arguments: r#"{"path":"b.txt"}"#.into(),
    });
    let done = acc.finish();
    assert_eq!(done.calls.len(), 1, "the closed call is unchanged");
    assert_eq!(done.calls[0].arguments, "{}");
    assert!(
        matches!(&done.errors[..], [ProtocolError::DeltaWithoutStart { call_id }] if call_id == "c1"),
        "the orphaned replace is recorded: {:?}",
        done.errors
    );
}

// The accessor is what a caller inspects **while** the stream is running, before
// `finish` consumes the accumulator: a violation has to be visible as it
// happens, not only in the final report.
// Verifies: FR-PROV-8 (a recorded protocol error is readable before the stream ends)
#[test]
fn recorded_errors_are_readable_before_the_stream_ends() {
    let mut acc = ToolCallAccumulator::default();
    acc.handle(delta("ghost", "{}"));
    assert!(
        matches!(acc.errors(), [ProtocolError::DeltaWithoutStart { call_id }] if call_id == "ghost"),
        "the live accessor returns the recorded error: {:?}",
        acc.errors()
    );

    // And the accessor is a view, not a drain: `finish` still reports it.
    let done = acc.finish();
    assert!(
        matches!(&done.errors[..], [ProtocolError::DeltaWithoutStart { call_id }] if call_id == "ghost")
    );
}

// Gh #624 §1: a `Closed` id is a **tombstone**. Before the state table, a
// closed call was simply removed from the open list, so a reused id re-opened
// it and the response ended with the same call twice - which the host would
// run twice.
// Verifies: FR-PROV-8 (a reused call id cannot re-open a closed call)
#[test]
fn a_reused_call_id_cannot_reopen_a_closed_call() {
    let mut acc = ToolCallAccumulator::default();
    acc.handle(start("c1", "read"));
    acc.handle(delta("c1", r#"{"path":"a"}"#));
    acc.handle(StreamEvent::ToolCallEnd {
        call_id: "c1".into(),
    });
    // The server reuses the id for a second call.
    acc.handle(start("c1", "write"));
    acc.handle(delta("c1", r#"{"path":"b"}"#));
    acc.handle(StreamEvent::ToolCallEnd {
        call_id: "c1".into(),
    });

    let done = acc.finish();
    let ids: Vec<&str> = done.calls.iter().map(|c| c.call_id.as_str()).collect();
    assert_eq!(ids, vec!["c1"], "exactly one call, not two: {ids:?}");
    assert_eq!(
        done.calls[0].arguments, r#"{"path":"a"}"#,
        "and it is the call that actually closed, not a stitch of both"
    );
    assert!(
        done.errors
            .iter()
            .any(|e| matches!(e, ProtocolError::ReopenedClosedCall { call_id } if call_id == "c1")),
        "the reuse is reported: {:?}",
        done.errors
    );
}

// Gh #624 §1: a call cut mid-arguments is **incomplete**, never a call. The
// decoders used to fabricate `ToolCallEnd` at EOF, so the accumulator reported
// a clean stream and the host ran a JSON prefix.
// Verifies: FR-PROV-8 (a premature end yields a truncation, not a call)
#[test]
fn a_premature_eof_yields_a_truncation_not_a_call() {
    let mut acc = ToolCallAccumulator::default();
    acc.handle(start("c1", "shell"));
    acc.handle(delta("c1", r#"{"command":"rm -rf tm"#));

    let done = acc.finish();
    assert!(done.calls.is_empty(), "the half-arrived call never closes");
    assert_eq!(done.incomplete, vec!["c1".to_string()]);
    assert!(done.errors.iter().any(
        |e| matches!(e, ProtocolError::StreamEndedWithOpenCall { call_id } if call_id == "c1")
    ));
}

// Gh #624 §1: a batch is all-or-nothing once one of its calls is broken. The
// host refuses the batch in `reject_incomplete`; this row pins the fact the
// host decides on.
// Verifies: FR-PROV-8 (a partial batch is reported as incomplete)
#[test]
fn a_partial_batch_reports_the_batch_incomplete() {
    let mut acc = ToolCallAccumulator::default();
    // Call 1 closes cleanly, call 2 is cut mid-arguments.
    acc.handle(start("c1", "read"));
    acc.handle(delta("c1", r#"{"path":"a"}"#));
    acc.handle(StreamEvent::ToolCallEnd {
        call_id: "c1".into(),
    });
    acc.handle(start("c2", "write"));
    acc.handle(delta("c2", r#"{"path":"b""#));

    let done = acc.finish();
    assert_eq!(
        done.calls.len(),
        1,
        "the closed sibling is still reported..."
    );
    assert_eq!(
        done.incomplete,
        vec!["c2".to_string()],
        "...and the cut one is named, so the host can refuse the whole batch"
    );
}

// Gh #624 §1: the anti-regression. A clean stream is unchanged: N calls in, N
// calls out, same order, no errors, nothing incomplete.
// Verifies: FR-PROV-8 (a clean stream is unchanged)
#[test]
fn a_clean_stream_is_unchanged() {
    let mut acc = ToolCallAccumulator::default();
    for (id, name) in [("c1", "read"), ("c2", "write"), ("c3", "shell")] {
        acc.handle(start(id, name));
        acc.handle(delta(id, r#"{"ok":true}"#));
        acc.handle(StreamEvent::ToolCallEnd { call_id: id.into() });
    }
    let done = acc.finish();
    let ids: Vec<(&str, &str)> = done
        .calls
        .iter()
        .map(|c| (c.call_id.as_str(), c.arguments.as_str()))
        .collect();
    assert_eq!(
        ids,
        vec![
            ("c1", r#"{"ok":true}"#),
            ("c2", r#"{"ok":true}"#),
            ("c3", r#"{"ok":true}"#)
        ]
    );
    assert!(done.errors.is_empty(), "{:?}", done.errors);
    assert!(done.incomplete.is_empty());
}
