//! Compaction (S2, FR-SESS-4): the trigger's vocabulary (when it fires, why an
//! overflow compacts), the strategy call shared by the threshold path and the
//! manual `/compact` trigger, and the manual trigger itself.
//!
//! The cut-point, iterative-summary and file-tracking rules live in the sibling
//! modules below; `docs/compaction.md` is the behaviour they implement.

use std::sync::Arc;

use lca_protocol::{FORMAT_VERSION, Record, TurnEvent};
use lca_session::{Session, SessionStore, ViewMode};

use super::{NullSink, TurnSink, drive_blocking};
use crate::registry::ExtensionRegistry;

// Every item keeps the visibility it had in the flat file. `crate::compact::x` is
// how `turn/persist.rs` and `lib.rs` name these, so the directory's root carries
// them: a `pub(crate) use` for the ones the crate shares, a `pub use` for the two
// `lib.rs` re-exports. A move that forced callers to learn a submodule path would
// be a path change, which this cycle does not allow.
pub use self::files::{MAX_TRACKED_FILES, SYSTEM_PROMPT_CHANGE_TYPE};
// Visible crate-internally under the path they had: nothing outside `lca-core`
// names any of these, and each stays exactly as reachable as it was.
// The names other modules of this crate already spell as `crate::compact::x`
// (`turn/persist.rs`) keep that path; the rest are used only here.
pub(crate) use self::cut::plan_cut;
pub(crate) use self::files::{
    CompactMeta, accumulate_files, detect_system_change, format_file_lists,
};
pub(crate) use self::summary::{
    compact_instructions_marker, previous_summary_marker, previous_summary_text,
};

// What `mod.rs` itself calls, in scope only (not re-exported). `cut_tests.rs`'s
// `use super::*` sees all of these, which is how the test module keeps working
// from a `#[path]` child.
use self::summary::{is_compact_instructions_marker, is_previous_summary_marker};

mod cut;

/// The transcript partition, re-exported for this module's own rows (`gh #623`'s
/// cut rows assert boundaries against the same scanner the planner uses).
#[cfg(test)]
pub(crate) fn crate_units(records: &[Record]) -> Vec<crate::assemble::units::Unit> {
    crate::assemble::units::transcript_units(records)
}
mod files;
mod summary;

#[cfg(test)]
#[path = "cut_tests.rs"]
mod cut_tests;

/// The compaction call itself, shared by the threshold path
/// (FR-SESS-4) and the manual `/compact` trigger: the summary always
/// comes from the compaction world's strategy (FR-SESS-5 - there is no
/// built-in summarizing path), the durable record is the host's, and
/// the candidate range is the caller's to choose.
/// What one compaction call carries (gh #549): the five context handles the
/// strategy needs, the candidate range, the phase-3 meta bundle, and the reason.
///
/// Eight positional arguments under a `too_many_arguments` allowance was the
/// same review hazard `#562` fixed for `choose`: three of these are handles to
/// different stores and two are `&str`, so a transposition compiles and
/// compacts the wrong range. Named fields say which is which.
pub(super) struct CompactRequest<'a> {
    /// The session store the summary record is written through.
    pub(super) store: &'a SessionStore,
    /// The session being compacted.
    pub(super) session: &'a Session,
    /// The registry the strategy comes from (FR-SESS-5).
    pub(super) extensions: &'a ExtensionRegistry,
    /// The turn's nested-completion backend, when one is installed (#49).
    pub(super) completion_backend: Option<&'a Arc<dyn lca_tools::CompletionBackend>>,
    /// The records the caller chose to replace.
    pub(super) candidate: Vec<Record>,
    /// The range and its accounting (phase 3's meta bundle).
    pub(super) meta: CompactMeta,
    /// Where the compaction events are surfaced.
    pub(super) sink: &'a mut dyn TurnSink,
    /// Why this compaction is running (`threshold`, `overflow`, `manual`).
    pub(super) reason: &'a str,
}

