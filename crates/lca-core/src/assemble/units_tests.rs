//! The unit partition, pinned from the two consumers (gh #623): the compaction
//! cut and the assembly that follows it.
//!
//! The issue's brick is a *pair* of mistakes — the cut keeping a tool result
//! whose assistant it summarized, and the assembly then emitting a `role: tool`
//! message with no declaring assistant — so the rows here drive both, and the
//! property row drives them over generated logs rather than one hand-written
//! trace.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code: a panic here is a failed assertion.

use super::units::{UnitKind, snap, transcript_units, unit_at};
use super::{assemble, assemble_with};
use lca_protocol::{
    ContentBlock, FORMAT_VERSION, MessageRole, PermissionDecision, Record, ToolResultStatus,
    ToolSource, Usage,
};
use proptest::prelude::*;

fn user(id: &str, text: &str) -> Record {
    Record::User {
        v: FORMAT_VERSION,
        ts: 1,
        id: id.to_string(),
        parent: None,
        content: text.to_string(),
        attachments: Vec::new(),
        queue: None,
    }
}

fn assistant(id: &str, text: &str, prompt_tokens: u64) -> Record {
    Record::Assistant {
        v: FORMAT_VERSION,
        ts: 1,
        id: id.to_string(),
        parent: None,
        content: vec![ContentBlock::Text {
            text: text.to_string(),
        }],
        reasoning: None,
        reasoning_signature: None,
        provider_thinking_level: None,
        model: None,
        provider: None,
        usage: Some(Usage {
            input: prompt_tokens,
            ..Default::default()
        }),
    }
}

fn call(id: &str, call_id: &str) -> Record {
    Record::ToolCall {
        v: FORMAT_VERSION,
        ts: 1,
        id: id.to_string(),
        parent: None,
        call_id: call_id.to_string(),
        name: "read".to_string(),
        arguments: "{}".to_string(),
        source: ToolSource::Builtin,
    }
}

fn result(id: &str, call_id: &str) -> Record {
    Record::ToolResult {
        v: FORMAT_VERSION,
        ts: 1,
        id: id.to_string(),
        parent: None,
        call_id: call_id.to_string(),
        status: ToolResultStatus::Ok,
        content: Some(format!("result of {call_id}")),
        attachment: None,
        truncated: false,
        duration_ms: None,
        exit_code: None,
        nested: Vec::new(),
        full_output_path: None,
        images: Vec::new(),
    }
}

fn permission(id: &str) -> Record {
    Record::Permission {
        v: FORMAT_VERSION,
        ts: 1,
        id: id.to_string(),
        parent: None,
        action: "write a.txt".to_string(),
        decision: PermissionDecision::Once,
        pattern: None,
    }
}

/// An edit that hides one record from the model (`replacement: None`).
fn omission(target: &str) -> Record {
    Record::ContextEdit {
        v: FORMAT_VERSION,
        ts: 1,
        id: format!("edit-{target}"),
        parent: None,
        target_id: target.to_string(),
        replacement: None,
    }
}

/// The invariant the whole cycle is about: in an assembled request, every
/// `role: tool` message is preceded by an assistant declaring its `call_id`, and
/// every `tool_calls` entry is announced before its result.
fn unpaired_tool_messages(messages: &[lca_protocol::ChatMessage]) -> Vec<String> {
    let mut problems = Vec::new();
    let mut declared: std::collections::HashSet<String> = std::collections::HashSet::new();
    for (index, message) in messages.iter().enumerate() {
        if message.role == MessageRole::Assistant {
            // A tool message that answers an assistant *before* this one would
            // be legal (the declaring assistant is earlier still), so the set
            // accumulates rather than resets.
            for call in &message.tool_calls {
                declared.insert(call.call_id.clone());
            }
        }
        if message.role == MessageRole::Tool {
            match &message.tool_call_id {
                Some(call_id) if declared.contains(call_id) => {}
                Some(call_id) => problems.push(format!(
                    "message {index}: tool result for {call_id} with no declaring assistant"
                )),
                None => problems.push(format!("message {index}: tool result with no call id")),
            }
        }
    }
    problems
}

/// What the compaction's own path builds: a summary record followed by the kept
/// records (turn/persist.rs's shape).
fn compacted(summary: &str, kept: &[Record]) -> Vec<Record> {
    let mut out = vec![Record::Compaction {
        v: FORMAT_VERSION,
        ts: 1,
        id: "cmp".to_string(),
        parent: None,
        replaced_from: "x".to_string(),
        replaced_to: "y".to_string(),
        first_kept_id: kept.first().and_then(Record::id).unwrap_or("").to_string(),
        summary: summary.to_string(),
        strategy: "test".to_string(),
        usage: None,
        read_files: Vec::new(),
        modified_files: Vec::new(),
        system_prompt: None,
    }];
    out.extend_from_slice(kept);
    out
}

