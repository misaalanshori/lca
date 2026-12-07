//! The turn loop (S2): one model call per round, tools run sequentially
//! between rounds, cancellation that keeps every record already written.
//! Split out of `lib.rs`; the loop body reads as the calls in order
//! (steer drain, assemble, provider call, persist, tool dispatch).
//!
//! Gh #548 phase 2 partitioned the file along its own seams, and renames
//! nothing a caller can see - `lib.rs` is unchanged and an inherent `impl` may
//! be spread across files, so every method keeps the path it had:
//!
//! | file | what it owns |
//! |---|---|
//! | this file | the loop, the cancellation and steer-queue endings, the call's accumulated shape (`CallResponse`/`CallFail`), and the window/usage helpers the front ends share |
//! | [`frames`] | the turn's framing contract as a guard: which pairs are open, and the one place they are opened and closed (gh #621) |
//! | [`execute`] | one tool call through mutation, verdict, permission, dispatch, composition |
//! | [`stream`] | one provider attempt's events, accumulated and replayed |
//! | `request` | assembling one request: transform chain, skills merge, the three stable-prefix steps, and the protocol refusal |
//! | `persist` | writing the response and the compaction decisions around it |
//!
//! [`turn_body`](Agent::turn_body) is the framing wrapper: it writes the user
//! record, opens a [`frames::TurnFrame`], runs [`turn_rounds`](Agent::turn_rounds),
//! and closes the frame. `turn_rounds` is **the loop**, deliberately one
//! function. Its phases share long-lived state across `await` points - the round
//! counters, the nested-completion server, `active_seen`, the cancellation
//! flag - so extracting them into named functions is a change to the hot path
//! (each boundary needs its own behaviour-pinned rows and an order mutation),
//! not a move. It is a separate change with its own bar; do not split it while
//! moving code.
//!
//! The split is gh #621's: every in-loop exit returns a [`frames::TurnEnd`],
//! which has no `usage` field, so no failure path can drop what the provider
//! billed - the wrapper attaches the usage it accumulated, once. And every
//! event the loop emits goes through the frame, so a start without its end is
//! not something a future exit can produce.

use lca_protocol::{FORMAT_VERSION, Record, StopReason, ToolCall, TurnEvent, TurnOutcome, Usage};

pub(super) mod execute;
pub(super) mod frames;
pub(super) mod stream;
// Plain `mod`, not `pub(super)`: the two boundaries are this module's alone, and
// the structural guards reach them through the ordinary `mod` syntax that
// `crate::module_sources` walks (#548 phase 2).
mod persist;
mod request;
use self::execute::{NestedGuard, NestedServer};
use self::frames::{TurnEnd, TurnFrame};
use lca_provider::ProtocolError;
use lca_session::ViewMode;
use lca_tools::CancelFlag;

use super::{Agent, TurnSink};

/// One completion call's accumulated result.
pub(super) struct CallResponse {
    pub(super) text: String,
    pub(super) reasoning: Option<String>,
    /// One `ContentBlock::Reasoning` per thinking block the stream carried, in
    /// arrival order, each with its own replay signature (gh #641). The single
    /// `reasoning` string above is the display text (the blocks joined); these
    /// are what replay resends, because a response with two thinking blocks has
    /// two signatures and the old `Option<String>` kept only the last.
    pub(super) reasoning_blocks: Vec<lca_protocol::ContentBlock>,
    pub(super) calls: Vec<ToolCall>,
    pub(super) protocol_errors: Vec<ProtocolError>,
    pub(super) usage: Usage,
    /// The provider reported that it hit its output-token limit (gh #390 gap 1),
    /// so this response is a prefix of what the model was producing.
    pub(super) truncated: bool,
    /// The stream was cut with a tool call still open (gh #624), so this response
    /// is a prefix too - but by a broken transport, not by the model's budget.
    ///
    /// Kept apart from `truncated` because the two need different words: an
    /// output-limit cut is worth `raise max_tokens`, and a dropped connection is
    /// worth "retry" - telling a user to raise a token budget for a socket that
    /// closed is the kind of copy AGENTS.md's error rule forbids.
    pub(super) cut_call: bool,
}

