//! Gh #649: `docs/session-log-format.md` still warned that omitting an assistant
//! message leaves provider-rejectable `tool` messages. Since gh #623 / ADR-0056
//! omission hides the whole indivisible unit and assembly drops + counts any
//! `tool-result` whose unit declared no such `call_id` instead of sending it.
//!
//! The normative format doc must state the current contract: whole-unit omission
//! and assembly-side refusal, with no provider-rejectable warning left behind.
//!
//! Verifies: gh #649, gh #623, ADR-0056.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code: a panic here is a failed assertion.

// Verifies: gh #649 - the context-edit entry describes whole-unit omission and
// assembly-side drop-and-count refusal, and "orphan" appears only in the
// attachment-gc sense.
#[test]
fn the_context_edit_doc_matches_whole_unit_omission_and_orphan_refusal() {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("docs/session-log-format.md");
    let text = std::fs::read_to_string(&path).expect("session-log-format.md is readable");
    let paragraph: String = text
        .lines()
        .skip_while(|line| !line.starts_with("`context-edit`"))
        .take_while(|line| !line.trim().is_empty())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        !paragraph.is_empty(),
        "the context-edit entry exists in the format doc"
    );
    for wording in [
        "whole indivisible unit",
        "ADR-0056",
        "refused at assembly",
        "dropped and counted",
    ] {
        assert!(
            paragraph.contains(wording),
            "the context-edit entry states `{wording}`:\n{paragraph}"
        );
    }
    for stale in ["provider may reject", "orphan"] {
        assert!(
            !paragraph.contains(stale),
            "the stale claim `{stale}` is gone from the context-edit entry:\n{paragraph}"
        );
    }
    for (index, line) in text.lines().enumerate() {
        if line.contains("orphan") {
            assert!(
                line.contains("attachment"),
                "line {} uses orphan outside the attachment-gc sense: {line}",
                index + 1
            );
        }
    }
}