// Verifies: gh #623 - **every index of a multi-call turn snaps to a unit
// boundary, and the unit it belongs to is never split.** The table is the whole
// span: the assistant, both calls, a permission, both results, and the next
// assistant (the shape where the old retreat loops stopped early).
#[test]
fn a_cut_that_lands_inside_a_tool_span_moves_to_its_boundary() {
    let records = vec![
        user("u1", "go"),
        assistant("a1", "reading", 30_000),
        call("c1", "k1"),
        permission("p1"),
        result("r1", "k1"),
        call("c2", "k2"),
        result("r2", "k2"),
        assistant("a2", "done", 100_000),
    ];
    let units = transcript_units(&records);
    assert_eq!(units.len(), 3, "u1, the span, a2: {units:?}");
    assert_eq!(units[1].kind, UnitKind::ToolSpan);

    for index in 0..records.len() {
        let snapped = snap(&units, index);
        let unit = unit_at(&units, index).expect("every index is in a unit");
        assert!(
            snapped == unit.start || snapped == unit.end,
            "index {index} snapped to {snapped}, inside {unit:?}"
        );
        // Whatever the snap chose, no unit may be half-summarized: that is what
        // the assembly below asserts on the request it builds.
        let kept = &records[snapped..];
        let assembled = assemble(&compacted("sum", kept), "sys");
        assert_eq!(
            unpaired_tool_messages(&assembled.messages),
            Vec::<String>::new(),
            "snapping index {index} to {snapped} left an unpaired tool message"
        );
    }
}

// Verifies: gh #623 - **an assembled request never carries a tool result whose
// assistant it dropped.** The property drives the a real compaction shape: any
// log, any cut, the summary plus the kept tail - and the request must always be
// one a provider accepts.
// Verifies: the cut table above, generalized (a proptest over unit-shaped logs).
proptest! {
    #![proptest_config(ProptestConfig::with_cases(96))]

    #[test]
    fn a_compacted_session_never_sends_a_tool_result_without_its_assistant(
        turns in 1usize..5,
        calls_per_turn in 1usize..4,
        cut_at in 0usize..40,
        omission_index in proptest::option::of(0usize..40),
    ) {
        let mut records = Vec::new();
        for turn in 0..turns {
            records.push(user(&format!("u{turn}"), &format!("task {turn}")));
            records.push(assistant(&format!("a{turn}"), "working", 10_000 * (turn as u64 + 1)));
            for n in 0..calls_per_turn {
                let call_id = format!("k{turn}-{n}");
                records.push(call(&format!("c{turn}-{n}"), &call_id));
                if n % 2 == 0 {
                    records.push(permission(&format!("p{turn}-{n}")));
                }
                records.push(result(&format!("r{turn}-{n}"), &call_id));
            }
            records.push(assistant(&format!("a{turn}-final"), "done", 10_000 * (turn as u64 + 2)));
        }

        // Hide one record from the model, as a context edit does.
        let hidden = omission_index.filter(|index| *index < records.len());
        if let Some(id) = hidden.and_then(|index| records[index].id().map(str::to_string)) {
            records.push(omission(&id));
        }

        // The **real planner** decides the boundary (gh #623): a cut index,
        // a keep-recent budget, and the prompt size the walk starts from.
        let cut = cut_at % (records.len() + 1);
        let last_prompt = records
            .iter()
            .rev()
            .find_map(|record| match record {
                Record::Assistant { usage: Some(usage), .. } => {
                    Some(usage.input + usage.cache_read + usage.cache_write)
                }
                _ => None,
            })
            .unwrap_or(0);
        let keep_recent = (cut_at as u64 % 40) * 1_000;
        let plan = crate::compact::plan_cut(&records, cut, keep_recent, last_prompt);
        let units = transcript_units(&records);
        let boundary = plan.kept_start;
        let kept: Vec<Record> = records[boundary..].to_vec();
        let assembled = assemble(&compacted("summary", &kept), "sys");
        prop_assert_eq!(
            unpaired_tool_messages(&assembled.messages),
            Vec::<String>::new(),
            "cut {} (keep {}) kept from {} in {:?}",
            cut,
            keep_recent,
            boundary,
            records.iter().map(|r| r.id()).collect::<Vec<_>>()
        );
        // Every unit is wholly summarized or wholly kept.
        for unit in &units {
            let inside = unit.start >= boundary;
            let outside = unit.end <= boundary;
            prop_assert!(
                inside || outside,
                "unit {:?} straddles the snap at {}",
                unit,
                boundary
            );
        }
    }
}

