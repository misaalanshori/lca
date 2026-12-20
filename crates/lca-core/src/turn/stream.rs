//! Provider streaming (gh #45's observation buffer): one attempt's
//! events through the accumulator, replayed to `hooks-stream` in order
//! once the stream closes. Split from `turn/mod.rs` for the workspace
//! file ceiling (gate 11).

use lca_protocol::{GENERATION_US_EXTRA, StreamEvent, TurnEvent, Usage};
use lca_provider::{CompletionRequest, ToolCallAccumulator};
use lca_tools::CancelFlag;

mod guard;

use self::guard::StreamGuardRun;
use super::{CallFail, CallResponse};
use crate::{Agent, TurnSink};

/// The generation span of one provider call (gh #464): first to last delta.
///
/// Only a *generation* delta opens or extends it - text or reasoning, the two
/// events that carry the tokens the numerator counts. A tool-call delta is the
/// model choosing a tool, not generating the reply, and it is what the old
/// interface-side meter closed its window on; excluding it here keeps a call
/// whose only output is a tool call from reporting a speed at all.
///
/// Reasoning deltas are deliberately included: the provider's `output` count
/// includes reasoning tokens (Antigravity sums `candidatesTokenCount` and
/// `thoughtsTokenCount`), so the denominator must span the time those tokens
/// took. Mixing the two - tokens in, time out - is what produced millions.
#[derive(Debug, Default)]
struct Span {
    first: Option<std::time::Instant>,
    last: Option<std::time::Instant>,
}

/// One thinking block's text, signature, and vendor identity (gh #641).
#[derive(Debug)]
struct ReasoningRun {
    /// The vendor's `content_block` index when the stream declared one. It is the
    /// block's identity: text and signature are paired by it, never by position.
    index: Option<u64>,
    text: String,
    signature: Option<String>,
    /// `redacted_thinking`: the text is the display marker, and the signature
    /// replays as `redacted_thinking` (`data`), not as signed thinking.
    redacted: bool,
}

/// The thinking blocks one response produced, in arrival order (gh #641).
///
/// Reasoning arrives as one run of text plus one signature event per block, so a
/// single `Option<String>` could only ever keep the last signature - and a second
/// thinking block overwrote the first. The boundary comes from
/// [`lca_protocol::THINKING_START_KIND`]; a provider that never sends it keeps one
/// implicit run, which is exactly the old single-block behaviour.
#[derive(Debug, Default)]
struct ReasoningRuns {
    runs: Vec<ReasoningRun>,
    open: Option<usize>,
}

impl ReasoningRuns {
    /// Append a reasoning delta, opening an implicit run for a provider that
    /// sends no block-start event.
    fn delta(&mut self, delta: &str) {
        let at = match self.open {
            Some(at) => at,
            None => {
                self.runs.push(ReasoningRun {
                    index: None,
                    text: String::new(),
                    signature: None,
                    redacted: false,
                });
                let at = self.runs.len() - 1;
                self.open = Some(at);
                at
            }
        };
        self.runs[at].text.push_str(delta);
    }

    /// A thinking block opened; the vendor's index identifies it.
    fn start(&mut self, index: Option<u64>, redacted: bool) {
        self.runs.push(ReasoningRun {
            index,
            text: String::new(),
            signature: None,
            redacted,
        });
        self.open = Some(self.runs.len() - 1);
    }

    /// A thinking block closed with its signature (which may be absent for a
    /// provider that emits none).
    fn close(&mut self, index: Option<u64>, signature: Option<&str>, redacted: bool) {
        // An indexed close pairs only with its own block (or with the implicit
        // run a legacy provider has): falling back to "the last run" could
        // attach a signature to a different block, which is the silent
        // mis-pairing this identity exists to prevent.
        let at = match index {
            Some(wanted) => self
                .runs
                .iter()
                .position(|run| run.index == Some(wanted))
                .or_else(|| self.runs.iter().position(|run| run.index.is_none())),
            None => self.open.or_else(|| self.runs.len().checked_sub(1)),
        };
        let at = match at {
            Some(at) => at,
            // A signature with no block at all is still bytes worth keeping:
            // an empty-text block replays as `redacted_thinking` (gh #41).
            None => {
                self.runs.push(ReasoningRun {
                    index,
                    text: String::new(),
                    signature: None,
                    redacted,
                });
                self.runs.len() - 1
            }
        };
        if let Some(signature) = signature.filter(|signature| !signature.is_empty()) {
            self.runs[at].signature = Some(signature.to_string());
        }
        self.runs[at].redacted |= redacted;
        if self.open == Some(at) {
            self.open = None;
        }
    }

