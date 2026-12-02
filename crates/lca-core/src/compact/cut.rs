//! Where the cut lands (FR-SESS-4, docs/compaction.md's cut rules): the kept
//! window, the stable boundary the next compaction starts from, and the rule
//! that a tool call is never separated from its assistant or its result.
//!
//! Every function here reads records and returns indices or a plan; nothing
//! writes, and nothing awaits.
//!
//! Gh #623: the boundary rule is **not** a retreat loop any more. A cut index
//! is snapped to the nearest boundary of
//! [`crate::assemble::transcript_units`]'s partition, so a cut cannot land
//! inside an assistant step at all - whatever records sit between its calls and
//! their results (a `Permission` did, and the old loops stopped there). One
//! function decides membership, and the assembly reads the same one.

use lca_protocol::Record;

use crate::assemble::units as transcript;

/// One cut decision (gh #36 phase 1): where the summarized range
/// starts, where the kept window starts, and the kept boundary's id.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct CutPlan {
    /// First summarized record index.
    pub start: usize,
    /// First kept record index (the keep-recent window's head).
    pub kept_start: usize,
    /// Id of the first kept record (`""` when nothing is kept).
    pub first_kept_id: String,
}

/// Plan the cut (gh #36 phase 1): the summarized range runs from the
/// previous compaction's kept boundary (or the session start) to the
/// keep-recent window's head; the head then snaps to a **unit** boundary
/// (gh #623), so an assistant step never splits from its calls or results.
pub(crate) fn plan_cut(
    records: &[Record],
    cut: usize,
    keep_recent: u64,
    last_prompt: u64,
) -> CutPlan {
    let start = previous_kept_start(records, cut);
    let mut kept_start = if keep_recent == 0 {
        // Zero keeps nothing: the whole range summarizes (the stopgap's
        // shape for small windows, now an explicit choice).
        cut
    } else {
        let mut head = cut;
        let mut era = last_prompt;
        for (index, record) in records.iter().enumerate().take(cut).skip(start).rev() {
            if let Some(usage) = record_usage(record) {
                era = usage;
            }
            if last_prompt.saturating_sub(era) >= keep_recent {
                break;
            }
            head = index;
        }
        head
    };
    let end = cut.min(records.len());
    // Gh #623: **never cut inside an indivisible unit.** The kept head lands on
    // a unit boundary, so an assistant step is either summarized whole (with
    // every call and result it declared) or kept whole. The old code retreated
    // one record at a time and knew only `ToolCall`/`ToolResult`, which is how
    // it could leave an assistant summarized and its results kept.
    let units = transcript::transcript_units(records);
    let snapped = transcript::snap(&units, kept_start);
    // The nearer boundary can be the span's *end*, which is past this cut: the
    // summarized range may not grow into records the caller did not offer, so
    // the span's start wins there (the span is kept whole instead).
    kept_start = if snapped > end {
        transcript::unit_at(&units, kept_start).map_or(kept_start, |unit| unit.start)
    } else {
        snapped
    };
    // A unit straddling the previous compaction's kept boundary (only reachable
    // on a log a previous plan did not produce) is summarized whole rather than
    // kept half: the summary outranks the window there.
    if kept_start < start {
        kept_start = start;
    }
    kept_start = kept_start.min(end);
    // The anchor is the first record past the summarized range that
    // stays - the kept window's head, or the current turn itself when
    // the window keeps nothing - so the next plan starts here.
    let first_kept_id = records[kept_start..]
        .iter()
        .filter_map(Record::id)
        .next()
        .unwrap_or_default()
        .to_string();
    CutPlan {
        start,
        kept_start,
        first_kept_id,
    }
}

/// The summarized range's start: the previous compaction's kept
/// boundary when it is still in the log, else the entry after that
/// compaction, else the session start.
pub(super) fn previous_kept_start(records: &[Record], cut: usize) -> usize {
    let end = cut.min(records.len());
    let previous = records[..end]
        .iter()
        .rposition(|record| matches!(record, Record::Compaction { .. }));
    let Some(position) = previous else {
        return 0;
    };
    if let Record::Compaction { first_kept_id, .. } = &records[position]
        && !first_kept_id.is_empty()
        && let Some(found) = records[..end]
            .iter()
            .position(|record| record.id() == Some(first_kept_id.as_str()))
    {
        // Gh #36 phase 3: a retain-none anchor (the record's own id)
        // starts the next range after the entry itself, pi's shape;
        // any other anchor starts at the kept record.
        if matches!(&records[found], Record::Compaction { .. }) {
            return (found + 1).min(end);
        }
        return found;
    }
    position + 1
}

fn record_usage(record: &Record) -> Option<u64> {
    match record {
        Record::Assistant {
            usage: Some(usage), ..
        } => Some(crate::assemble::usage_prompt_tokens(usage)),
        _ => None,
    }
}
