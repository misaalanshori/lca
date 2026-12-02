//! The log's indivisible spans (gh #623).
//!
//! One assistant tool-calling step is persisted as several consecutive
//! records:
//!
//! ```text
//! Assistant(a) → ToolCall(c₁..cₙ) → (Permission? → ToolResult(r))⁺
//! ```
//!
//! That run is **one unit**: the wire requires every `role: tool` message to be
//! preceded by the assistant that declared its `call_id`, so summarizing the
//! assistant and keeping its results (or the other way round) produces a
//! request every provider rejects with HTTP 400 — permanently, because the
//! session log is append-only.
//!
//! The run used to be decided in three places with two different rules: the cut
//! planner's retreat loops (which knew `ToolCall`/`ToolResult` and not
//! `Permission`, and which stopped at an `Assistant`), the assembly's "attach a
//! call to the last assistant message anywhere", and `ContextEdit`'s per-record
//! `continue`. This module is the **one** answer, and `plan_cut`,
//! `assemble_with` and the context-edit omission all consult it.
//!
//! A unit is bounded by content: the records that speak to the model. A
//! `Permission`, `Usage`, `Custom`, `ExtensionEvent` or `ModelChange` between a
//! call and its result is metadata, so it rides inside the span rather than
//! splitting it — which is exactly the second bug the issue names (a cut that
//! landed on a `ToolResult` retreated onto a `Permission` and stopped there).

use lca_protocol::Record;

/// One indivisible stretch of the log: `start..end` (exclusive) is never split
/// by a cut and never partially omitted by a context edit.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Unit {
    /// First record index.
    pub(crate) start: usize,
    /// One past the last record index.
    pub(crate) end: usize,
    /// What the run is.
    pub(crate) kind: UnitKind,
}

/// What a unit is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum UnitKind {
    /// One record (a user message, a summary, an assistant answer with no tool
    /// call), or a record plus the metadata that follows it.
    Standalone,
    /// An assistant step and everything it declared: its tool calls, their
    /// permissions and their results.
    ToolSpan,
}

impl Unit {
    /// Whether `index` is inside this unit.
    pub(crate) fn contains(&self, index: usize) -> bool {
        (self.start..self.end).contains(&index)
    }
}

/// Whether `record` speaks to the model, and therefore ends a unit.
///
/// The inverse is the metadata that rides inside a span: a permission, a usage
/// row, a custom marker, a model switch. `ContextEdit` is metadata too (it
/// shapes a record, it is not one), which is why an edit recorded in the middle
/// of a tool run must not split it.
fn speaks_to_the_model(record: &Record) -> bool {
    matches!(
        record,
        Record::User { .. }
            | Record::CustomMessage { .. }
            | Record::Assistant { .. }
            | Record::Compaction { .. }
            | Record::BranchSummary { .. }
    )
}

/// Partition `records` into units (the name the rest of the crate uses).
///
/// The partition is total and ordered: every index is in exactly one unit, and
/// the units concatenate to the whole slice.
pub(crate) fn transcript_units(records: &[Record]) -> Vec<Unit> {
    let mut out = Vec::new();
    let mut index = 0;
    while index < records.len() {
        if matches!(records[index], Record::Assistant { .. }) {
            // The assistant opens a run; it is a span only when it declared a
            // tool call, and the run ends at the next record that speaks.
            let mut end = index + 1;
            let mut calls = 0;
            while end < records.len() && !speaks_to_the_model(&records[end]) {
                if matches!(records[end], Record::ToolCall { .. }) {
                    calls += 1;
                }
                end += 1;
            }
            if calls > 0 {
                out.push(Unit {
                    start: index,
                    end,
                    kind: UnitKind::ToolSpan,
                });
                index = end;
                continue;
            }
            out.push(Unit {
                start: index,
                end: index + 1,
                kind: UnitKind::Standalone,
            });
            index += 1;
            continue;
        }
        // Everything else is one record: a user message, a summary, or a
        // `ToolCall`/`ToolResult` with no owning assistant (a corrupt or
        // pre-#623 log, which the assembly refuses rather than grafts).
        out.push(Unit {
            start: index,
            end: index + 1,
            kind: UnitKind::Standalone,
        });
        index += 1;
    }
    out
}

/// The unit containing `index` (the one membership function), or `None` when
/// `index` is past the end.
pub(crate) fn unit_at(units: &[Unit], index: usize) -> Option<&Unit> {
    units.iter().find(|unit| unit.contains(index))
}

/// Move a cut index to the nearest unit boundary (gh #623).
///
/// A boundary is a unit's `start` or `end`. An index already on one is
/// returned unchanged (as is `units.len()`'s end); an index inside a unit
/// moves to whichever boundary is nearer, and a tie keeps **more** (the
/// unit's start), because the alternative summarizes a span that the keep
/// window was going to hold.
pub(crate) fn snap(units: &[Unit], index: usize) -> usize {
    let Some(unit) = unit_at(units, index) else {
        return index;
    };
    if index == unit.start {
        return index;
    }
    let to_start = index - unit.start;
    let to_end = unit.end - index;
    if to_end < to_start {
        unit.end
    } else {
        unit.start
    }
}
