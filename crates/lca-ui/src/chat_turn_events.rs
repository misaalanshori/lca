//! The turn-event applier (gh #462): what one event does to the state in
//! hand, split from `chat.rs` for the 1,200-line ceiling.
//!
//! [`Chat::on_turn_event`] decides *whose* state an event belongs to (the tab
//! that owns the running turn); this module decides what it does once that
//! state is in hand. Before gh #462 the two questions were one function,
//! because there was only ever one answer to the first one.

use lca_protocol::{StopReason, TurnEvent, TurnStatus};

use crate::chat::Chat;
use crate::state::TurnStatusLine;
use crate::status::{CaptionOwner, delegate_caption};
use crate::transcript::ToolStatus;

/// What a truncated turn says (gh #390 gap 1).
///
/// Two jobs, and the second is why it is longer than pi's line: pi prints
/// `Response was truncated before completion.` and stops. That states the fact but
/// leaves a user with no next step, which AGENTS.md's error-copy rule forbids - the
/// message must say what to DO. The two remedies are the two things that actually
/// help: give the model room (raise `max_tokens`, or ask for less in one message),
/// or make the context smaller so its next attempt has budget to finish in
/// (`/compact`). A third possibility - "the tool call may not have run" - is
/// covered by the wording rather than a separate sentence, because the banner is
/// appended after whatever did execute and the user can see the call's own card.
///
/// Punctuation-free at the start, like every other notice: the transcript styles
/// the whole line in the error role already.
pub const TRUNCATED_NOTICE: &str = "\u{2717} the response was truncated at the model's output \
limit before it finished; raise `max_tokens` or run /compact to leave room for the rest";