pub(super) async fn compact_candidate(request: CompactRequest<'_>) -> Result<String, String> {
    let CompactRequest {
        store,
        session,
        extensions,
        completion_backend,
        candidate,
        meta,
        sink,
        reason,
    } = request;
    let Some(strategy) = extensions.compaction_strategy().cloned() else {
        return Err(
            "no compaction extension is enabled: compaction runs through a compaction-world extension (FR-SESS-5)"
                .to_string(),
        );
    };
    if candidate.len() < 2 {
        return Err("nothing to compact: fewer than two compactable records".to_string());
    }
    sink.on_event(TurnEvent::CompactionStarted {
        reason: reason.to_string(),
    });
    // Gh #169: a truncated completion is retried once with double the
    // summarization budget (never past the model's output ceiling); the
    // backend budget is restored afterwards so only this attempt changes.
    let mut outcome = strategy.compact(&candidate).await;
    let truncated = match &outcome {
        Ok(summary) => crate::ext_provider::is_truncated_summary_failure(summary),
        Err(err) => crate::ext_provider::is_truncated_summary_failure(&err.to_string()),
    };
    if truncated {
        if let Some(backend) = completion_backend {
            let previous = backend.summarization_budget_hint();
            let current = previous.unwrap_or(crate::ext_provider::SUMMARIZATION_MAX_TOKENS);
            let doubled = current.saturating_mul(2);
            let capped = match backend.summarization_max_output() {
                Some(max) if max > 0 => doubled.min(max),
                _ => doubled,
            };
            backend.set_summarization_budget_hint(Some(capped));
            outcome = strategy.compact(&candidate).await;
            backend.set_summarization_budget_hint(previous);
        } else {
            outcome = strategy.compact(&candidate).await;
        }
    }
    let summary = match outcome {
        Ok(summary) => summary,
        Err(err) => {
            let detail = format!("compaction strategy `{}` failed: {err}", strategy.name());
            sink.on_event(TurnEvent::CompactionEnded {
                reason: reason.to_string(),
                success: false,
                usage: None,
            });
            sink.on_event(TurnEvent::ExtensionEvent {
                extension: strategy.name().to_string(),
                event: "compaction-failed".to_string(),
                detail: detail.clone(),
            });
            let _ = store.append(
                session,
                Record::ExtensionEvent {
                    v: FORMAT_VERSION,
                    ts: lca_session::now_ms(),
                    id: lca_session::new_record_id(),
                    parent: None,
                    extension: strategy.name().to_string(),
                    event: "compaction-failed".to_string(),
                    detail: detail.clone(),
                },
            );
            return Err(detail);
        }
    };
    let usage = completion_backend.and_then(|backend| backend.take_usage());
    // The in-band previous-summary marker is strategy context, not
    // replaced range: the range names real log records only.
    let replaced_from = candidate
        .iter()
        .filter(|record| {
            !is_previous_summary_marker(record) && !is_compact_instructions_marker(record)
        })
        .filter_map(Record::id)
        .next()
        .unwrap_or_default();
    let replaced_to = candidate
        .iter()
        .filter(|record| {
            !is_previous_summary_marker(record) && !is_compact_instructions_marker(record)
        })
        .filter_map(Record::id)
        .next_back()
        .unwrap_or_default();
    // Gh #36 phase 3: retain-none anchors the record's own id (pi's
    // shape), so the id exists before the append.
    let id = lca_session::new_record_id();
    let first_kept_id = meta.first_kept_id.unwrap_or_else(|| id.clone());
    // Gh #36 phase 3: the file lists ride the summary text (pi
    // appends them when relevant) and the record fields.
    let summary = format!(
        "{summary}{}",
        format_file_lists(&meta.read_files, &meta.modified_files)
    );
    if let Err(err) = store.append(
        session,
        Record::Compaction {
            v: FORMAT_VERSION,
            ts: lca_session::now_ms(),
            id,
            parent: None,
            replaced_from: replaced_from.to_string(),
            replaced_to: replaced_to.to_string(),
            first_kept_id,
            summary: summary.clone(),
            strategy: strategy.name().to_string(),
            usage: usage.clone(),
            read_files: meta.read_files,
            modified_files: meta.modified_files,
            system_prompt: meta.system_prompt,
        },
    ) {
        let detail = format!("cannot write the compaction record: {err}");
        sink.on_event(TurnEvent::ExtensionEvent {
            extension: strategy.name().to_string(),
            event: "compaction-failed".to_string(),
            detail: detail.clone(),
        });
        sink.on_event(TurnEvent::CompactionEnded {
            reason: reason.to_string(),
            success: false,
            usage: None,
        });
        return Err(detail);
    }
    sink.on_event(TurnEvent::CompactionEnded {
        reason: reason.to_string(),
        success: true,
        usage: usage.clone(),
    });
    Ok(summary)
}