    /// The display text (blocks joined) and the replay blocks, in arrival order.
    fn into_parts(self) -> (Option<String>, Vec<lca_protocol::ContentBlock>) {
        let display = self
            .runs
            .iter()
            .map(|run| run.text.as_str())
            .filter(|text| !text.is_empty())
            .collect::<Vec<_>>()
            .join("\n\n");
        let blocks = self
            .runs
            .into_iter()
            .filter_map(|run| {
                let signature = run.signature;
                if run.redacted {
                    // The marker was display-only; the opaque bytes are what
                    // the vendor accepts back.
                    signature.map(|signature| lca_protocol::ContentBlock::Reasoning {
                        reasoning: String::new(),
                        signature: Some(signature),
                    })
                } else if run.text.is_empty() && signature.is_none() {
                    None
                } else {
                    Some(lca_protocol::ContentBlock::Reasoning {
                        reasoning: run.text,
                        signature,
                    })
                }
            })
            .collect();
        let display = if display.is_empty() {
            None
        } else {
            Some(display)
        };
        (display, blocks)
    }
}

/// Fold a vendor event into the reasoning runs when it is a thinking boundary
/// (gh #641); every other kind is somebody else's.
fn note_reasoning_vendor(runs: &mut ReasoningRuns, kind: &str, payload: &serde_json::Value) {
    let index = payload.get("index").and_then(serde_json::Value::as_u64);
    let redacted = payload
        .get("redacted")
        .and_then(serde_json::Value::as_bool)
        .unwrap_or(false);
    match kind {
        lca_protocol::THINKING_START_KIND => runs.start(index, redacted),
        lca_protocol::THINKING_SIGNATURE_KIND => runs.close(
            index,
            payload.get("signature").and_then(serde_json::Value::as_str),
            redacted,
        ),
        _ => {}
    }
}

impl Span {
    /// A generation delta arrived.
    fn note(&mut self, at: std::time::Instant) {
        self.first.get_or_insert(at);
        self.last = Some(at);
    }

    /// The span in microseconds, or `None` when it measures no duration.
    ///
    /// One delta means `first == last`: a single point is not a span, and
    /// stamping `0` would make "measured, and it took no time" indistinguishable
    /// from "not measured" on the record. Absence is the honest report.
    fn micros(&self) -> Option<u64> {
        let (first, last) = (self.first?, self.last?);
        match last.duration_since(first).as_micros() as u64 {
            0 => None,
            micros => Some(micros),
        }
    }
}

/// One provider attempt's outcome (gh #621 §2).
pub(super) struct Attempt {
    /// The response, or why this attempt did not produce one.
    pub(super) response: Result<CallResponse, AttemptFail>,
    /// Whether this attempt reached **commitment**: it emitted at least one
    /// event the consumer paints (a text or reasoning delta, or any part of a
    /// tool call). A retry is only honest before this point - after it, the
    /// consumer holds text from this attempt and a second one would be painted
    /// over it.
    pub(super) committed: bool,
    /// Whether the request **reached the provider** (gh #623): the stream
    /// produced any event, or the producer returned without an error. A
    /// transport failure before the first byte means the request was never
    /// accepted, so the cache claim it staged must not be committed.
    pub(super) accepted: bool,
}

/// Why one attempt did not produce a response, and what it billed first.
pub(super) struct AttemptFail {
    pub(super) message: String,
    pub(super) class: String,
    pub(super) retryable: bool,
    /// The user cancelled this attempt (which outranks any provider error).
    pub(super) cancelled: bool,
    /// What the attempt reported before it failed: dropping it would be a
    /// refund the provider did not give (gh #621 §3).
    pub(super) billed: Usage,
}

impl AttemptFail {
    /// A provider failure with nothing billed yet.
    fn provider(message: String, class: &str, retryable: bool, billed: Usage) -> AttemptFail {
        AttemptFail {
            message,
            class: class.to_string(),
            retryable,
            cancelled: false,
            billed,
        }
    }
}