// Verifies: gh #623 §4 - **a context edit keeps every tool call with its
// assistant.** Omitting an assistant hides its whole step: its calls do not
// graft onto an earlier turn's message and its results are refused. Omitting
// one result leaves the sibling results on *their own* assistant, with the
// omitted one healed rather than resurrected.
#[test]
fn a_context_edit_keeps_each_tool_call_with_its_assistant() {
    let records = vec![
        user("u1", "first"),
        assistant("a1", "reading", 10_000),
        call("c1", "k1"),
        result("r1", "k1"),
        call("c2", "k2"),
        result("r2", "k2"),
        user("u2", "second"),
        assistant("a2", "reading again", 20_000),
        call("c3", "k3"),
        result("r3", "k3"),
    ];
    // Omitting the **second** turn's assistant: its call must not graft onto
    // the *earlier* assistant. That is exactly what the old rule did - it
    // searched backwards for the last assistant message anywhere - and it is
    // the shape that makes a provider reject the request.
    let mut edited = records.clone();
    edited.push(omission("a2"));
    let assembled = assemble(&edited, "sys");
    assert_eq!(
        unpaired_tool_messages(&assembled.messages),
        Vec::<String>::new(),
        "{:?}",
        assembled.messages
    );
    let assistants: Vec<&lca_protocol::ChatMessage> = assembled
        .messages
        .iter()
        .filter(|message| message.role == MessageRole::Assistant)
        .collect();
    assert_eq!(assistants.len(), 1, "only a1 remains");
    let calls: Vec<&str> = assistants[0]
        .tool_calls
        .iter()
        .map(|call| call.call_id.as_str())
        .collect();
    assert_eq!(calls, vec!["k1", "k2"], "a1 keeps only its own calls");
    assert_eq!(
        assembled.orphaned_tool_results, 1,
        "a2's result is refused, not attached to a1"
    );

    // Omitting the first assistant refuses its calls' results too, and nothing
    // attaches to the later one.
    let mut edited = records.clone();
    edited.push(omission("a1"));
    let assembled = assemble(&edited, "sys");
    assert_eq!(
        unpaired_tool_messages(&assembled.messages),
        Vec::<String>::new(),
        "{:?}",
        assembled.messages
    );
    let later = assembled
        .messages
        .iter()
        .find(|message| message.role == MessageRole::Assistant)
        .expect("a2 survives");
    assert_eq!(later.tool_calls.len(), 1, "a2 keeps k3 alone");
    assert_eq!(later.tool_calls[0].call_id, "k3");
    assert_eq!(assembled.orphaned_tool_results, 2);

    // Omitting one result keeps the sibling on its own assistant; the omitted
    // result is not resurrected, and its call is healed rather than dangling.
    let mut edited = records.clone();
    edited.push(omission("r1"));
    let assembled = assemble(&edited, "sys");
    let first = assembled
        .messages
        .iter()
        .find(|message| message.role == MessageRole::Assistant)
        .expect("a1 survives");
    assert_eq!(first.tool_calls.len(), 2, "both calls still ride a1");
    let texts: Vec<String> = assembled
        .messages
        .iter()
        .filter(|message| message.role == MessageRole::Tool)
        .flat_map(|message| message.content.iter())
        .filter_map(|block| match block {
            ContentBlock::Text { text } => Some(text.clone()),
            _ => None,
        })
        .collect();
    assert!(
        texts.iter().any(|text| text.contains("result of k2")),
        "r2 keeps its own text: {texts:?}"
    );
    assert!(
        !texts.iter().any(|text| text.contains("result of k1")),
        "the omitted result's text is not resurrected: {texts:?}"
    );
    assert!(
        texts.iter().any(|text| text.contains("turn ended before")),
        "the declared call is healed with the stand-in: {texts:?}"
    );
    assert_eq!(assembled.orphaned_tool_results, 0);
}

// Verifies: gh #623 (the doubled block) - **one tool call reaches the wire
// once.** `persist_response` writes the call into the assistant's content and as
// its own record; the assembly used to emit both, so a transform extension saw
// each call twice.
#[test]
fn a_tool_call_reaches_the_wire_exactly_once() {
    let mut assistant_record = assistant("a1", "", 10_000);
    if let Record::Assistant { content, .. } = &mut assistant_record {
        content.push(ContentBlock::ToolCall {
            call_id: "k1".to_string(),
            name: "read".to_string(),
            arguments: "{}".to_string(),
        });
    }
    let records = vec![
        user("u1", "go"),
        assistant_record,
        call("c1", "k1"),
        result("r1", "k1"),
    ];
    let assembled = assemble_with(&records, "sys", &|_| None);
    let blocks: Vec<&ContentBlock> = assembled
        .messages
        .iter()
        .filter(|message| message.role == MessageRole::Assistant)
        .flat_map(|message| message.content.iter())
        .filter(|block| matches!(block, ContentBlock::ToolCall { .. }))
        .collect();
    assert_eq!(blocks.len(), 1, "one ToolCall block: {blocks:?}");
    let message = assembled
        .messages
        .iter()
        .find(|message| message.role == MessageRole::Assistant)
        .expect("the assistant message");
    assert_eq!(message.tool_calls.len(), 1, "and one declared call");
}

// Verifies: gh #623 - a log that already holds an orphaned tool result (written
// by a cut from before this cycle) assembles into a request a provider accepts,
// and says how many results it refused.
#[test]
fn a_pre_existing_orphan_is_refused_rather_than_sent() {
    let records = vec![
        user("u1", "go"),
        // a1 was summarized away by the old planner; c1/r1 survived it.
        call("c1", "k1"),
        result("r1", "k1"),
        assistant("a2", "final", 10_000),
    ];
    let assembled = assemble(&records, "sys");
    assert_eq!(
        unpaired_tool_messages(&assembled.messages),
        Vec::<String>::new(),
        "{:?}",
        assembled.messages
    );
    assert_eq!(assembled.orphaned_tool_results, 1, "the orphan was counted");
}
