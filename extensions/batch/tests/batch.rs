//! The deterministic `batch` tool core and its parser (gh #54 slice 1).
//!
//! These rows pin the argument grammar, the per-call filters and their
//! markers, the batch-wide budget arithmetic, the failing-call continuation,
//! the named refusals, and the untrusted-input property: malformed arguments
//! never panic and every refusal names the rule.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code: a panic here is a failed assertion.

use std::cell::RefCell;
use std::collections::HashMap;

use batch::{
    BatchArgs, BatchCall, DEFAULT_TOTAL_CHARS, MANIFEST, MAX_CALLS, MAX_TOTAL_CHARS, NestedOutcome,
    ToolRunner, batch_tool_spec, execute_batch, manifest_grants, parse_batch_args, run_batch,
};
use proptest::prelude::*;
use serde_json::json;

/// A scripted runner: one canned outcome per tool name (missing names answer
/// ok with empty content), recording every call in order.
struct Scripted {
    replies: HashMap<String, NestedOutcome>,
    seen: RefCell<Vec<(String, String)>>,
}

impl Scripted {
    fn new(replies: Vec<(&str, NestedOutcome)>) -> Scripted {
        Scripted {
            replies: replies
                .into_iter()
                .map(|(name, outcome)| (name.to_string(), outcome))
                .collect(),
            seen: RefCell::new(Vec::new()),
        }
    }

    fn seen(&self) -> Vec<(String, String)> {
        self.seen.borrow().clone()
    }
}

impl ToolRunner for Scripted {
    fn execute(&self, name: &str, arguments: &str) -> NestedOutcome {
        self.seen
            .borrow_mut()
            .push((name.to_string(), arguments.to_string()));
        self.replies
            .get(name)
            .cloned()
            .unwrap_or_else(|| ok("", ""))
    }
}

fn ok(call_id: &str, content: &str) -> NestedOutcome {
    NestedOutcome {
        call_id: call_id.to_string(),
        is_error: false,
        content: content.to_string(),
    }
}

fn failed(call_id: &str, content: &str) -> NestedOutcome {
    NestedOutcome {
        call_id: call_id.to_string(),
        is_error: true,
        content: content.to_string(),
    }
}

// Verifies: the extension's manifest declares exactly the `tools` grant with
// its reason, and the native grants mirror it.
#[test]
fn the_manifest_declares_only_the_tools_grant() {
    assert!(MANIFEST.contains("name = \"batch\""), "{MANIFEST}");
    assert!(MANIFEST.contains("worlds = [\"tool\"]"), "{MANIFEST}");
    assert!(MANIFEST.contains("[capabilities.tools]"), "{MANIFEST}");
    assert_eq!(MANIFEST.matches("[capabilities.").count(), 1, "{MANIFEST}");
    assert!(MANIFEST.contains("reason = \""), "{MANIFEST}");
    let grants = manifest_grants();
    assert!(grants.tools, "the tools grant is set");
    assert!(!grants.fs_declared && !grants.process && !grants.pty);
    assert!(!grants.net_declared && !grants.completion && !grants.credentials);
}

// Verifies: gh #54 row - each call's `lines_containing` keeps only matching
// lines and reports how many were omitted; `max_chars` cuts the kept text and
// names how many characters were cut; both compose (filter first, then cut).
#[test]
fn a_calls_max_chars_and_lines_containing_filter_the_output_and_report_what_was_dropped() {
    let runner = Scripted::new(vec![
        (
            "filter",
            ok("c1/1", "alpha KEEP\nbeta drop\nKEEP gamma\ndelta drop"),
        ),
        ("cut", ok("c1/2", "abcdefghij")),
        ("both", ok("c1/3", "one KEEP\nno\nKEEP two three")),
        ("utf8", ok("c1/4", "ééééé")),
    ]);
    let args = json!({
        "calls": [
            {"tool": "filter", "lines_containing": "KEEP"},
            {"tool": "cut", "max_chars": 4},
            {"tool": "both", "lines_containing": "KEEP", "max_chars": 8},
            {"tool": "utf8", "max_chars": 2}
        ]
    })
    .to_string();
    let out = execute_batch(&runner, &args).expect("valid arguments run");

    assert_eq!(
        out,
        "[1] filter ok (c1/1)\n\
         alpha KEEP\n\
         KEEP gamma\n\
         [lines_containing: omitted 2 of 4 lines]\n\
         [2] cut ok (c1/2)\n\
         abcd\n\
         [max_chars: truncated 6 chars]\n\
         [3] both ok (c1/3)\n\
         one KEEP\n\
         [lines_containing: omitted 1 of 3 lines]\n\
         [max_chars: truncated 15 chars]\n\
         [4] utf8 ok (c1/4)\n\
         éé\n\
         [max_chars: truncated 3 chars]"
    );
    assert_eq!(
        runner.seen().len(),
        4,
        "every call in the list ran exactly once, in order"
    );
}