impl Agent<'_> {
    /// Commit the cache claim staged for the request the provider just accepted
    /// (gh #623, FR-CACHE-5).
    fn commit_staged_stable(&self) {
        let staged = crate::lock(&self.staged_stable).take();
        if let Some(fingerprints) = staged {
            *crate::lock(&self.config.sent_stable) = Some(fingerprints);
        }
    }

    /// Drop the staged claim: the request never reached the provider, so the
    /// next one must not believe it was sent.
    fn discard_staged_stable(&self) {
        *crate::lock(&self.staged_stable) = None;
    }

    /// Replay one closed stream to `hooks-stream` observers (gh #45),
    /// in arrival order, labeled with the producing provider+model.
    /// Observation only: nothing here steers the turn.
    async fn replay_stream(&self, model: &str, events: Vec<StreamEvent>) {
        for event in &events {
            let (kind, data) = match event {
                StreamEvent::TextDelta { delta } => ("text-delta", delta.clone()),
                StreamEvent::ReasoningDelta { delta } => ("reasoning-delta", delta.clone()),
                StreamEvent::ToolCallStart { call_id, name } => {
                    ("tool-call-start", format!("{name} {call_id}"))
                }
                StreamEvent::ToolCallArgDelta { call_id, delta } => {
                    ("tool-call-arg-delta", format!("{call_id} {delta}"))
                }
                // Gh #624: a terminal rewrite of a call's arguments is
                // observable as itself, so an observer that reconstructs the
                // call sees what the host will run.
                StreamEvent::ToolCallArgsReplace { call_id, arguments } => {
                    ("tool-call-args-replace", format!("{call_id} {arguments}"))
                }
                StreamEvent::ToolCallEnd { call_id } => ("tool-call-end", call_id.clone()),
                StreamEvent::Usage { usage } => (
                    "usage",
                    format!("input {} output {}", usage.input, usage.output),
                ),
                StreamEvent::Error { message, .. } => ("error", message.clone()),
                // Gh #390 gap 1: `hooks-stream` observers see the cut too, so an
                // observer that logs turn shapes does not record a truncated
                // answer as a complete one.
                StreamEvent::Truncated => ("truncated", String::new()),
                StreamEvent::VendorEvent { kind, payload } => {
                    ("vendor-event", format!("{kind} {payload}"))
                }
            };
            self.config
                .extensions
                .observe_stream_event(&self.config.provider, model, kind, &data)
                .await;
        }
    }

    /// One completion call, with retry (FR-CORE-6) and cancellation
    /// (FR-CONC-3: dropping the producer stops the in-flight stream).
    ///
    /// Gh #52 (pi's `getRetryDelayMs`): a server-requested delay rides
    /// the error text as a `retry-after` / `retry-after-ms` token the
    /// provider guests append from the HTTP response headers; the sleep
    /// honors it, clamped to `retry_max_delay`. No token (or an
    /// unparseable one) falls back to exponential backoff.
    /// ponytail: deferred-response handles (pi's poll-a-response-id
    /// later) are a noted deferral, not a gap here: they need a new
    /// provider-world export plus a polling loop, and the 0.6 freeze
    /// forbids the export. Retry-After plus the cap cover the
    /// throttle case today.
    pub(super) async fn provider_call(
        &self,
        request: CompletionRequest,
        sink: &mut dyn TurnSink,
        cancel: &CancelFlag,
    ) -> Result<CallResponse, CallFail> {
        let mut attempt = 0u32;
        // Gh #621 §3: every attempt that reported usage before failing adds to
        // this, and every exit carries it - a failed call is billed.
        let mut billed = Usage::default();
        // Gh #623: whether *any* attempt got a response. The staged cache claim
        // is committed only if one did; every other exit discards it.
        let mut reached_provider = false;
        // Gh #621 §2: **one assistant message per call**, opened here rather
        // than per attempt. The retry that used to open a second one was how
        // two attempts' text ended up concatenated in every consumer that
        // appends deltas to the open message.
        sink.on_event(TurnEvent::MessageStarted { role: "assistant" });
        loop {
            match self.stream_once(request.clone(), sink, cancel).await {
                Attempt {
                    response: Ok(response),
                    ..
                } => {
                    if attempt > 0 {
                        sink.on_event(TurnEvent::RetryFinished { success: true });
                    }
                    // Gh #623: the provider answered, so the prefix this
                    // request staged is genuinely sent.
                    self.commit_staged_stable();
                    return Ok(response);
                }
                Attempt {
                    response: Err(failure),
                    committed,
                    accepted,
                } => {
                    super::accumulate_usage(&mut billed, &failure.billed);
                    if accepted {
                        reached_provider = true;
                    }
                    if failure.cancelled {
                        if reached_provider {
                            self.commit_staged_stable();
                        } else {
                            self.discard_staged_stable();
                        }
                        return Err(CallFail::Cancelled {
                            billed: Box::new(billed),
                        });
                    }
                    let AttemptFail {
                        message,
                        class,
                        retryable,
                        ..
                    } = failure;
                    // Gh #202: capacity names retry even when the
                    // provider flagged the failure non-retryable.
                    let retry = retryable || lca_protocol::is_capacity_error(&message);
                    // Gh #621 §2: **a committed stream is not retryable.** Once
                    // an attempt has emitted an event the consumer paints, a
                    // retry would stream a second answer over the first: the
                    // deltas of both attempts concatenate, and no event tells a
                    // consumer which text belongs to which attempt. The failure
                    // is therefore terminal for the turn, and it says why.
                    let retry = retry && !committed;
                    if retry && attempt < self.config.retry_limit {
                        let backoff = self
                            .config
                            .retry_base_delay
                            .saturating_mul(1u32 << attempt.min(6));
                        let mut delay = retry_after_delay_ms(&message, lca_session::now_ms())
                            .unwrap_or(backoff);
                        // Gh #52: the max-delay cap (pi's
                        // `maxAgentDelayMs`); zero disables it.
                        if !self.config.retry_max_delay.is_zero() {
                            delay = delay.min(self.config.retry_max_delay);
                        }
                        sink.on_event(TurnEvent::RetryScheduled {
                            attempt: attempt + 1,
                            max: self.config.retry_limit,
                            delay_ms: delay.as_millis() as u64,
                            error: message.clone(),
                        });
                        // Gh #258: the backoff (class and delay, never
                        // the error text — providers echo requests).
                        lca_debug::core::event(
                            "retry.attempt",
                            &format!(
                                "attempt={} max={} delay_ms={} retryable={retry}",
                                attempt + 1,
                                self.config.retry_limit,
                                delay.as_millis()
                            ),
                        );
                        if !delay.is_zero() {
                            tokio::select! {
                                    _ = tokio::time::sleep(delay) => {}
                                    // Gh #621 §1: the pair is closed here, not at
                                    // the turn's end, so a consumer reading the
                                    // backoff sees `retry-end` before the cancellation
                                    // reaches it.
                                    _ = cancel.wait_cancelled() => {
                                        sink.on_event(TurnEvent::RetryFinished { success: false });
                                        return Err(CallFail::Cancelled {
                                billed: Box::new(billed),
                            });
                                    }
                                }
                        } else if cancel.is_cancelled() {
                            sink.on_event(TurnEvent::RetryFinished { success: false });
                            return Err(CallFail::Cancelled {
                                billed: Box::new(billed),
                            });
                        }
                        attempt += 1;
                        continue;
                    }
                    // FR-CORE-7: the user sees that retries were tried and
                    // gave up, not just the raw transport error. Any
                    // attempt past zero scheduled a retry (by flag or by
                    // the gh #202 capacity override), so it owns the
                    // finish event and the exhausted note either way.
                    let message = if attempt > 0 {
                        sink.on_event(TurnEvent::RetryFinished { success: false });
                        format!("{message} (retries exhausted after {attempt})")
                    } else if committed {
                        format!(
                            "{message} (the answer had already started streaming, so it was not retried)"
                        )
                    } else {
                        message
                    };
                    // Gh #623: a failure *after* the provider answered still
                    // means the prompt was read, so the claim stands; a failure
                    // before it (a 429, a refused connection) discards it.
                    if reached_provider {
                        self.commit_staged_stable();
                    } else {
                        self.discard_staged_stable();
                    }
                    return Err(CallFail::Provider {
                        message,
                        class,
                        retryable,
                        billed: Box::new(billed),
                    });
                }
            }
        }
    }

    async fn stream_once(
        &self,
        request: CompletionRequest,
        sink: &mut dyn TurnSink,
        cancel: &CancelFlag,
    ) -> Attempt {
        // Gh #621 §2: `MessageStarted` is **not** emitted here. It belongs to
        // the call, once, so a retried attempt continues the same message
        // instead of opening a second one; `provider_call` owns it.
        let (tx, mut rx) = tokio::sync::mpsc::channel(32);
        // The replay labels events with the producing model; the
        // request itself moves into the producer below.
        let model = request.model.clone();
        let producer = self.provider.stream(request, tx);
        tokio::pin!(producer);

        let mut text = String::new();
        // Gh #641: one run per thinking block, so every block keeps its own
        // signature. The old single `Option<String>` kept only the last one.
        let mut reasoning = ReasoningRuns::default();
        let mut acc = ToolCallAccumulator::default();
        // Gh #390 gap 1: set when the provider reported an output-limit stop.
        // Carried out on `CallResponse` so the turn can end as `Length` rather
        // than as a normal stop that merely happened to have a half-streamed call.
        let mut truncated = false;
        // Gh #624: the stream was cut mid-call (the truncation the length banner
        // would mis-describe).
        let mut cut_call = false;
        let mut usage = Usage::default();
        let mut failure: Option<(String, &'static str, bool)> = None;
        // Gh #45's stream observation buffers the normalized events
        // and replays them in order once the stream closes:
        // observation never steers or stalls a live stream.
        let mut stream_log: Vec<StreamEvent> = Vec::new();
        // Gh #621 §2: set by the first event the consumer paints. From here a
        // retry cannot be honest, and `provider_call` says so.
        let mut committed = false;
        // Gh #623: set by the first event of any kind (or a clean producer
        // return): the request reached the provider, so its staged cache claim
        // may be committed.
        let mut accepted = false;
        // Gh #464: the generation span, stamped here - where the events are
        // consumed - rather than in whatever thread renders the footer.
        let mut span = Span::default();
        // Gh #194: one registry scan per attempt; empty means no per-delta await.
        let mut stream_guard = StreamGuardRun::new(self.config.extensions.stream_guard_handles());
        let mut stream_guard_tripped = false;

        loop {
            tokio::select! {
                biased;
                // Gh #621 §1: cancellation used to return before
                // `replay_stream`, so `hooks-stream` observers never saw the
                // events the attempt did produce - a cancelled turn's partial
                // text vanished from the observation log while the transcript
                // had painted it. The replay is an await, and it is worth one.
                _ = cancel.wait_cancelled() => {
                    self.replay_stream(&model, stream_log).await;
                    return Attempt {
                        response: Err(AttemptFail {
                            message: "the turn was cancelled".to_string(),
                            class: "cancelled".to_string(),
                            retryable: false,
                            cancelled: true,
                            billed: usage,
                        }),
                        committed,
                        accepted,
                    };
                }
                item = rx.recv() => match item {
                    Some(StreamEvent::TextDelta { delta }) => {
                        accepted = true;
                        if stream_guard.active()
                            && stream_guard.feed(self, sink, &delta).await
                        {
                            stream_guard_tripped = true;
                            break;
                        }
                        committed = true;
                        stream_log.push(StreamEvent::TextDelta { delta: delta.clone() });
                        text.push_str(&delta);
                        span.note(std::time::Instant::now());
                        sink.on_event(TurnEvent::TextDelta(delta));
                    }
                    Some(StreamEvent::ReasoningDelta { delta }) => {
                        accepted = true;
                        committed = true;
                        stream_log.push(StreamEvent::ReasoningDelta { delta: delta.clone() });
                        reasoning.delta(&delta);
                        span.note(std::time::Instant::now());
                        sink.on_event(TurnEvent::ReasoningDelta(delta));
                    }
                    Some(event @ (StreamEvent::ToolCallStart { .. }
                    | StreamEvent::ToolCallArgDelta { .. }
                    | StreamEvent::ToolCallArgsReplace { .. }
                    | StreamEvent::ToolCallEnd { .. })) => {
                        // A tool-call delta is a card the consumer paints, so it
                        // commits the attempt exactly as text does.
                        accepted = true;
                        committed = true;
                        stream_log.push(event.clone());
                        acc.handle(event)
                    }
                    Some(StreamEvent::VendorEvent { kind, payload }) => {
                        stream_log.push(StreamEvent::VendorEvent { kind: kind.clone(), payload: payload.clone() });
                        note_reasoning_vendor(&mut reasoning, &kind, &payload);
                        if kind != lca_protocol::THINKING_SIGNATURE_KIND
                            && kind != lca_protocol::THINKING_START_KIND
                        {
                            tracing::debug!(%kind, %payload, "vendor event");
                        }
                    }
                    Some(StreamEvent::Usage { usage: reported }) => {
                        accepted = true;
                        stream_log.push(StreamEvent::Usage { usage: reported.clone() });
                        usage.absorb(&reported);
                    }
                    Some(StreamEvent::Error { message, retryable }) => {
                        // An error *frame* means the provider answered: the
                        // request was accepted and the prompt was read.
                        accepted = true;
                        stream_log.push(StreamEvent::Error { message: message.clone(), retryable });
                        failure = Some((message, "transport", retryable));
                        break;
                    }
                    // Gh #390 gap 1: the provider says it hit its output limit.
                    // Not a failure - the partial answer is usable - but it is
                    // kept so the turn can report `StopReason::Length`.
                    Some(StreamEvent::Truncated) => {
                        stream_log.push(StreamEvent::Truncated);
                        truncated = true;
                    }
                    None => break,
                },
                produced = &mut producer => {
                    // The producer finished; drain whatever it buffered. A
                    // producer that returned `Ok` (even with no events) got a
                    // response from the provider.
                    match produced {
                        Ok(()) => accepted = true,
                        Err(err) => failure = Some((err.message, err.class, err.retryable)),
                    }
                    while let Some(item) = rx.recv().await {
                        match item {
                            StreamEvent::TextDelta { delta } => {
                                if stream_guard.active()
                                    && stream_guard.feed(self, sink, &delta).await
                                {
                                    stream_guard_tripped = true;
                                    break;
                                }
                                committed = true;
                                stream_log.push(StreamEvent::TextDelta { delta: delta.clone() });
                                text.push_str(&delta);
                                span.note(std::time::Instant::now());
                                sink.on_event(TurnEvent::TextDelta(delta));
                            }
                            StreamEvent::ReasoningDelta { delta } => {
                                committed = true;
                                stream_log.push(StreamEvent::ReasoningDelta { delta: delta.clone() });
                                reasoning.delta(&delta);
                                span.note(std::time::Instant::now());
                                sink.on_event(TurnEvent::ReasoningDelta(delta));
                            }
                            event @ (StreamEvent::ToolCallStart { .. }
                            | StreamEvent::ToolCallArgDelta { .. }
                            | StreamEvent::ToolCallArgsReplace { .. }
                            | StreamEvent::ToolCallEnd { .. }) => {
                                committed = true;
                                stream_log.push(event.clone());
                                acc.handle(event)
                            }
                            StreamEvent::Usage { usage: reported } => {
                                stream_log.push(StreamEvent::Usage { usage: reported.clone() });
                                usage.absorb(&reported);
                            }
                            StreamEvent::Error { message, retryable } => {
                                stream_log.push(StreamEvent::Error { message: message.clone(), retryable });
                                failure = Some((message, "transport", retryable));
                            }
                            StreamEvent::Truncated => {
                                stream_log.push(StreamEvent::Truncated);
                                truncated = true;
                            }
                            StreamEvent::VendorEvent { kind, payload } => {
                                stream_log.push(StreamEvent::VendorEvent { kind: kind.clone(), payload: payload.clone() });
                                note_reasoning_vendor(&mut reasoning, &kind, &payload);
                                if kind != lca_protocol::THINKING_SIGNATURE_KIND
                                    && kind != lca_protocol::THINKING_START_KIND
                                {
                                    tracing::debug!(%kind, %payload, "vendor event");
                                }
                            }
                        }
                    }
                    break;
                }
            }
        }

        self.replay_stream(&model, stream_log).await;
        if stream_guard_tripped {
            return Attempt {
                response: Err(AttemptFail {
                    message: "the stream was stopped by a stream guard".to_string(),
                    class: "cancelled".to_string(),
                    retryable: false,
                    cancelled: true,
                    billed: usage,
                }),
                committed,
                accepted,
            };
        }
        if let Some((message, class, retryable)) = failure {
            return Attempt {
                response: Err(AttemptFail::provider(message, class, retryable, usage)),
                committed,
                accepted,
            };
        }
        // Gh #624: the accumulator reports what was still open as **incomplete**,
        // never as a call. A response cut mid-call is a truncation (the same fact
        // an output-limit stop is), so the turn ends before any tool runs; the
        // decoders no longer invent the missing end, which is what used to make a
        // half-arrived call look runnable.
        let accumulated = acc.finish();
        let mut calls = accumulated.calls;
        let protocol_errors = accumulated.errors;
        if !accumulated.incomplete.is_empty() {
            truncated = true;
            cut_call = true;
        }
        // Pi-name aliases dispatch as their canonical tool (gh #119):
        // one seam, before records, permission, and dispatch see the name.
        for call in &mut calls {
            call.name = lca_tools::canonical_tool_name(&call.name).to_string();
        }
        // Gh #464: the span rides the call's own usage record, which is the
        // one value that reaches both the assistant record and the interface
        // unchanged. A call that generated nothing (a tool call only, an
        // empty answer) stamps nothing: absence is "not measured", and the
        // footer already knows not to invent a reading for it.
        //
        // The host owns this key: a provider's own extras merge in earlier via
        // `absorb`, so a guest that set `generation_us` itself is overwritten
        // when the host measured, and removed when it did not. Otherwise a
        // guest could hand the footer a span the host never observed - which
        // is the same class of unmeasured number this issue is about.
        usage.extras.remove(GENERATION_US_EXTRA);
        if let Some(micros) = span.micros() {
            usage
                .extras
                .insert(GENERATION_US_EXTRA.to_string(), micros.to_string());
        }
        let (reasoning, reasoning_blocks) = reasoning.into_parts();
        Attempt {
            response: Ok(CallResponse {
                text,
                reasoning,
                reasoning_blocks,
                calls,
                protocol_errors,
                usage,
                truncated,
                cut_call,
            }),
            committed,
            accepted,
        }
    }
}