/// What a turn step did: carry on, or end the turn with its outcome (gh
/// #549).
///
/// These helpers used to return `Result<T, TurnOutcome>` and spell an
/// early exit as `Err(outcome)` - "the turn is over, here is its outcome",
/// which is not a failure at all. That is why nine `result_large_err`
/// suppressions existed: `TurnOutcome` carries a whole `Usage`, so clippy saw
/// a large error type everywhere a *successful* early exit was written as an
/// `Err`.
///
/// A turn ending is not an error, so it does not travel as one. This enum says
/// exactly the two things that can happen and nothing else: there is no error
/// channel in it, so an end-of-turn cannot be mistaken for a failure, and a
/// real failure still travels the way it always did (as a [`TurnEnd`] with
/// `status: Error`, built by `fail`).
#[derive(Debug)]
pub(super) enum TurnStep<T> {
    /// Keep going with this value.
    Continue(T),
    /// The turn is over; this is how it ended.
    End(TurnEnd),
}

/// `?` for [`TurnStep`], usable from the sibling modules this module owns.
///
/// Deliberately a macro rather than the `?` operator: the point is that there
/// is no `Err` to write at a call site, so an end-of-turn reads as one.
macro_rules! step {
    ($step:expr) => {
        match $step {
            $crate::turn::TurnStep::Continue(value) => value,
            $crate::turn::TurnStep::End(outcome) => {
                return $crate::turn::TurnStep::End(outcome);
            }
        }
    };
}
pub(super) use step;

/// Why one completion call did not produce a response.
pub(super) enum CallFail {
    /// The user cancelled. `billed` is what the interrupted attempt had already
    /// reported (gh #621 §3): a cancel is not a refund.
    ///
    /// Boxed because a `Usage` is large next to the rest of the variant, and
    /// returning a large `Err` by value is the `result_large_err` lint the
    /// module deliberately keeps at zero (see [`TurnStep`]).
    Cancelled { billed: Box<Usage> },
    Provider {
        message: String,
        class: String,
        retryable: bool,
        /// What the failed attempt(s) already reported. A provider that bills a
        /// 429, a truncated stream or a capacity error has billed it (gh #621 §3).
        billed: Box<Usage>,
    },
}