/// Summarize an **abandoned path** and record it (gh #601): the live producer
/// the branch-summary record has never had.
///
/// The pieces this rides on already exist - the replay card
/// (`transcript/compaction_card.rs`), the context injection
/// (`assemble`'s `Record::BranchSummary` arm), and
/// `SessionStore::summarize_branch`, which navigates **and** appends. What was
/// missing is the verb: nothing in `lca-cli` or `lca-ui` ever asked for one, so
/// the record could only be written by a test.
///
/// # What it summarizes (from the navigation point forward, not the whole log)
///
/// The candidate is the **ancestry of the abandoned tip from `record_id`
/// forward** - the records the branch being left actually learned. Reusing
/// `/compact`'s range instead would summarize the *live* history and put its
/// lessons on the wrong branch. The walk is `records` ordered by the resolved
/// display view, filtered to those the tip's ancestry reaches; the same
/// `contains` test `summarize_branch` uses to refuse a missing target, so the
/// two cannot disagree about what "exists" means.
///
/// # The budget is `/compact`'s, not a second one
///
/// `CompletionRequest.extras["max-tokens"]` is stamped by the **backend**, from
/// the session's model window (`ext_provider::summarization_budget`), and the
/// interface applies it on every model change. So this call asks the same
/// question `/compact` asks, through the same object: a second derivation here
/// would be a second owner of a session-scoped fact and would drift from the
/// model the session is actually running (gh #594's lesson, one verb over).
///
/// # Failure names the error
///
/// A provider failure returns `Err(reason)` **naming it** and writes nothing:
/// the interface shows a fault line, so a summary that did not happen is a
/// visible fact rather than a silently absent record (gh #594/#169's rule).
pub fn summarize_branch_now(
    store: Arc<SessionStore>,
    session: Session,
    extensions: Arc<ExtensionRegistry>,
    completion_backend: Option<Arc<dyn lca_tools::CompletionBackend>>,
    record_id: &str,
) -> Result<String, String> {
    let record_id = record_id.to_string();
    drive_blocking(async move {
        let Some(strategy) = extensions.compaction_strategy().cloned() else {
            return Err(
                "no compaction extension is enabled: a branch summary needs the same \
                 summarization strategy /compact uses (FR-SESS-5)"
                    .to_string(),
            );
        };
        // **No backend requirement.** `/compact` works with `None` too: the
        // strategy reaches the provider through its own `completion` capability
        // (and falls back to a mechanical summary without one). Requiring one
        // here would make the verb less capable than the verb it is modelled on.
        //
        // The backend, when present, is **drained** after the call: it is the
        // session's one completion handle, and a caller that causes a call owns
        // the usage it produced. Leaving it would make the next `/compact`
        // report this summary's tokens as its own (the mistake #49's
        // per-call drains exist to prevent).
        let _ = completion_backend.as_ref();
        let read = store
            .read_with(&session, ViewMode::Display)
            .map_err(|err| format!("cannot read the session: {err}"))?;
        // The Display view is the **live chain** the reader sees: a linear
        // sequence ending at the live tip. Navigating to `record_id` cuts
        // everything after it, so that suffix **is** the abandoned path -
        // "from the navigation point forward", as the issue puts it. Summarizing
        // the prefix instead would put the *kept* history's lessons on the
        // abandoned branch, which is the wrong half.
        let Some(at) = read
            .records
            .iter()
            .position(|record| record.id() == Some(record_id.as_str()))
        else {
            return Err(format!("no record with id {record_id} in this session"));
        };
        let candidate: Vec<Record> = read.records[at + 1..]
            .iter()
            .filter(|record| record.id().is_some())
            .cloned()
            .collect();
        if candidate.is_empty() {
            return Err("nothing to summarize: the branch has no records after it".to_string());
        }
        let summary = strategy.compact(&candidate).await;
        // **The backend is drained on every exit path, not only on success.** It is
        // the session's one completion handle, so a caller that caused a call owns the
        // usage it produced - and a *failed* call can still have spent tokens (a
        // provider that answered with an error after billing, a strategy that gave up
        // mid-stream). Leaving the cell occupied made the next `/compact` fold this
        // call's tokens into its own totals, which is the #49 per-call-drain class.
        let usage = completion_backend
            .as_ref()
            .and_then(|backend| backend.take_usage());
        let summary = summary.map_err(|err| {
            format!(
                "the branch summary failed in strategy `{}`: {err}",
                strategy.name()
            )
        })?;
        if summary.trim().is_empty() {
            return Err("the branch summary came back empty; nothing was recorded".to_string());
        }
        store
            .summarize_branch_with_usage(&session, &record_id, summary.trim(), usage)
            .map_err(|err| format!("cannot write the branch summary record: {err}"))?;
        Ok(summary.trim().to_string())
    })
}