// Verifies: gh #54 row - the whole returned text never exceeds the budgeted
// value and is cut with a marker naming omitted characters and calls; the
// default and hard caps hold; tiny budgets never overflow.
#[test]
fn the_total_output_budget_caps_the_whole_batch_and_marks_the_cut() {
    let runner = Scripted::new(vec![
        ("a", ok("p/1", &"x".repeat(100))),
        ("b", ok("p/2", &"y".repeat(100))),
    ]);
    let full = run_batch(
        &runner,
        &BatchArgs {
            calls: vec![
                BatchCall {
                    tool: "a".to_string(),
                    arguments: "{}".to_string(),
                    max_chars: None,
                    lines_containing: None,
                },
                BatchCall {
                    tool: "b".to_string(),
                    arguments: "{}".to_string(),
                    max_chars: None,
                    lines_containing: None,
                },
            ],
            total_chars: MAX_TOTAL_CHARS,
        },
    );
    assert_eq!(full.chars().count(), 231);

    let budget = 120usize;
    let cut = run_batch(
        &runner,
        &BatchArgs {
            calls: vec![
                BatchCall {
                    tool: "a".to_string(),
                    arguments: "{}".to_string(),
                    max_chars: None,
                    lines_containing: None,
                },
                BatchCall {
                    tool: "b".to_string(),
                    arguments: "{}".to_string(),
                    max_chars: None,
                    lines_containing: None,
                },
            ],
            total_chars: budget,
        },
    );
    assert!(
        cut.chars().count() <= budget,
        "budget {} exceeded: {} chars",
        budget,
        cut.chars().count()
    );
    let marker_start = cut.find("[batch budget:").expect("the cut marker");
    let prefix = &cut[..marker_start];
    let marker = &cut[marker_start..];
    let omitted = full.chars().count() - prefix.trim_end_matches('\n').chars().count();
    assert!(
        marker.contains(&format!("omitted {omitted} chars")),
        "the marker names how many chars were cut: {marker}"
    );
    assert!(
        marker.contains("2 of 2 calls not fully shown"),
        "the marker names the omitted calls: {marker}"
    );
    assert!(prefix.starts_with("[1] a ok (p/1)\nxxx"), "{prefix}");

    // Every budget, including ones smaller than the marker itself, stays within
    // the requested number of characters.
    for small in [1usize, 2, 5, 10, 40, 80, 120, 232] {
        let out = execute_batch(
            &runner,
            &json!({
                "calls": [{"tool": "a"}, {"tool": "b"}],
                "total_chars": small
            })
            .to_string(),
        )
        .expect("valid budget");
        assert!(
            out.chars().count() <= small,
            "budget {small} exceeded: {} chars: {out}",
            out.chars().count()
        );
    }

    // The absent budget uses the named default and still cuts a long answer.
    let huge = Scripted::new(vec![(
        "a",
        ok("p/1", &"z".repeat(DEFAULT_TOTAL_CHARS + 500)),
    )]);
    let out = execute_batch(&huge, &json!({"calls": [{"tool": "a"}]}).to_string())
        .expect("valid arguments run");
    assert!(out.chars().count() <= DEFAULT_TOTAL_CHARS);
    assert!(
        out.contains("[batch budget: "),
        "the default budget cuts: {out}"
    );

    // Property: for arbitrary unicode output, filters, and budgets, the result
    // never exceeds the budget and never panics.
    proptest!(|(
        content in prop::collection::vec(any::<char>(), 0..600),
        budget in 1usize..600,
        max_chars in proptest::option::of(1usize..200),
        needle in proptest::option::of("[a-zA-Z0-9 ]{1,4}"),
    )| {
        let text: String = content.into_iter().collect();
        let runner = Scripted::new(vec![("t", ok("p/1", &text))]);
        let call = BatchCall {
            tool: "t".to_string(),
            arguments: "{}".to_string(),
            max_chars,
            lines_containing: needle,
        };
        let out = run_batch(
            &runner,
            &BatchArgs {
                calls: vec![call],
                total_chars: budget,
            },
        );
        prop_assert!(
            out.chars().count() <= budget,
            "budget {} exceeded by {} chars: {:?}",
            budget,
            out.chars().count(),
            out
        );
    });
}