impl Agent<'_> {
    /// One turn, framed: the user record, the framing guard, the loop, the
    /// turn's single outcome (gh #621).
    ///
    /// The order is load-bearing in three places. The user record is written
    /// **before** the guard opens, so a store that cannot record the message
    /// produces no turn at all rather than a turn with a missing message. The
    /// frame wraps the loop, so every event the loop emits - and every pair it
    /// leaves open - is closed however the loop exits. And the usage is attached
    /// **here**, from the one accumulator: a failure path returns a
    /// [`TurnEnd`], which has no usage to zero.
    pub(super) async fn turn_body(
        &mut self,
        input: &str,
        queue: Option<lca_protocol::SubmitMode>,
        attachments: &[String],
        sink: &mut dyn TurnSink,
        cancel: &CancelFlag,
    ) -> TurnOutcome {
        let ts = lca_session::now_ms();
        let turn_record_id = lca_session::new_record_id();
        if let Err(err) = self.store.append(
            self.session,
            Record::User {
                v: FORMAT_VERSION,
                ts,
                id: turn_record_id.clone(),
                parent: None,
                content: input.to_string(),
                attachments: attachments.to_vec(),
                // ADR-0038's marker: the record says how the message was
                // submitted, wherever it finally lands in the log.
                queue: queue.map(|mode| mode.marker().to_string()),
            },
        ) {
            // No frame yet: a turn that cannot record the user's message never
            // starts, so there is no `TurnStarted` to pair and nothing to bill.
            return TurnOutcome {
                status: lca_protocol::TurnStatus::Error,
                stop_reason: StopReason::Error,
                usage: Usage::default(),
                error: Some(format!("cannot write to the session log: {err}")),
                // Gh #626: the failure class belongs to this turn's own record.
                error_class: Some("internal".to_string()),
            };
        }

        // Gh #625 §2: the turn's own tail starts at its user record, so the
        // first record it appends links to that record rather than to whatever a
        // detached summarizer may have appended in the meantime.
        self.note_own(&turn_record_id);
        // The run boundaries headless `--mode json` and `--mode rpc`
        // reconstruct from (pi's agent/turn/message taxonomy, our names). The
        // frame owns the turn's own pair from here; the user message is opened
        // and closed two lines apart, before any work that can fail.
        let mut frame = TurnFrame::start(sink);
        frame.on_event(TurnEvent::MessageStarted { role: "user" });
        frame.on_event(TurnEvent::MessageEnded { role: "user" });
        let mut turn_usage = Usage::default();
        let end = self
            .turn_rounds(input, &turn_record_id, &mut frame, &mut turn_usage, cancel)
            .await;
        // #49's turn-end drain: a nested completion the last tool (or a settle
        // hook) asked for is this turn's cost, and the per-call drain cannot see
        // one made after the last tool returned (gh #621 §3).
        self.drain_nested_usage(&mut turn_usage);
        frame.finish(&end);
        TurnOutcome {
            status: end.status,
            stop_reason: end.stop_reason,
            usage: turn_usage,
            error: end.error,
            error_class: end.error_class,
        }
    }

    /// The loop skeleton: cancel check, steer drain, assemble, call,
    /// persist, tool rounds. Every exit says how the turn ended; none of them
    /// can name a usage, which is what makes "the usage survives" structural.
    #[allow(clippy::too_many_arguments)] // the loop's own state; see the module doc on why it is not split further.
    async fn turn_rounds(
        &mut self,
        input: &str,
        turn_record_id: &str,
        sink: &mut dyn TurnSink,
        turn_usage: &mut Usage,
        cancel: &CancelFlag,
    ) -> TurnEnd {
        // `pre-turn` fires once, after the user record and before any provider
        // or compaction work (SRDD hook points; `docs/flows.md`). Gh #198: its
        // answer is this turn's effort override.
        self.turn_effort = crate::registry::accept_pre_turn_override(
            self.config.extensions.on_pre_turn(input).await,
            sink,
        );

        // Gh #77's nested server lives for exactly this turn: the
        // `tools` import sends here from blocking threads while the
        // turn serves on its own task.
        //
        // Gh #622: the endpoint is **this turn's**, not the registry's. The
        // registry is shared across sessions, so a slot on it let one session's
        // nested call reach another's executor; the view below carries the
        // sender, and `NestedGuard` closes it on every exit.
        let (nested_tx, nested_rx) = tokio::sync::mpsc::unbounded_channel();
        let tools_view = self.config.extensions.tools_view(nested_tx);
        // Gh #77's surface reaches every handle before the first provider call, so
        // the `tools` import serves from any thread the turn's tools run on.
        for handle in self.config.extensions.handles() {
            handle.set_tools_view(tools_view.clone());
        }
        // #49: the turn's nested-completion backend reaches every
        // handle with an empty completion slot (compaction keeps its
        // own); per-call and turn-end drains below attribute its
        // usage to this turn's cost.
        if let Some(backend) = &self.nested_backend {
            let shared: std::sync::Arc<dyn std::any::Any + Send + Sync> =
                std::sync::Arc::new(lca_tools::SharedBackend(backend.clone()));
            for handle in self.config.extensions.handles() {
                handle.set_completion_backend(&shared);
            }
        }
        let _nested_guard = NestedGuard {
            view: tools_view.clone(),
        };
        let mut nested = NestedServer {
            rx: nested_rx,
            view: tools_view.clone(),
            counts: std::collections::HashMap::new(),
            records: std::collections::HashMap::new(),
        };
        // The active set this turn has recorded: the first request
        // carries the opening set implicitly (the declaration
        // itself); only mid-turn changes write entries (gh #77).
        let mut active_seen = self.config.extensions.active_revision();
        // Gh #45's settle summary counts rounds and tool calls.
        let mut tool_calls = 0u32;
        let mut settle_continued = false;

        let mut rounds = 0u32;
        // Gh #36 phase 3: one overflow recovery per turn - compact and
        // retry once, then surface if still capped.
        let mut overflow_recovered = false;
        loop {
            if cancel.is_cancelled() {
                return self.cancelled();
            }

            // ADR-0038: steered messages join the turn's input at this
            // model-call boundary (never mid-stream).
            if let TurnStep::End(outcome) = self.drain_steer(sink) {
                return outcome;
            }

            let request = match self
                .assemble_request(input, turn_record_id, rounds == 0, sink, &mut active_seen)
                .await
            {
                TurnStep::Continue(request) => request,
                TurnStep::End(outcome) => return outcome,
            };

            let mut response = match self.provider_call(request, sink, cancel).await {
                Ok(response) => response,
                Err(CallFail::Cancelled { billed }) => {
                    // Gh #621 §3: a cancel is not a refund - whatever the
                    // interrupted attempt reported is still this turn's cost.
                    report_billed(turn_usage, sink, *billed);
                    return self.cancelled();
                }
                Err(CallFail::Provider {
                    message,
                    class,
                    retryable,
                    billed,
                }) => {
                    report_billed(turn_usage, sink, *billed);
                    // Gh #36 phase 3: the error is the signal - a capped
                    // generation compacts and retries. The partial attempt
                    // text is not persisted (LCA never persists failed
                    // attempts). A failed recovery compacts nothing and
                    // retries nothing: the error surfaces below, once.
                    //
                    // Gh #277: nothing is emitted here. This branch used to
                    // send `Error` and `TurnEnded` before attempting the
                    // recovery, so a *recovered* turn carried on streaming
                    // after `TurnEnded` and an unrecovered one emitted both
                    // events twice. The recovery is marked by
                    // `CompactionStarted`/`CompactionEnded { reason:
                    // "overflow" }`, which `compact_before_turn` emits; the
                    // turn's end is marked below, when the turn really ends.
                    if !overflow_recovered && super::compact::is_overflow_error(&message) {
                        overflow_recovered = true;
                        let records = match self.store.read_with(self.session, ViewMode::Display) {
                            Ok(outcome) => outcome.records,
                            Err(_) => {
                                return self.fail(
                                    StopReason::Error,
                                    format!(
                                        "cannot re-read the log after the capped turn: {message}"
                                    ),
                                );
                            }
                        };
                        if self
                            .compact_before_turn(&records, turn_record_id, sink, "overflow")
                            .await
                        {
                            continue;
                        }
                    }
                    sink.on_event(TurnEvent::Error {
                        message: message.clone(),
                        class: class.clone(),
                        retryable,
                    });
                    return TurnEnd::failed_with_class(StopReason::Error, message, class);
                }
            };

            // Gh #125/#260: a provider that reports no cost gets the model
            // catalog's math; a reported cost is never overwritten, and a
            // model the catalog does not list stays tokens-only.
            if response.usage.cost == 0.0
                && let Some(rates) =
                    super::pricing::rates_for(&self.config.provider, &self.config.model)
            {
                // Gh #274: the four buckets are persisted alongside the
                // total, because `lca_session::cache` attributes a cache
                // miss to a dollar figure per bucket (ADR-0017). With only
                // `cost` set, that attribution was always `$0.00`.
                let priced = super::pricing::PricedUsage::new(rates, &response.usage);
                response.usage.cost = priced.total;
                response.usage.cost_input = priced.cost_input;
                response.usage.cost_cache_read = priced.cost_cache_read;
                response.usage.cost_cache_write = priced.cost_cache_write;
            }
            accumulate_usage(turn_usage, &response.usage);
            // Gh #390 gap 1: **a truncation outranks everything else**, and it
            // ends the turn here - before any tool call runs.
            //
            // Two things were wrong without this. The half-streamed call's
            // arguments are a JSON prefix (`{"path": "a.txt", "content": "hel`),
            // so running it either fails on the parse or, worse, runs against a
            // value the model never finished writing; and because nothing marked
            // the response as cut, the loop re-requested and re-attempted the
            // same incomplete call - a live session showed the same
            // `write a.txt error` card repeating until it was interrupted.
            //
            // It also comes *before* `reject_incomplete`: the open-call protocol
            // error is a *consequence* of the cut, not an independent fault, and
            // reporting both would be the double-report this issue warns about.
            if response.truncated {
                // The partial answer is the user's either way, so it is persisted
                // before the turn ends (gh #390 gap 1).
                if let TurnStep::End(outcome) = self.persist_response(&response, sink).await {
                    return outcome;
                }
                // Gh #624: **a cut call is not an output limit.** The response is a
                // prefix because the stream broke, so the turn says that - the
                // length banner's remedy (`raise max_tokens`) cannot fix a dropped
                // connection, and the call the model was writing never ran.
                if response.cut_call {
                    let message = "the stream ended before the model finished a tool call; \
                                   the call was not run. Retrying the turn usually works"
                        .to_string();
                    sink.on_event(TurnEvent::Error {
                        message: message.clone(),
                        class: "protocol".to_string(),
                        retryable: true,
                    });
                    return TurnEnd::failed_with_class(StopReason::Error, message, "protocol");
                }
                return TurnEnd::ok(StopReason::Length);
            }
            if let TurnStep::End(outcome) = self.reject_incomplete(&response, sink) {
                return outcome;
            }
            if let TurnStep::End(outcome) = self.persist_response(&response, sink).await {
                return outcome;
            }

            if response.calls.is_empty() {
                // Gh #45's actionable settle: `turn_end` handlers run
                // first, then `agent_before_settle` gets the last word.
                // Appends inject as context messages the next request
                // sees; one continuation runs one more request, then the
                // turn settles regardless (a handler cannot loop it).
                if !settle_continued {
                    let mut decision = self
                        .config
                        .extensions
                        .settle_phase(false, rounds, tool_calls, lca_protocol::TurnStatus::Ok)
                        .await;
                    let late = self
                        .config
                        .extensions
                        .settle_phase(true, rounds, tool_calls, lca_protocol::TurnStatus::Ok)
                        .await;
                    crate::registry::ExtensionRegistry::merge_append(&mut decision, late.append);
                    decision.continue_once |= late.continue_once;
                    if let Some(append) = decision.append
                        && let Err(err) = self.store.append(
                            self.session,
                            Record::CustomMessage {
                                v: FORMAT_VERSION,
                                ts: lca_session::now_ms(),
                                id: lca_session::new_record_id(),
                                parent: None,
                                custom_type: "settle-append".to_string(),
                                content: append,
                                display: false,
                                details: None,
                            },
                        )
                    {
                        return self.fail(
                            StopReason::Error,
                            format!("cannot record the settle append: {err}"),
                        );
                    }
                    if decision.continue_once {
                        settle_continued = true;
                        continue;
                    }
                }
                // Gh #621 §4 (ADR-0038's INV-3): **a steer that arrived during
                // this turn is delivered by this turn.** The settle point is a
                // model-call boundary like any other, so it drains the queue
                // instead of ending the turn and stranding the message into the
                // *next* user turn - after the next prompt's own record, where
                // the log read as the user answering themselves.
                //
                // Why `continue` rather than a drain here: the loop's top is
                // the one drain (records in order, `UserInjected` events, a
                // store failure that ends the turn), so a second drain site is
                // a second thing to keep in step with it.
                if self.steer_waiting() {
                    continue;
                }
                return TurnEnd::ok(StopReason::Stop);
            }

            // FR-CORE-9: bound the tool rounds. `0` (the default since
            // 2026-10-02) means unlimited - the mechanism is unchanged and
            // a configured value still stops the turn here.
            rounds += 1;
            if self.config.max_iterations > 0 && rounds > self.config.max_iterations {
                let message = format!(
                    "iteration limit of {} tool-call rounds reached; send another message to continue",
                    self.config.max_iterations
                );
                sink.on_event(TurnEvent::Error {
                    message: message.clone(),
                    class: "iteration-limit".to_string(),
                    retryable: false,
                });
                return TurnEnd::failed_with_class(
                    StopReason::IterationLimit,
                    message,
                    "iteration-limit",
                );
            }

            // Sequential execution inside one turn (FR-CONC-2).
            for call in &response.calls {
                tool_calls += 1;
                if let TurnStep::End(outcome) = self
                    .run_tool_call(call, sink, cancel, &mut nested, turn_usage)
                    .await
                {
                    return outcome;
                }
                if cancel.is_cancelled() {
                    return self.cancelled();
                }
            }
        }
    }

    /// The cancellation exit: the turn ends `Ok` with `Cancelled`, keeping
    /// every record already written (and, from the wrapper, the usage the
    /// interrupted round had already been billed for).
    fn cancelled(&self) -> TurnEnd {
        TurnEnd::ok(StopReason::Cancelled)
    }

    /// The parent the turn's next record should name (gh #625 §2): the last
    /// record **this turn** wrote, or `None` for the very first one (the store
    /// stamps from the log's tip, which is the same record when nothing has
    /// landed in between).
    pub(super) fn own_parent(&self) -> lca_session::Result<Option<String>> {
        let Some(anchor) = super::lock(&self.own_tail).clone() else {
            return Ok(None);
        };
        // A compaction that landed during this turn continues the chain and must
        // stay on it (its summary replaces records the model needs); a branch
        // summary navigated away and must not.
        let continuing = self.store.continuing_tip(self.session, &anchor, 16)?;
        Ok(Some(continuing.unwrap_or(anchor)))
    }

    /// Remember a record the turn just wrote, so the next one links to it.
    pub(super) fn note_own(&self, id: &str) {
        *super::lock(&self.own_tail) = Some(id.to_string());
    }

    /// Whether a queued steer is waiting (gh #621 §4): the settle point asks
    /// this before ending the turn, and the answer is the loop's own boundary
    /// condition, not a copy of the queue's lock discipline.
    fn steer_waiting(&self) -> bool {
        !super::lock(&self.config.steer).is_empty()
    }

    /// Drain the steering queue into user records at this boundary
    /// (ADR-0038): each steered message extends the message list the way any
    /// user message does, so the stable cache prefix keeps its value.
    /// Gh #76: `OneAtATime` drains the first waiting message and leaves
    /// the rest queued, in order; `All` flushes everything (historical).
    fn drain_steer(&self, sink: &mut dyn TurnSink) -> TurnStep<()> {
        let steered: Vec<lca_protocol::QueuedMessage> = {
            let mut queue = super::lock(&self.config.steer);
            match self.config.steering_mode {
                lca_protocol::QueueMode::All => std::mem::take(&mut *queue),
                lca_protocol::QueueMode::OneAtATime => {
                    if queue.is_empty() {
                        Vec::new()
                    } else {
                        vec![queue.remove(0)]
                    }
                }
            }
        };
        for message in steered {
            let marker = message.mode.marker().to_string();
            // Gh #258: the drain (counts and markers, never text).
            lca_debug::core::event("steer.drain", &format!("marker={marker}"));
            if let Err(err) = self.store.append(
                self.session,
                Record::User {
                    v: FORMAT_VERSION,
                    ts: lca_session::now_ms(),
                    id: lca_session::new_record_id(),
                    parent: None,
                    content: message.text.clone(),
                    attachments: Vec::new(),
                    queue: Some(marker.clone()),
                },
            ) {
                return TurnStep::End(self.fail(
                    StopReason::Error,
                    format!("cannot write to the session log: {err}"),
                ));
            }
            sink.on_event(TurnEvent::UserInjected {
                text: message.text,
                mode: marker,
            });
        }
        TurnStep::Continue(())
    }
}