/// A server-requested retry delay parsed from a provider error message
/// (gh #52, pi's `getRetryDelayMs`): guests append the HTTP
/// `retry-after` / `retry-after-ms` response header as a trailing
/// `retry-after: <value>` token. Seconds (a float; `retry-after-ms`
/// is millis) first, then an HTTP-date minus now; anything else is
/// `None` and the caller falls back to exponential backoff (pi's NaN
/// branch). `now_ms` is a parameter so tests pin the date math.
fn retry_after_delay_ms(message: &str, now_ms: u64) -> Option<std::time::Duration> {
    let lower = message.to_ascii_lowercase();
    // `retry-after-ms` first: the shorter marker is its prefix.
    let (raw, is_ms) = lower
        .find("retry-after-ms:")
        .map(|index| (lower[index + 16..].trim_start(), true))
        .or_else(|| {
            lower
                .find("retry-after:")
                .map(|index| (lower[index + 12..].trim_start(), false))
        })?;
    if is_ms {
        // Already millis (pi's `retry-after-ms`): clamp negatives to
        // due-now the way a sleep does; only non-finite falls back.
        return first_token(raw).parse::<f64>().ok().and_then(|ms| {
            ms.is_finite()
                .then(|| std::time::Duration::from_millis(ms.max(0.0) as u64))
        });
    }
    // Seconds are one token; an HTTP-date has spaces, so try the
    // token first and the line remainder as a date second.
    if let Ok(secs) = first_token(raw).parse::<f64>()
        && let Some(delay) = millis_from_secs(secs)
    {
        return Some(delay);
    }
    let date_text = raw
        .trim_end_matches(['\"', '\'', '}', ']', ')', '.', ','])
        .trim_end();
    let date_ms = http_date_ms(date_text)?;
    Some(std::time::Duration::from_millis(
        date_ms.saturating_sub(now_ms),
    ))
}