impl Chat {
    /// Apply one turn event to the state in hand (gh #462).
    ///
    /// Split out of [`Chat::on_turn_event`] because that function decides
    /// *whose* state this is and this one decides what it does - the two
    /// questions a background turn made separable.
    pub(crate) fn apply_turn_event(&mut self, event: TurnEvent, owner: crate::chat_tab_ids::TabId) {
        match event {
            // Reconstruction events for headless/rpc; rendered elsewhere.
            TurnEvent::TurnStarted => {
                // Gh #409 §4.2: a new turn starts a fresh fleet; the previous
                // turn's rows leave the footer with it. A fleet-owned caption
                // ends with the fleet too (gh #409 §4.4).
                if let Some(fleet) = self.live_fleet() {
                    lca_protocol::fleet::lock(&fleet).clear();
                }
                self.separator.clear_caption_for(CaptionOwner::Fleet);
            }
            TurnEvent::MessageStarted { role } => {
                // Gh #409 §4.1b: a new assistant message starts a new plan
                // source. Clearing here is what keeps a tool-only round from
                // re-parsing the previous message's plan.
                if role == "assistant" {
                    self.plan_text.clear();
                    self.plan_reasoning.clear();
                }
            }
            // Gh #388: a recovered retry returns to the ordinary working row
            // rather than leaving the retry countdown frozen until turn end.
            TurnEvent::RetryFinished { success: true } => self.separator.working(),
            TurnEvent::RetryFinished { success: false } => {}
            // Gh #409 §4.1b: fold the finished assistant message into the plan
            // - its `Plan:` block (text **and** reasoning both count) and its
            // `[DONE:n]` markers. The transcript entry already holds the full
            // streamed text.
            TurnEvent::MessageEnded { role } => {
                if role == "assistant" {
                    // Join the two buffers only when non-empty: an empty part
                    // adds no blank line, so the notice's line number is the
                    // user's line in the message.
                    let mut source = std::mem::take(&mut self.plan_reasoning);
                    let text = std::mem::take(&mut self.plan_text);
                    if !text.trim().is_empty() {
                        if !source.is_empty() {
                            source.push('\n');
                        }
                        source.push_str(&text);
                    }
                    if !source.trim().is_empty() {
                        let notice = self.world.options.hooks.plan_mode.observe(&source);
                        if let Some(notice) = notice {
                            self.say(notice);
                        }
                    }
                }
            }
            // Gh #496: the live user is *in* the session when a threshold or
            // overflow compaction fires, so the event that ends one leaves a row.
            // `CompactionStarted` deliberately does not: the separator already
            // shows `Compacting`, and a second live indicator of the same fact is
            // the duplication this repo keeps consolidating away. What the
            // transcript can add is the *record* of the event, in its
            // chronological slot, naming the reason and whether it worked.
            TurnEvent::CompactionStarted { .. } => {
                // A new compaction begins, so the *next* end gets its own row.
                self.compaction_marked = false;
            }
            TurnEvent::CompactionEnded {
                reason,
                success,
                usage,
            } => self.note_live_compaction(&reason, success, usage.as_ref()),
            TurnEvent::TextDelta(delta) => {
                self.plan_text.push_str(&delta);
                self.transcript.append_text(&delta);
            }
            TurnEvent::ReasoningDelta(delta) => {
                self.plan_reasoning.push_str(&delta);
                self.transcript.append_reasoning(&delta);
            }
            TurnEvent::ToolStarted(call) => {
                // Gh #409 §4.4: a delegate call owns a transient caption while
                // its fleet runs (the task text or the worker count, plus the
                // bound interrupt key); its ToolFinished restores the ordinary
                // status. This is the host's own surface, not a push import.
                if call.name == "delegate" {
                    let key = self.keybindings.display_keys("app.interrupt");
                    let caption = delegate_caption(&call.arguments, &key);
                    self.set_working_caption(CaptionOwner::Fleet, &caption);
                }
                // gh #404 gap 1: the parent link rides along so an orphaned
                // child (a parent card that is not on screen) still renders as a
                // top-level card instead of vanishing.
                self.transcript.start_tool_with_id(
                    call.name,
                    call.arguments,
                    call.parent_call_id,
                    Some(call.call_id),
                );
            }
            TurnEvent::ToolFinished(result) => {
                // Gh #409 §4.4: a fleet-owned caption ends when the fleet's
                // delegate call finishes - the worker ids carry its call id
                // (`call_id` for a single worker, `call_id-N` for a fleet).
                let fleet_caption_ends = self.live_fleet().is_some_and(|fleet| {
                    let fleet = lca_protocol::fleet::lock(&fleet);
                    if fleet.is_empty() {
                        // A refused delegate call never landed a row; its own
                        // ToolFinished still ends the caption it installed.
                        true
                    } else {
                        let prefix = format!("{}-", result.call_id);
                        fleet.workers().iter().any(|worker| {
                            worker.id == result.call_id || worker.id.starts_with(&prefix)
                        })
                    }
                });
                if fleet_caption_ends {
                    self.separator.clear_caption_for(CaptionOwner::Fleet);
                }
                let status = match result.status {
                    lca_protocol::ToolResultStatus::Ok => ToolStatus::Ok,
                    lca_protocol::ToolResultStatus::Error => ToolStatus::Error,
                    lca_protocol::ToolResultStatus::Denied => ToolStatus::Denied,
                    lca_protocol::ToolResultStatus::Timeout => ToolStatus::Timeout,
                };
                // gh #9: the tool's structured diff rides into the card
                // (`extras` is the carrier; display text is never
                // re-parsed to recover a change).
                // gh #404 gap 1: the nested calls ride into the parent's card as
                // a checklist. `ToolResult.nested` is the only place they exist -
                // a nested call is never its own record - so this is the one
                // wiring point that closes the flood.
                // gh #404 gap 1: the children arrive by two paths (the live
                // start/finish pairs, and the bounded record on the parent's
                // result). `finish_tool_with_id` keeps whichever came first.
                let children: Vec<crate::transcript::ChildCall> = result
                    .nested
                    .iter()
                    .map(|nested| crate::transcript::ChildCall {
                        name: nested.name.clone(),
                        status: nested.status.into(),
                        head: nested.content_head.clone(),
                        duration_ms: nested.duration_ms,
                    })
                    .collect();
                // Gh #404 slice 3: the nested-model usage the turn drained into
                // this call (#49) rides `extras["usage"]`; the card states it as
                // pi's `Model calls: $…` line. It is the *parent's* money - the
                // turn attributes nested completions here, not per child.
                let nested_cost = result
                    .extras
                    .get("usage")
                    .and_then(|json| serde_json::from_str::<lca_protocol::Usage>(json).ok())
                    .map(|usage| usage.cost);
                self.transcript.finish_tool_with_id(
                    status,
                    Some(result.content.clone()),
                    result.extras.get("diff").cloned(),
                    result.duration_ms,
                    children,
                    Some(result.call_id.clone()),
                    nested_cost,
                );
                // R5: a tool that read an image shows it through the ladder.
                for image in &result.images {
                    let info =
                        lca_tui::widgets::image::ImageInfo::new(&image.media_type, &image.bytes);
                    self.transcript.push_image(info, image.bytes.clone());
                }
            }
            TurnEvent::ToolOutputChunk { chunk, .. } => {
                self.transcript.append_tool_output(&chunk);
            }
            TurnEvent::ToolArgsDelta {
                call_id,
                name,
                delta,
            } => {
                self.transcript
                    .apply_tool_args_delta(&call_id, &name, &delta);
            }
            TurnEvent::ToolPreview {
                call_id,
                diff,
                error,
            } => {
                self.transcript.apply_tool_preview(&call_id, diff, error);
            }
            TurnEvent::Usage(usage) => {
                // FR-UI-20: the live prompt size is this call's input side.
                // The live tab's own figure (gh #635 slice 2): the footer mirrors it
                // at paint time, so a background turn's prompt size lands on its tab.
                self.context_used = usage.input + usage.cache_read + usage.cache_write;
                // The turn's own output side, for the tok/s reading at its end.
                // Gh #464: the meter takes the whole record and uses only the
                // calls that stamped a generation span, so an unstamped call's
                // tokens can never pad the numerator.
                self.meter.note_usage(&usage);
                // gh #327: this is display state only. The session total is
                // folded once at the turn boundary; growing it here would
                // count the turn twice (the stream, then `reap`) and would
                // also double-count a provider that refines its totals
                // across events (gh #276). The turn-local view absorbs each
                // report instead, which is the correct merge.
                self.turn_usage.absorb(&usage);
            }
            TurnEvent::RetryScheduled {
                attempt,
                max,
                error,
                delay_ms,
                ..
            } => {
                // The separator counts the backoff down (chrome.md's
                // `RetryStatusIndicator`); the error text stays a notice.
                self.separator.retrying(attempt, max, delay_ms, &error);
                self.say(format!("retry {attempt}/{max} after: {error}"));
            }
            TurnEvent::Error { message, class, .. } => {
                // Gh #590: **this is the paint.** The turn's own event is what
                // records a terminal failure in the transcript; `TurnState::reap`
                // adds the outcome's notice only when no event reachable from the
                // sink ever painted one (a turn that failed before a sink existed).
                // The flag is what keeps the two from painting the same failure.
                self.turn_error_painted = true;
                if class == "cancelled" {
                    self.transcript.push_cancelled();
                } else {
                    self.transcript.push_error_with_class(message, Some(&class));
                }
            }
            TurnEvent::AssistantText(_) => {}
            TurnEvent::UserInjected { text, mode } => {
                // A steered message crossed the boundary: it leaves the
                // pending band and joins the transcript (ADR-0038).
                if let Some(pos) = self.pending.iter().position(|p| p.text == text) {
                    self.pending.remove(pos);
                }
                let _ = mode;
                self.transcript.push_user(text);
            }
            TurnEvent::ExtensionEvent {
                extension,
                event,
                detail,
            } => {
                // Host diagnostics (cache divergence, sync notes)
                // float and fade; they are not conversation.
                //
                // Gh #634: one kind is not a diagnostic. A contribution withheld
                // because the folder is untrusted is a fact the reader has to be
                // able to find again (`/trust` is the fix, and it may be minutes
                // later), so it lands in the transcript like a host notice
                // rather than fading with the toasts.
                if event == "thinking-dropped" {
                    let count = detail.parse::<u64>().unwrap_or(0);
                    if count > self.live.dropped_thinking_seen {
                        self.live.dropped_thinking_seen = count;
                        self.say(format!(
                            "the provider dropped thinking from {count} earlier answers"
                        ));
                    }
                } else if event == "notice" {
                    self.say(detail);
                } else {
                    self.toast(format!("[{extension}] {event}: {detail}"));
                }
            }
            TurnEvent::TurnEnded {
                status,
                stop_reason,
            } => {
                // The footer's throughput reading (owner ask): output tokens
                // over the generation span core stamped where the stream was
                // consumed, summed over the turn's calls (gh #464).
                self.live.meter.finish_turn(&mut self.footer);
                self.transcript.finish_assistant();
                // gh #462: `turn_running` is an interface fact and stays set
                // until `reap` joins the worker; only the per-tab cue is
                // cleared here. `refresh_active_tab_title` is likewise about
                // the tab the *turn* owns, so it is routed by the caller's
                // swap - the title resolves from the records the turn wrote.
                self.turn_status = Some(TurnStatusLine {
                    text: match (status, stop_reason) {
                        (TurnStatus::Ok, StopReason::Stop) => "done".to_string(),
                        (TurnStatus::Ok, StopReason::Cancelled) => "cancelled".to_string(),
                        // Gh #390 gap 1: the status line says the answer was
                        // cut, so a reader who did not scroll to the banner still
                        // sees it.
                        (_, StopReason::Length) => "done: truncated".to_string(),
                        (TurnStatus::Error, StopReason::IterationLimit) => {
                            "stopped: iteration limit".to_string()
                        }
                        (TurnStatus::Error, _) => "done with errors".to_string(),
                        (TurnStatus::Ok, _) => "done".to_string(),
                    },
                });
                // Gh #390 gap 1: **the truncation banner**, and it is
                // unconditional on the reason - which is the whole fix.
                //
                // A truncation is a fact about the turn, not about what it
                // produced: the response is a prefix of what the model was
                // writing, so the user needs to know whatever else happened. The
                // shape this replaces made the banner's presence depend on the
                // *absence* of tool calls, which meant the case where a call was
                // cut mid-stream - the one where the previewed work may never have
                // run - was the one that said nothing. pi's rule is the same and
                // for the same reason (`assistant-message.ts`: a `length` stop
                // appends the line before the `!hasToolCalls` branch).
                //
                // Exactly once: this is the `TurnEnded` handler, the single place
                // a turn ends, and the copy names the remedy rather than only the
                // fact (AGENTS.md's error-copy rule).
                if stop_reason == StopReason::Length {
                    self.transcript.push_error(TRUNCATED_NOTICE);
                }
                // Gh #390: a cancelled turn is calm, never error red.
                if stop_reason == StopReason::Cancelled && !self.turn_error_painted {
                    self.transcript.push_cancelled();
                }
                // The tab's title resolves from its own session, which is the
                // tab the turn ran in (gh #209/#462); one shared refresh rule
                // (gh #671).
                if let Some(id) = self
                    .tab_index(owner)
                    .and_then(|index| self.tabs.get(index))
                    .map(|tab| tab.session_id.clone())
                {
                    self.refresh_tab_title(&id);
                }
                // pi clears the indicator on stop; the transcript's error
                // line and the footer's status carry a stop that was not
                // clean (chrome.md has no error kind).
                self.separator.idle();
            }
        }
    }

