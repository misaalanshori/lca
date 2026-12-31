//! Protocol type tests: the serialized shapes are what `docs/session-log-format.md`
//! and `docs/headless.md` promise, so they are pinned here.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code: a panic here is a failed assertion.
use lca_protocol::record::{PermissionDecision, ToolSource};
use lca_protocol::{
    ChatMessage, ContentBlock, FORMAT_VERSION, MessageRole, Record, StreamEvent, ToolCall,
    ToolResult, ToolResultStatus, ToolSpec, Usage,
};

// Verifies: FR-CORE-8 (usage record carries cache counts separately)
#[test]
fn usage_records_cache_fields_separately_from_ordinary_tokens() {
    let usage: Usage = serde_json::from_str(
        r#"{"input":40,"output":12,"cache_read":1200,"cache_write":0,"cache_write_1h":64,"cost":0.01}"#,
    )
    .expect("usage parses");
    assert_eq!(usage.input, 40);
    assert_eq!(usage.output, 12);
    assert_eq!(usage.cache_read, 1200);
    assert_eq!(usage.cache_write_1h, 64);
    assert_eq!(
        usage.prompt_tokens(),
        usage.input + usage.cache_read + usage.cache_write + usage.cache_write_1h
    );
    assert!(usage.reported_cache());
}

#[test]
fn usage_without_cache_activity_reports_no_cache() {
    let usage = Usage::default();
    assert_eq!(usage.prompt_tokens(), 0);
    assert!(!usage.reported_cache());
}