/// The window the compaction ratio uses: the model's published window when
/// one is known, else a conservative estimate.
///
/// An endpoint that publishes no context window (`opencode-go`'s `/models`
/// carries none) would otherwise never cross a threshold, and a long session
/// would grow until the provider rejects it. The estimate is a safety net,
/// not a claim: the footer still shows `ctx ?` when the window is unknown,
/// and `OPENAI_CONTEXT_WINDOW` (or a provider that reports one) overrides it.
const FALLBACK_CONTEXT_WINDOW: u32 = 128_000;

/// The effective window, shared with the front ends (gh #36 phase 1):
/// they derive the summarization budget from the same window the
/// trigger uses.
///
/// gh #260: this stays the two-argument form it always was, so no caller
/// changes shape. A model whose window the front end could not resolve keeps
/// the estimate here; the catalog fills that gap where the front end asks it
/// (see [`catalog_context_window`]).
pub fn effective_context_window(configured: u32) -> u32 {
    if configured > 0 {
        configured
    } else {
        FALLBACK_CONTEXT_WINDOW
    }
}

/// The catalog's context window for `provider`/`model`, when the model catalog
/// knows one (gh #260).
///
/// The front end resolves a window from the provider's own model listing first
/// and falls back here, so a provider that publishes none (an OpenAI-shaped
/// endpoint answering without `limit`) still gets the real number rather than
/// the footer's `ctx ?` and the compaction safety net.
///
/// **Not called from the turn loop.** The first lookup inflates and parses
/// ~1.5 MB (measured at ~460 ms), which inside a turn would sit in the
/// cancellation window and change what a cancel landing mid-turn interrupts.
/// The turn loop therefore keeps its cheap configured-or-fallback window, and
/// this is exposed for the front ends, which resolve once when the model is
/// chosen. Wiring it into `extensions/openai-compatible`'s window resolution
/// is the remaining step (see the cycle report).
#[must_use]
pub fn catalog_context_window(provider: &str, model: &str) -> Option<u32> {
    lca_registry::models::lookup(provider, model)?.context_window()
}