    /// Record a finished compaction in the transcript (gh #496).
    ///
    /// The user is looking at this transcript when a threshold or overflow
    /// compaction fires, so the row is the only evidence they get live: the
    /// summary itself lives in a `Compaction` record this crate cannot reach
    /// (no `lca-session` dependency, by design), and it appears on `/resume`
    /// where `replay_records` puts it in record order. Printing a marker that
    /// names *that* it happened, and *why*, is the honest half.
    ///
    /// `success: false` must not look like success. It means no summary record
    /// was written: the context is exactly as it was, and a neutral marker would
    /// tell the user the opposite of the truth about their session.
    ///
    /// **One marker per compaction, not per event.** `compact_candidate` emits
    /// one `CompactionEnded` per attempt, and the overflow recovery can attempt
    /// more than one, so a duplicate end must not append a second row: the
    /// transcript is the record, and two rows read as two summaries. The
    /// `CompactionStarted` arm clears `compaction_marked` so a *real* second
    /// compaction still gets its own marker.
    fn note_live_compaction(
        &mut self,
        reason: &str,
        success: bool,
        usage: Option<&lca_protocol::Usage>,
    ) {
        if self.compaction_marked {
            return;
        }
        self.compaction_marked = true;
        // Gh #393: the live row is the same collapsed card the replayed record
        // gets, so the two views agree on *shape* even though they differ on
        // content (#496: the event carries no summary). The reason still rides
        // along - on a failure especially, since `success: false` means nothing
        // was rewritten and a neutral line would say the opposite.
        self.transcript
            .push_meta_card(crate::transcript::MetaCard::compaction(
                &crate::transcript::Compacted::live(reason, success),
            ));
        if success
            && let Some(line) =
                usage.and_then(|usage| crate::transcript::usage_cost_line("Compaction", usage))
        {
            self.transcript.push_muted(line);
        }
    }
}