/// The effective token reserve (gh #36 phase 1): the configured
/// absolute reserve, or the stopgap's fraction derivation when unset
/// (0), so the default behavior is the old threshold by construction.
///
/// The #36 epic is complete (trigger, reserve, cut points, split
/// spans, iteration, file tracking, checkpoint, recovery, retain-none).
/// Later compaction work gets a parameter on the plan below, not a
/// new trigger.
pub fn compaction_reserve(threshold: f64, reserve_tokens: u64, window: u32) -> u64 {
    if reserve_tokens > 0 {
        return reserve_tokens;
    }
    let fraction = threshold.clamp(0.0, 1.0);
    // Rounded, not floored: binary float dust turns `0.2 * 128000`
    // into 25599.99, and the reserve should read 25600.
    ((1.0 - fraction) * f64::from(window)).round() as u64
}

/// Whether the trigger fires (gh #36 phase 1): pi's formula,
/// `context_tokens > context_window - reserve`, strict on both sides.
pub(crate) fn compaction_fires(context_tokens: u64, window: u32, reserve: u64) -> bool {
    context_tokens > u64::from(window).saturating_sub(reserve)
}

pub(crate) use lca_protocol::is_overflow_error;

/// The manual trigger behind the `/compact` built-in: compact now,
/// every compactable record, no threshold involved - still through the
/// compaction world only (FR-SESS-5). Synchronous by contract: the
/// caller is the interface's command thread, and `drive_blocking`
/// gives the work a thread of its own.
///
/// Manual compaction keeps nothing past the range (gh #36 phase 3):
/// the record anchors its own id, pi's retain-none shape, so the
/// next plan starts after the entry instead of the session start.
pub fn compact_now(
    store: Arc<SessionStore>,
    session: Session,
    extensions: Arc<ExtensionRegistry>,
    completion_backend: Option<Arc<dyn lca_tools::CompletionBackend>>,
    system_prompt: Option<String>,
    instructions: Option<String>,
) -> Result<String, String> {
    drive_blocking(async move {
        // Gh #45: a manual compaction is vetoable like an automatic one; the
        // veto runs before any read or write, and an observed failure reports
        // with the "manual" reason.
        if let Err(veto) = extensions.session_before_compact("manual").await {
            extensions.session_compact_failed("manual", None).await;
            return Err(format!("compaction vetoed: {veto}"));
        }
        let read = store
            .read_with(&session, ViewMode::Display)
            .map_err(|err| format!("cannot read the session: {err}"))?;
        let mut candidate: Vec<Record> = read
            .records
            .iter()
            .filter(|record| record.id().is_some())
            .cloned()
            .collect();
        if let Some(text) = instructions
            .as_deref()
            .map(str::trim)
            .filter(|text| !text.is_empty())
        {
            // Gh #36: the focus text rides in-band at the candidate's head,
            // like the previous-summary marker, and is never logged.
            candidate.insert(0, compact_instructions_marker(text));
        }
        let (read_files, modified_files) = accumulate_files(&candidate, &read.records);
        if let Some(change) = system_prompt
            .as_deref()
            .and_then(|current| detect_system_change(&read.records, current))
        {
            // A changed prompt is recorded; a failed write never
            // blocks the compaction the user asked for.
            let _ = store.append(&session, change);
        }
        let result = compact_candidate(CompactRequest {
            store: &store,
            session: &session,
            extensions: &extensions,
            completion_backend: completion_backend.as_ref(),
            candidate,
            meta: CompactMeta {
                first_kept_id: None,
                read_files,
                modified_files,
                system_prompt,
            },
            sink: &mut NullSink,
            reason: "manual",
        })
        .await;
        if let Err(err) = &result {
            extensions.session_compact_failed("manual", Some(err)).await;
        }
        result
    })
}