/// Add one call's usage to the turn's total (FR-CORE-8).
///
/// Gh #621 (INV-4): the token counters were summed and the **cost breakdown**
/// was not - `cost` alone moved, so a turn's `cost_input`, `cost_cache_read`
/// and `cost_cache_write` stayed at zero and `lca session cache` attributed
/// every cache miss to `$0.00` (ADR-0017). The four money fields are the same
/// contract as the four counters: a turn's cost is the sum of its calls'.
/// Add what a failed or cancelled call already billed, and tell the consumer
/// (gh #621 §3).
///
/// The `Usage` event is the row a consumer sums, and a failing turn used to
/// emit none at all: the turn's cost was in the outcome and nowhere on the
/// stream. Only a non-empty report is emitted - an empty one would claim the
/// provider said zero.
fn report_billed(total: &mut Usage, sink: &mut dyn TurnSink, billed: Usage) {
    if billed.prompt_tokens() == 0 && billed.output == 0 && billed.cost == 0.0 {
        return;
    }
    accumulate_usage(total, &billed);
    sink.on_event(TurnEvent::Usage(billed));
}

fn accumulate_usage(total: &mut Usage, per_call: &Usage) {
    total.input = total.input.saturating_add(per_call.input);
    total.output = total.output.saturating_add(per_call.output);
    total.cache_read = total.cache_read.saturating_add(per_call.cache_read);
    total.cache_write = total.cache_write.saturating_add(per_call.cache_write);
    total.cache_write_1h = total.cache_write_1h.saturating_add(per_call.cache_write_1h);
    total.cost += per_call.cost;
    total.cost_input += per_call.cost_input;
    total.cost_cache_read += per_call.cost_cache_read;
    total.cost_cache_write += per_call.cost_cache_write;
}

#[cfg(test)]
mod window_tests {
    use super::*;

    // A published window is used as-is; an unknown one falls back to a
    // conservative estimate so compaction still runs.
    #[test]
    fn an_unknown_window_still_compacts() {
        assert_eq!(effective_context_window(1_000_000), 1_000_000);
        assert_eq!(effective_context_window(0), FALLBACK_CONTEXT_WINDOW);
    }

    // Verifies: gh #260 - the catalog supplies the window a provider did not
    // publish, and an unknown model still reads as unknown (never a guess).
    #[test]
    fn the_catalog_supplies_an_unpublished_window() {
        assert_eq!(catalog_context_window("openai", "gpt-4o"), Some(128_000));
        assert_eq!(catalog_context_window("openai", "not-a-real-model"), None);
    }
}