// Verifies: gh #54 row - a failing nested call is reported with its error text
// and the batch continues; later calls still run and the batch itself succeeds.
#[test]
fn a_failing_nested_call_is_reported_with_its_error_and_the_batch_continues() {
    let runner = Scripted::new(vec![
        ("first", ok("p/1", "first-output")),
        ("bad", failed("p/2", "boom: permission denied")),
        ("last", ok("p/3", "last-output")),
    ]);
    let args = json!({
        "calls": [
            {"tool": "first"},
            {"tool": "bad"},
            {"tool": "last"}
        ]
    })
    .to_string();
    let out = execute_batch(&runner, &args).expect("a nested failure is not an argument refusal");

    assert_eq!(
        out,
        "[1] first ok (p/1)\nfirst-output\n\
         [2] bad error (p/2)\nboom: permission denied\n\
         [3] last ok (p/3)\nlast-output"
    );
    assert_eq!(
        runner
            .seen()
            .into_iter()
            .map(|(name, _)| name)
            .collect::<Vec<_>>(),
        vec!["first", "bad", "last"],
        "the batch continued after the failing call"
    );
}

// Verifies: gh #54 row - invalid arguments and more than the call cap are
// refused by name, with the cap or rule in the message.
#[test]
fn the_batch_tool_refuses_invalid_arguments_and_too_many_calls_by_name() {
    let too_many = json!({
        "calls": (0..MAX_CALLS + 1).map(|i| json!({"tool": format!("t{i}")})).collect::<Vec<_>>()
    })
    .to_string();
    let cases: Vec<(String, Vec<&str>)> = vec![
        ("not json".to_string(), vec!["batch:", "not valid JSON"]),
        ("[]".to_string(), vec!["JSON object"]),
        ("null".to_string(), vec!["JSON object"]),
        ("{}".to_string(), vec!["calls", "missing"]),
        (r#"{"calls":[]}"#.to_string(), vec!["calls", "at least one"]),
        (too_many, vec!["33", "32", "maximum"]),
        (r#"{"calls":[1]}"#.to_string(), vec!["call 1", "object"]),
        (r#"{"calls":[{}]}"#.to_string(), vec!["call 1", "tool"]),
        (
            r#"{"calls":[{"tool":""}]}"#.to_string(),
            vec!["call 1", "non-empty", "tool"],
        ),
        (
            r#"{"calls":[{"tool":"   "}]}"#.to_string(),
            vec!["call 1", "non-empty", "tool"],
        ),
        (
            r#"{"calls":[{"tool":"batch"}]}"#.to_string(),
            vec!["call 1", "batch", "recursion"],
        ),
        (
            r#"{"calls":[{"tool":"read","arguments":5}]}"#.to_string(),
            vec!["call 1", "arguments"],
        ),
        (
            r#"{"calls":[{"tool":"read","arguments":"not json"}]}"#.to_string(),
            vec!["call 1", "arguments", "not valid JSON"],
        ),
        (
            r#"{"calls":[{"tool":"read","arguments":"[]"}]}"#.to_string(),
            vec!["call 1", "arguments", "JSON object"],
        ),
        (
            r#"{"calls":[{"tool":"read","bogus":1}]}"#.to_string(),
            vec!["call 1", "bogus", "unknown field"],
        ),
        (
            r#"{"calls":[{"tool":"read"}],"bogus":1}"#.to_string(),
            vec!["bogus", "unknown field"],
        ),
        (
            r#"{"calls":[{"tool":"read","max_chars":0}]}"#.to_string(),
            vec!["call 1", "max_chars", "at least 1"],
        ),
        (
            r#"{"calls":[{"tool":"read","max_chars":-1}]}"#.to_string(),
            vec!["call 1", "max_chars", "integer"],
        ),
        (
            r#"{"calls":[{"tool":"read","max_chars":1.5}]}"#.to_string(),
            vec!["call 1", "max_chars", "integer"],
        ),
        (
            r#"{"calls":[{"tool":"read","max_chars":32001}]}"#.to_string(),
            vec!["call 1", "max_chars", "32001", "32000", "hard cap"],
        ),
        (
            r#"{"calls":[{"tool":"read","lines_containing":""}]}"#.to_string(),
            vec!["call 1", "lines_containing", "non-empty"],
        ),
        (
            r#"{"calls":[{"tool":"read","lines_containing":7}]}"#.to_string(),
            vec!["call 1", "lines_containing", "string"],
        ),
        (
            r#"{"calls":[{"tool":"read"}],"total_chars":0}"#.to_string(),
            vec!["total_chars", "at least 1"],
        ),
        (
            r#"{"calls":[{"tool":"read"}],"total_chars":32001}"#.to_string(),
            vec!["total_chars", "32001", "32000", "hard cap"],
        ),
        (
            r#"{"calls":[{"tool":"read"}],"total_chars":"10"}"#.to_string(),
            vec!["total_chars", "integer"],
        ),
    ];
    for (args, needles) in cases {
        let err = parse_batch_args(&args).expect_err(&format!("must refuse: {args}"));
        assert!(err.starts_with("batch: "), "{args} -> {err}");
        for needle in needles {
            assert!(err.contains(needle), "{args} -> `{err}` lacks `{needle}`");
        }
    }

    // Exactly the cap is accepted, and an arguments string is normalized to a
    // compact JSON object for the nested call.
    let at_cap = json!({
        "calls": (0..MAX_CALLS).map(|i| json!({"tool": format!("t{i}")})).collect::<Vec<_>>()
    })
    .to_string();
    let parsed = parse_batch_args(&at_cap).expect("32 calls are allowed");
    assert_eq!(parsed.calls.len(), MAX_CALLS);
    let parsed =
        parse_batch_args(r#"{"calls":[{"tool":"read","arguments":"{ \"path\": \"a.txt\" }"}]}"#)
            .expect("an arguments JSON object string is accepted");
    assert_eq!(parsed.calls[0].arguments, r#"{"path":"a.txt"}"#);
    assert_eq!(parsed.calls[0].tool, "read");
    let spec = batch_tool_spec();
    assert_eq!(spec.name, "batch");
    assert_eq!(spec.parameters["required"][0], "calls");
}

// Verifies: gh #54 acceptance criterion 2 (the untrusted-input parser row) -
// malformed arguments never panic, and every refusal starts with `batch: ` and
// names what was wrong.
#[test]
fn malformed_batch_arguments_never_panic_and_always_name_their_refusal() {
    struct AnyRunner;
    impl ToolRunner for AnyRunner {
        fn execute(&self, _name: &str, _arguments: &str) -> NestedOutcome {
            ok("p/1", "ok")
        }
    }
    let runner = AnyRunner;
    let corpus = [
        "",
        " ",
        "\u{0000}",
        "{",
        "}",
        "{\"calls\": [",
        "{\"calls\": [{\"tool\": \"read\"}],}",
        "{\"calls\": [{\"tool\": null}]}",
        "{\"calls\": [{\"tool\": \"read\", \"arguments\": {}}]}",
        "{\"calls\": [{\"tool\": \"read\", \"arguments\": \"{}\"}]}",
        "{\"calls\": [{\"tool\": \"read\", \"arguments\": \"{\\\"a\\\": 1}\"}]}",
        "{\"calls\": [{\"tool\": \"read\"}], \"total_chars\": null}",
        "{\"calls\": [{\"tool\": \"read\"}], \"total_chars\": []}",
        "{\"calls\": \"nope\"}",
        "{\"calls\": {}}",
        "{\"calls\": [\"x\"]}",
        "{\"calls\": [{\"tool\": \"read\", \"max_chars\": true}]}",
        "{\"calls\": [{\"tool\": \"read\", \"lines_containing\": null}]}",
    ];
    for input in corpus {
        match execute_batch(&runner, input) {
            Ok(_) => {}
            Err(reason) => {
                assert!(
                    reason.starts_with("batch: "),
                    "{input:?} -> refusal without the batch prefix: {reason:?}"
                );
                assert!(reason.len() > "batch: ".len(), "{input:?} -> empty refusal");
            }
        }
    }

    proptest!(|(input in prop::collection::vec(any::<char>(), 0..300))| {
        let text: String = input.into_iter().collect();
        match execute_batch(&runner, &text) {
            Ok(_) => {}
            Err(reason) => {
                prop_assert!(
                    reason.starts_with("batch: ") && reason.len() > "batch: ".len(),
                    "input {:?} refused without a named reason: {:?}",
                    text,
                    reason
                );
            }
        }
    });
}