/// The first whitespace-delimited token, stripped of JSON wrapping.
fn first_token(raw: &str) -> &str {
    raw.split_whitespace()
        .next()
        .unwrap_or_default()
        .trim_matches(['\"', '\'', '{', '['])
        .trim_end_matches(['\"', '\'', ',', '}', ']'])
}

/// Finite seconds to a `Duration`, clamped at zero; non-finite
/// falls back to backoff.
fn millis_from_secs(secs: f64) -> Option<std::time::Duration> {
    if !secs.is_finite() {
        return None;
    }
    Some(std::time::Duration::from_millis(
        secs.max(0.0).mul_add(1000.0, 0.0) as u64,
    ))
}

/// Parse an IMF-fixdate (`Mon, 12 Oct 2026 00:01:00 GMT`) to epoch
/// millis. Hand-rolled (Howard Hinnant's days-from-civil): the one
/// header format worth honoring without a date crate.
/// ponytail: IMF-fixdate only; another date shape falls back to backoff.
fn http_date_ms(text: &str) -> Option<u64> {
    let mut parts = text.split_whitespace();
    let weekday = parts.next()?;
    if !weekday.ends_with(',') {
        return None;
    }
    let day: u64 = parts.next()?.parse().ok()?;
    let month = match parts.next()? {
        "Jan" | "jan" => 1,
        "Feb" | "feb" => 2,
        "Mar" | "mar" => 3,
        "Apr" | "apr" => 4,
        "May" | "may" => 5,
        "Jun" | "jun" => 6,
        "Jul" | "jul" => 7,
        "Aug" | "aug" => 8,
        "Sep" | "sep" => 9,
        "Oct" | "oct" => 10,
        "Nov" | "nov" => 11,
        "Dec" | "dec" => 12,
        _ => return None,
    };
    let year: i64 = parts.next()?.parse().ok()?;
    if !(1970..=9999).contains(&year) {
        return None;
    }
    let time = parts.next()?;
    let mut clock = time.split(':');
    let hour: u64 = clock.next()?.parse().ok()?;
    let minute: u64 = clock.next()?.parse().ok()?;
    let second: u64 = clock.next()?.parse().ok()?;
    if hour > 23 || minute > 59 || second > 60 || !parts.next()?.eq_ignore_ascii_case("GMT") {
        return None;
    }
    if !(1..=31).contains(&day) {
        return None;
    }
    let shifted = if month <= 2 { year - 1 } else { year };
    let era = shifted.div_euclid(400);
    let yoe = (shifted - era * 400) as u64;
    let mp = (month + 9) % 12;
    let doy = (153 * mp + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era as u64 * 146097 + doe - 719468;
    Some(days * 86_400_000 + hour * 3_600_000 + minute * 60_000 + second * 1000)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    // Verifies: gh #52 - a `retry-after` token in the provider error
    // (seconds, pi's `retry-after` / `retry-after-ms`) sets the delay.
    #[test]
    fn retry_after_seconds_are_honored() {
        assert_eq!(
            retry_after_delay_ms("provider returned HTTP 429: busy retry-after: 2", 0),
            Some(Duration::from_secs(2))
        );
        assert_eq!(
            retry_after_delay_ms("provider returned HTTP 503: busy retry-after-ms: 1500", 0),
            Some(Duration::from_millis(1500))
        );
    }

    // Verifies: gh #52 - an HTTP-date `retry-after` sleeps until the
    // named instant (pi's `Date.parse` branch); a past date is due now.
    #[test]
    fn retry_after_http_date_is_honored() {
        // 2026-10-12T00:01:00Z: 60s after the 00:00:00Z fixture now.
        let now_ms = 1_791_763_200_000u64; // 2026-10-12T00:00:00Z
        assert_eq!(
            retry_after_delay_ms(
                "provider returned HTTP 429: busy retry-after: Mon, 12 Oct 2026 00:01:00 GMT",
                now_ms
            ),
            Some(Duration::from_secs(60))
        );
        assert_eq!(
            retry_after_delay_ms(
                "provider returned HTTP 429: busy retry-after: Mon, 12 Oct 2026 00:00:00 GMT",
                now_ms + 5_000
            ),
            Some(Duration::ZERO)
        );
    }

    // Verifies: gh #52 - an unparseable `retry-after` (pi's NaN branch)
    // is not a delay: the caller falls back to exponential backoff.
    #[test]
    fn unparseable_retry_after_falls_back_to_backoff() {
        assert_eq!(
            retry_after_delay_ms("provider returned HTTP 429: busy retry-after: soon", 0),
            None
        );
        assert_eq!(
            retry_after_delay_ms("provider returned HTTP 429: busy", 0),
            None
        );
    }
}