// Verifies: FR-CORE-8 (a zero-cost default never fails to serialize)
#[test]
fn usage_round_trips_with_all_counts_present_when_zero() {
    let usage = Usage::default();
    let json = serde_json::to_string(&usage).expect("serialize");
    // Consumers get one stable shape: every count is present, zero or not.
    for field in [
        "input",
        "output",
        "cache_read",
        "cache_write",
        "cache_write_1h",
        "cost",
    ] {
        assert!(
            json.contains(&format!(r#""{field}""#)),
            "{field} missing from {json}"
        );
    }
    let back: Usage = serde_json::from_str(&json).expect("parse");
    assert_eq!(back, usage);
}

// The documented example line from docs/session-log-format.md must parse.
#[test]
fn documented_user_record_example_parses() {
    let line = r#"{"v":1,"t":"user","ts":1758326400123,"id":"01J...","content":"add a test for the parser"}"#;
    let record: Record = serde_json::from_str(line).expect("example parses");
    match record {
        Record::User {
            v, ts, id, content, ..
        } => {
            assert_eq!(v, FORMAT_VERSION);
            assert_eq!(ts, 1758326400123);
            assert_eq!(id, "01J...");
            assert_eq!(content, "add a test for the parser");
        }
        other => panic!("wrong record: {other:?}"),
    }
}

/// Every record variant with its spec type tag, for the tests below.
fn sample_records() -> Vec<(Record, &'static str)> {
    let ts = 0;
    vec![
        (
            Record::SessionStart {
                v: 1,
                ts,
                agent_version: "0.1.0".into(),
                abi_version: "0.1".into(),
                working_dir: "/w".into(),
            },
            "session-start",
        ),
        (
            Record::User {
                v: 1,
                ts,
                id: "a".into(),
                parent: None,
                content: String::new(),
                attachments: vec![],
                queue: None,
            },
            "user",
        ),
        (
            Record::Assistant {
                v: 1,
                ts,
                id: "a".into(),
                parent: None,
                content: vec![],
                reasoning: None,
                reasoning_signature: None,
                provider_thinking_level: None,
                model: None,
                provider: None,
                usage: None,
            },
            "assistant",
        ),
        (
            Record::ToolCall {
                v: 1,
                ts,
                id: "a".into(),
                parent: None,
                call_id: "c".into(),
                name: "n".into(),
                arguments: "{}".into(),
                source: ToolSource::Builtin,
            },
            "tool-call",
        ),
        (
            Record::ToolResult {
                v: 1,
                ts,
                id: "a".into(),
                parent: None,
                call_id: "c".into(),
                status: ToolResultStatus::Ok,
                content: None,
                attachment: None,
                truncated: false,
                duration_ms: None,
                exit_code: None,
                nested: Vec::new(),
                full_output_path: None,
                images: Vec::new(),
            },
            "tool-result",
        ),
        (
            Record::Permission {
                v: 1,
                ts,
                id: "a".into(),
                parent: None,
                action: "run ls".into(),
                decision: PermissionDecision::Once,
                pattern: None,
            },
            "permission",
        ),
        (
            Record::ExtensionEvent {
                v: 1,
                ts,
                id: "a".into(),
                parent: None,
                extension: "e".into(),
                event: "load".into(),
                detail: String::new(),
            },
            "extension-event",
        ),
        (
            Record::Compaction {
                v: 1,
                ts,
                id: "a".into(),
                parent: None,
                replaced_from: "1".into(),
                replaced_to: "2".into(),
                first_kept_id: String::new(),
                read_files: Vec::new(),
                modified_files: Vec::new(),
                system_prompt: None,
                summary: "s".into(),
                strategy: "compaction-default".into(),
                usage: None,
            },
            "compaction",
        ),
        (
            Record::ForkPoint {
                v: 1,
                ts,
                id: "a".into(),
                parent_session: "p".into(),
                record_id: "r".into(),
            },
            "fork-point",
        ),
        (
            Record::ModelChange {
                v: 1,
                ts,
                id: "a".into(),
                parent: None,
                from: None,
                to: "m".into(),
                provider: "p".into(),
                profile: None,
            },
            "model-change",
        ),
        (
            Record::ThinkingLevelChange {
                v: 1,
                ts,
                id: "a".into(),
                parent: None,
                level: "high".into(),
            },
            "thinking-level-change",
        ),
        (
            Record::Usage {
                v: 1,
                ts,
                id: "a".into(),
                parent: None,
                kind: "cache_warm".into(),
                provider: Some("p".into()),
                model: Some("m".into()),
                usage: Usage::default(),
            },
            "usage",
        ),
        (
            Record::Label {
                v: 1,
                ts,
                id: "a".into(),
                parent: None,
                target_id: "r".into(),
                label: Some("checkpoint-1".into()),
            },
            "label",
        ),
        (
            Record::SessionInfo {
                v: 1,
                ts,
                id: "a".into(),
                parent: None,
                name: "Refactor auth module".into(),
            },
            "session-info",
        ),
        (
            Record::Custom {
                v: 1,
                ts,
                id: "a".into(),
                parent: None,
                custom_type: "my-extension".into(),
                data: serde_json::json!({"count": 42}),
            },
            "custom",
        ),
        (
            Record::CustomMessage {
                v: 1,
                ts,
                id: "a".into(),
                parent: None,
                custom_type: "my-extension".into(),
                content: "Injected context...".into(),
                display: true,
                details: None,
            },
            "custom-message",
        ),
        (
            Record::ContextEdit {
                v: 1,
                ts,
                id: "a".into(),
                parent: None,
                target_id: "r".into(),
                replacement: None,
            },
            "context-edit",
        ),
        (
            Record::SessionEnd {
                v: 1,
                ts,
                id: "a".into(),
                parent: None,
            },
            "session-end",
        ),
        (
            Record::BranchPoint {
                v: 1,
                ts,
                id: "b".into(),
                target_id: "a".into(),
            },
            "branch-point",
        ),
        (
            Record::BranchSummary {
                v: 1,
                ts,
                id: "c".into(),
                parent: Some("a".into()),
                from_id: Some("z".into()),
                summary: "tried X".into(),
                usage: None,
            },
            "branch-summary",
        ),
    ]
}

// Verifies: the 0.6 freeze (gh #37) - a pre-linkage log line with no
// `parent` field reads back with `parent: None`, so old sessions load
// unchanged under the branch walk's log-order fallback.
#[test]
fn pre_linkage_lines_parse_with_absent_parent() {
    let line = r#"{"v":1,"t":"user","ts":7,"id":"a","content":"hi"}"#;
    let record: Record = serde_json::from_str(line).expect("old line parses");
    assert_eq!(record.parent(), None);
    assert_eq!(record.id(), Some("a"));
    let line = r#"{"v":1,"t":"assistant","ts":8,"id":"b","content":[]}"#;
    let record: Record = serde_json::from_str(line).expect("old line parses");
    assert_eq!(record.parent(), None);
}

#[test]
fn record_type_tags_match_the_spec() {
    for (record, tag) in sample_records() {
        assert_eq!(record.type_tag(), tag, "{record:?}");
    }
}

// The log is the authority for everything (docs/session-log-format.md):
// what is written must read back as the same record, for every variant.
#[test]
fn every_record_variant_round_trips_through_json() {
    for (record, _) in sample_records() {
        let json = serde_json::to_string(&record).expect("serialize");
        let back: Record = serde_json::from_str(&json).expect("parse");
        assert_eq!(back, record, "round trip for {}", record.type_tag());
    }
}

// Verifies: the ABI freeze gate (docs/abi-versioning.md): every type that
// crosses the extension boundary carries a reserved `extras` map, and it
// round-trips, so new non-structural data rides without a shape change.
#[test]
fn abi_crossing_types_round_trip_their_extras() {
    let mut spec = ToolSpec {
        name: "t".into(),
        description: "d".into(),
        parameters: serde_json::json!({"type": "object"}),
        output_schema: None,
        exposure: lca_protocol::ToolExposure::Direct,
        namespace: None,
        annotations: None,
        extras: Default::default(),
    };
    spec.extras.insert("key".into(), "value".into());
    let back: ToolSpec = round_trip(&spec);
    assert_eq!(back, spec);
    assert_eq!(back.extras.get("key").map(String::as_str), Some("value"));

    let call = ToolCall {
        call_id: "c".into(),
        name: "t".into(),
        arguments: "{}".into(),
        parent_call_id: None,
    };
    assert_eq!(round_trip::<ToolCall>(&call), call);

    let mut result = ToolResult::ok("c", "out");
    result.extras.insert("attachment".into(), "deadbeef".into());
    let back: ToolResult = round_trip(&result);
    assert_eq!(back, result);
    assert_eq!(
        back.extras.get("attachment").map(String::as_str),
        Some("deadbeef")
    );

    let mut message = ChatMessage::text(MessageRole::User, "hi");
    message.extras.insert("key".into(), "value".into());
    assert_eq!(round_trip::<ChatMessage>(&message), message);

    let mut usage = Usage::default();
    usage.extras.insert("provider_region".into(), "eu".into());
    assert_eq!(round_trip::<Usage>(&usage), usage);
}

fn round_trip<T: serde::Serialize + serde::de::DeserializeOwned>(value: &T) -> T {
    let json = serde_json::to_string(value).expect("serialize");
    serde_json::from_str(&json).expect("parse")
}

#[test]
fn records_serialize_with_v_t_ts_first() {
    let record = Record::User {
        v: FORMAT_VERSION,
        ts: 7,
        id: "x".into(),
        parent: None,
        content: "hi".into(),
        attachments: vec![],
        queue: None,
    };
    let json = serde_json::to_string(&record).expect("serialize");
    let value: serde_json::Value = serde_json::from_str(&json).expect("valid json");
    // The log line carries the three framing fields before anything
    // type-specific; JSON object order is not semantic, so assert presence.
    assert_eq!(value["v"], 1);
    assert_eq!(value["t"], "user");
    assert_eq!(value["ts"], 7);
    assert_eq!(value["content"], "hi");
}

// Verifies: FR-TOOL-7 (truncated flag survives the log round trip)
#[test]
fn tool_result_carries_truncated_flag() {
    let mut result = ToolResult::ok("call-1", "output");
    result.truncated = true;
    let json = serde_json::to_string(&result).expect("serialize");
    let back: ToolResult = serde_json::from_str(&json).expect("parse");
    assert!(back.truncated);
    assert_eq!(back.status, ToolResultStatus::Ok);
}

// Verifies: gh #40 (structured shell results): `exit_code` and
// `full_output_path` serialize when set and vanish when absent, so old
// consumers ignore the additions (headless contract).
#[test]
fn tool_result_structured_fields_round_trip_and_skip_when_absent() {
    let mut result = ToolResult::ok("call-1", "output");
    result.exit_code = Some(3);
    result.full_output_path = Some("/tmp/attachments/abc".into());
    let json = serde_json::to_string(&result).expect("serialize");
    assert!(json.contains(r#""exit_code":3"#), "{json}");
    assert!(
        json.contains(r#""full_output_path":"/tmp/attachments/abc""#),
        "{json}"
    );
    let back: ToolResult = serde_json::from_str(&json).expect("parse");
    assert_eq!(back.exit_code, Some(3));
    assert_eq!(
        back.full_output_path.as_deref(),
        Some("/tmp/attachments/abc")
    );

    let plain = serde_json::to_string(&ToolResult::ok("c", "")).expect("serialize");
    assert!(!plain.contains("exit_code"), "absent fields skip: {plain}");
    assert!(
        !plain.contains("full_output_path"),
        "absent fields skip: {plain}"
    );
}

#[test]
fn tool_result_statuses_match_headless_vocabulary() {
    for (result, expected) in [
        (ToolResult::ok("c", ""), "ok"),
        (ToolResult::error("c", ""), "error"),
        (ToolResult::denied("c", "no"), "denied"),
        (ToolResult::timeout("c", ""), "timeout"),
    ] {
        let json = serde_json::to_string(&result).expect("serialize");
        assert!(
            json.contains(&format!(r#""status":"{expected}""#)),
            "{json}"
        );
    }
}

// Verifies: FR-PROV-7 and FR-PROV-8 (stream event vocabulary is explicit)
#[test]
fn stream_event_tags_match_the_typed_cases() {
    for (event, tag) in [
        (StreamEvent::TextDelta { delta: "x".into() }, "text-delta"),
        (
            StreamEvent::ReasoningDelta { delta: "x".into() },
            "reasoning-delta",
        ),
        (
            StreamEvent::ToolCallStart {
                call_id: "c".into(),
                name: "n".into(),
            },
            "tool-call-start",
        ),
        (
            StreamEvent::ToolCallArgDelta {
                call_id: "c".into(),
                delta: "{}".into(),
            },
            "tool-call-arg-delta",
        ),
        (
            StreamEvent::ToolCallArgsReplace {
                call_id: "c".into(),
                arguments: "{}".into(),
            },
            "tool-call-args-replace",
        ),
        (
            StreamEvent::ToolCallEnd {
                call_id: "c".into(),
            },
            "tool-call-end",
        ),
        (
            StreamEvent::Usage {
                usage: Usage::default(),
            },
            "usage",
        ),
        (
            StreamEvent::Error {
                message: "m".into(),
                retryable: false,
            },
            "error",
        ),
        (
            StreamEvent::VendorEvent {
                kind: "k".into(),
                payload: serde_json::json!({}),
            },
            "vendor-event",
        ),
    ] {
        let json = serde_json::to_string(&event).expect("serialize");
        assert!(json.contains(&format!(r#""type":"{tag}""#)), "{json}");
    }
}

#[test]
fn vendor_event_is_the_reserved_escape_hatch() {
    let event = StreamEvent::VendorEvent {
        kind: "safety-filters".into(),
        payload: serde_json::json!({"blocked": false}),
    };
    assert!(event.is_vendor());
    assert!(!StreamEvent::TextDelta { delta: "x".into() }.is_vendor());
}

#[test]
fn chat_messages_carry_tool_calls_and_results() {
    let call = ChatMessage {
        role: MessageRole::Assistant,
        content: vec![ContentBlock::ToolCall {
            call_id: "c1".into(),
            name: "read".into(),
            arguments: r#"{"path":"a"}"#.into(),
        }],
        tool_calls: vec![ToolCall {
            call_id: "c1".into(),
            name: "read".into(),
            arguments: r#"{"path":"a"}"#.into(),
            parent_call_id: None,
        }],
        tool_call_id: None,
        usage: None,
        extras: Default::default(),
    };
    let json = serde_json::to_string(&call).expect("serialize");
    assert!(json.contains(r#""tool_calls""#));

    let result = ChatMessage::tool_result("c1", "contents");
    assert_eq!(result.tool_call_id.as_deref(), Some("c1"));
    assert_eq!(result.role, MessageRole::Tool);
    assert_eq!(result.plain_text(), "contents");
}

// Verifies: gh #41 (pi's `thinkingSignature`/`providerThinkingLevel`
// row) — the assistant record persists both, and a log written before
// the fields existed still loads (the session-log unknown-fields
// rule: additive `Option` fields under `default` + `skip`).
#[test]
fn assistant_thinking_fields_round_trip_and_old_logs_load() {
    let record = Record::Assistant {
        v: 1,
        ts: 1,
        id: "a".into(),
        parent: None,
        content: vec![ContentBlock::Reasoning {
            reasoning: "because".into(),
            signature: Some("sig-bytes".into()),
        }],
        reasoning: Some("because".into()),
        reasoning_signature: Some("sig-bytes".into()),
        provider_thinking_level: Some("high".into()),
        model: None,
        provider: None,
        usage: None,
    };
    let json = serde_json::to_string(&record).expect("serialize");
    for field in [
        "\"reasoning_signature\":\"sig-bytes\"",
        "\"provider_thinking_level\":\"high\"",
        "\"signature\":\"sig-bytes\"",
    ] {
        assert!(json.contains(field), "the field persists: {json}");
    }
    let back: Record = serde_json::from_str(&json).expect("round trip");
    assert!(
        matches!(
            back,
            Record::Assistant {
                reasoning_signature: Some(_),
                provider_thinking_level: Some(_),
                ..
            }
        ),
        "the fields survive: {json}"
    );

    // A 0.5-era assistant line without the fields loads with `None`s.
    let old = r#"{"t":"assistant","v":1,"ts":1,"id":"a","content":[],"model":"m"}"#;
    let back: Record = serde_json::from_str(old).expect("old logs load");
    assert!(
        matches!(
            back,
            Record::Assistant {
                reasoning_signature: None,
                provider_thinking_level: None,
                ..
            }
        ),
        "absent fields default: {old}"
    );
}

// Verifies: gh #113 - a tool-result line written before `images`
// existed still loads, with no images (backward-compatible
// deserialization: the field defaults, no format bump needed). The
// line uses the real wire shape (`t` tag; variant fields keep their
// Rust names).
#[test]
fn old_tool_result_lines_without_images_still_load() {
    let record: Record = serde_json::from_str(
        r#"{"t":"tool-result","v":1,"ts":2,"id":"r1","call_id":"call-1","status":"ok","content":"done"}"#,
    )
    .expect("old line parses");
    match record {
        Record::ToolResult { images, .. } => assert!(images.is_empty()),
        other => panic!("a tool result, not {}", other.type_tag()),
    }
}

// Verifies: gh #214 - old `tool-result` lines without `duration_ms`
// load with `None` (no format bump); new ones round-trip it.
#[test]
fn tool_result_duration_is_backward_compatible() {
    let old: Record = serde_json::from_str(
        r#"{"v":1,"t":"tool-result","ts":1,"id":"r1","call_id":"c1","status":"ok","content":"out","truncated":false}"#,
    )
    .expect("old lines parse");
    let lca_protocol::Record::ToolResult { duration_ms, .. } = old else {
        panic!("parsed as tool-result");
    };
    assert_eq!(duration_ms, None);
    let result = ToolResult::ok("c1", "out");
    assert_eq!(result.duration_ms, None, "constructors default to none");
    let json = serde_json::to_string(&result).expect("serialize");
    assert!(!json.contains("duration_ms"), "absent serializes absent");
}

// ---- gh #276: partial usage reports merge instead of overwriting ----

// Verifies: gh #276 (a later non-zero counter wins per field; zero never
// erases what an earlier event reported)
#[test]
fn a_partial_report_absorbs_per_field_without_erasing() {
    // Anthropic's shape: `message_start` carries input/cache (output 0),
    // `message_delta` carries output (input/cache 0).
    let mut merged = Usage {
        input: 1200,
        cache_read: 4000,
        cache_write: 300,
        cache_write_1h: 64,
        ..Default::default()
    };
    merged.absorb(&Usage {
        output: 87,
        ..Default::default()
    });
    assert_eq!(
        (
            merged.input,
            merged.output,
            merged.cache_read,
            merged.cache_write,
            merged.cache_write_1h
        ),
        (1200, 87, 4000, 300, 64),
        "the delta's zeros must not erase the start's prompt counts"
    );
    assert_eq!(merged.prompt_tokens(), 300 + 1200 + 4000 + 64);
}

// Verifies: gh #276 (a later non-zero value is a refinement, and wins)
#[test]
fn a_refined_counter_replaces_the_earlier_estimate() {
    let mut merged = Usage {
        input: 10,
        output: 3,
        ..Default::default()
    };
    merged.absorb(&Usage {
        input: 10,
        output: 42,
        ..Default::default()
    });
    assert_eq!((merged.input, merged.output), (10, 42));
}

// Verifies: gh #276 (a single full report absorbs to exactly itself -
// the OpenAI shape stays byte-identical)
#[test]
fn absorbing_one_complete_report_is_the_old_assignment() {
    let reported = Usage {
        input: 500,
        output: 60,
        cache_read: 900,
        cache_write: 100,
        cache_write_1h: 5,
        cost: 0.021,
        cost_input: 0.01,
        cost_cache_read: 0.008,
        cost_cache_write: 0.003,
        extras: Default::default(),
    };
    let mut merged = Usage::default();
    merged.absorb(&reported);
    assert_eq!(merged, reported, "one event is assignment, not a merge");
}

// Verifies: gh #276 (a non-zero cost report is authoritative whole -
// total and breakdown - because a provider that prices at the end is
// defining the cost, not adding a delta)
#[test]
fn a_later_cost_report_replaces_the_whole_cost_breakdown() {
    let mut merged = Usage {
        cost: 0.0,
        cost_input: 0.0,
        cost_cache_read: 0.0,
        cost_cache_write: 0.0,
        ..Default::default()
    };
    merged.absorb(&Usage {
        cost: 0.0300,
        cost_input: 0.012,
        cost_cache_read: 0.015,
        cost_cache_write: 0.003,
        ..Default::default()
    });
    assert!((merged.cost - 0.03).abs() < 1e-12);
    assert!((merged.cost_input - 0.012).abs() < 1e-12);
    assert!((merged.cost_cache_read - 0.015).abs() < 1e-12);
    assert!((merged.cost_cache_write - 0.003).abs() < 1e-12);
}

// Verifies: gh #276 (a zero cost in the later report keeps the earlier
// cost - the same "zero means not reported here" rule as the counters)
#[test]
fn a_zero_cost_report_keeps_the_earlier_cost() {
    let mut merged = Usage {
        cost: 0.05,
        cost_input: 0.02,
        ..Default::default()
    };
    merged.absorb(&Usage {
        output: 12,
        ..Default::default()
    });
    assert!((merged.cost - 0.05).abs() < 1e-12);
    assert!((merged.cost_input - 0.02).abs() < 1e-12);
    assert_eq!(merged.output, 12);
}

// Verifies: gh #276 (extras merge additively in the non-structural map:
// a later key wins, an earlier key not resent survives)
#[test]
fn extras_merge_key_by_key() {
    let mut merged = Usage::default();
    merged.extras.insert("kept".to_string(), "1".to_string());
    merged
        .extras
        .insert("updated".to_string(), "old".to_string());
    merged.absorb(&Usage {
        extras: [("updated".to_string(), "new".to_string())]
            .into_iter()
            .collect(),
        ..Default::default()
    });
    assert_eq!(merged.extras.get("kept").map(String::as_str), Some("1"));
    assert_eq!(
        merged.extras.get("updated").map(String::as_str),
        Some("new")
    );
}

// Verifies: gh #339 finding 4 - the family tag keeps reasoning apart from answer
// text. `ReasoningDelta` answered `"text"`, the same word as `TextDelta`, so a
// consumer keying on `event_type()` could not tell a model's thinking from what it
// said. Nothing in the workspace called this (the headless envelopes come from
// `TurnEvent` in `lca-cli`), which is why the bug survived: the row is on the
// vocabulary itself, so a future caller inherits a distinction instead of the bug.
#[test]
fn stream_event_family_tags_keep_reasoning_apart() {
    let text = StreamEvent::TextDelta { delta: "x".into() };
    let reasoning = StreamEvent::ReasoningDelta { delta: "y".into() };
    assert_eq!(text.event_type(), "text");
    assert_eq!(
        reasoning.event_type(),
        "reasoning",
        "reasoning is not answer text"
    );
    assert_ne!(
        text.event_type(),
        reasoning.event_type(),
        "the two text families must not collide"
    );
    // The tool-call family is deliberately coarse: three variants, one word, so a
    // consumer can group them without matching each case.
    for event in [
        StreamEvent::ToolCallStart {
            call_id: "c".into(),
            name: "n".into(),
        },
        StreamEvent::ToolCallArgDelta {
            call_id: "c".into(),
            delta: "{}".into(),
        },
        StreamEvent::ToolCallEnd {
            call_id: "c".into(),
        },
    ] {
        assert_eq!(event.event_type(), "tool-call");
    }
}
