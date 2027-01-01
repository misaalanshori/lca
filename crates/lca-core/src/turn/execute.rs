//! Tool execution (gh #77 + #45): one model-issued or nested call
//! through mutation, verdict, permission, dispatch, and composition.
//! Split from `turn/mod.rs` for the workspace file ceiling (gate 11).

use std::sync::Arc;

use lca_protocol::{
    DispatchError, FORMAT_VERSION, HookAction, Record, StopReason, ToolCall, ToolResult,
    ToolResultStatus, TurnEvent, Usage,
};
use lca_tools::{CancelFlag, Preview, ToolExecutor};

use super::{TurnStep, step};
use crate::registry::{Callable, DispatchOrigin};
use crate::{Agent, TurnSink};

/// Deferred discovery, served by the turn (gh #77, pi's deferred):
/// only active `direct` tools declare; everything undisclosed stays
/// out of the request until the model searches and the hit activates.
pub(super) fn tool_search_spec() -> lca_protocol::ToolSpec {
    lca_protocol::ToolSpec {
        name: crate::registry::TOOL_SEARCH_NAME.to_string(),
        description: "Find undisclosed tools by keyword and activate them for later requests.\
            Returns matching tools with their descriptions."
            .to_string(),
        parameters: serde_json::json!({
            "type": "object",
            "properties": { "query": { "type": "string" } },
        }),
        output_schema: None,
        exposure: lca_protocol::ToolExposure::Direct,
        namespace: None,
        annotations: None,
        extras: Default::default(),
    }
}

/// Fill a missing execution duration from the dispatch timer (gh
/// #214): paths with their own stamp (built-ins, WASM guests) keep
/// theirs; native handles and discovery get the dispatch window.
/// Refusals never reach here, so `None` stays impossible past this.
fn stamp_duration(mut result: ToolResult, started: std::time::Instant) -> ToolResult {
    if result.duration_ms.is_none() {
        let ms = started.elapsed().as_millis() as u64;
        result.duration_ms = Some(ms);
        result
            .extras
            .insert("duration-ms".to_string(), ms.to_string());
    }
    result
}

/// How deep tools may nest (gh #77): the host assigns
/// `<parent>/<n>` ids, and past this depth the call fails as an
/// error result instead of recursing (pi never rejects: unknown
/// tools, validation errors, and blocks all arrive as results).
const MAX_NESTED_DEPTH: u32 = 8;

/// How many nested calls one parent's result record keeps (gh #77's
/// bounded `nestedCalls`): the first entries win; the count notes
/// what fell off.
const MAX_NESTED_RECORDS: usize = 20;

/// Characters kept per nested entry: a bounded record, not a
/// transcript (nested calls never appear as their own records).
const NESTED_CONTENT_HEAD: usize = 500;

/// One nested call's bounded record (gh #77).
#[derive(Debug, Clone)]
pub(super) struct NestedSummary {
    /// The nested tool's name.
    name: String,
    /// Whether it worked.
    status: ToolResultStatus,
    /// The content's head.
    content_head: String,
    /// How long the child took, when the dispatch measured it (gh #404 slice 3).
    duration_ms: Option<u64>,
}

/// The turn's nested-call server (gh #77): the `tools` import sends
/// here from blocking threads while the turn serves on its own task.
/// The turn installs it around the run and clears it after, so a
/// stray request outside a turn fails instead of hanging.
pub(super) struct NestedServer {
    /// Incoming nested requests.
    pub(super) rx: tokio::sync::mpsc::UnboundedReceiver<lca_ext_abi::NestedCall>,
    /// **This turn's** `tools` surface (gh #622): handed to every extension call,
    /// so a call reads its own turn's endpoint and never another session's.
    pub(super) view: Arc<crate::registry::view::TurnToolsView>,
    /// `<parent id>` nth-child counters for `<parent>/<n>` ids.
    pub(super) counts: std::collections::HashMap<String, u64>,
    /// Bounded per-parent records, attached when the parent persists.
    pub(super) records: std::collections::HashMap<String, Vec<NestedSummary>>,
}

/// Closes the turn's `tools` surface when the turn ends, on every path (gh #622):
/// a late nested call answers "no turn is running" instead of reaching a receiver
/// that is going away.
pub(super) struct NestedGuard {
    pub(super) view: Arc<crate::registry::view::TurnToolsView>,
}

impl Drop for NestedGuard {
    fn drop(&mut self) {
        self.view.close();
    }
}

/// How often a running tool's held output is released when no new bytes arrive.
const LIVE_TICK: std::time::Duration = std::time::Duration::from_millis(100);

/// A running tool's output on its way to the sink: decoded, masked, emitted (gh #405, gh #715).
struct LiveOutput<'a> {
    call_id: &'a str,
    sink: &'a mut dyn TurnSink,
    decoder: lca_protocol::Utf8Stream,
    redactor: lca_debug::secret::StreamRedactor,
    /// Output came since the last tick.
    fresh: bool,
}

impl LiveOutput<'_> {
    fn push(&mut self, chunk: &[u8]) {
        self.fresh = true;
        let text = self.decoder.push(chunk);
        let shown = self.redactor.push(&text);
        self.emit(shown);
    }

    fn tick(&mut self) {
        if self.fresh {
            self.fresh = false;
            return;
        }
        let shown = self.redactor.pause();
        self.emit(shown);
    }

    fn finish(&mut self) {
        let tail = self.decoder.finish();
        let mut out = self.redactor.push(&tail);
        out.push_str(&self.redactor.finish());
        self.emit(out);
    }

    fn emit(&mut self, chunk: String) {
        if chunk.is_empty() {
            return;
        }
        self.sink.on_event(TurnEvent::ToolOutputChunk {
            call_id: self.call_id.to_string(),
            chunk,
        });
    }
}

impl Agent<'_> {
    /// One tool call: composable mutation first (gh #45), then the
    /// pre-tool verdict (FR-CORE-10 — a hook denial ends the call
    /// without ever prompting), then the permission layer on whatever
    /// call survives (a replaced call passes through like any other
    /// and is not re-hooked), then execution with the nested server
    /// draining (gh #77), then result composition (gh #45). The
    /// result record, the sink event, and the `post-tool-use` hook
    /// all belong here so no caller can forget one.
    pub(super) async fn run_tool_call(
        &mut self,
        call: &ToolCall,
        sink: &mut dyn TurnSink,
        cancel: &CancelFlag,
        server: &mut NestedServer,
        turn_usage: &mut Usage,
    ) -> TurnStep<()> {
        // The full path without the transcript tail: mutation,
        // verdict, execution, composition (gh #45 + #77). Nested
        // calls serve through this; the transcript tail (persist,
        // finish event, observe) stays the caller's.
        let (effective, result) = step!(self.run_call_full(call, 0, sink, cancel, server).await);
        self.finish_tool_call(&effective, result, sink, server, turn_usage)
            .await
    }

    /// Mutate, verdict, execute, compose (gh #45's chain around the
    /// FR-CORE-10 path). Emits `ToolStarted` once the call is final,
    /// so denied and hook-refused calls stay visible; the finish
    /// event and the record belong to the caller.
    async fn run_call_full(
        &mut self,
        call: &ToolCall,
        depth: u32,
        sink: &mut dyn TurnSink,
        cancel: &CancelFlag,
        server: &mut NestedServer,
    ) -> TurnStep<(ToolCall, ToolResult)> {
        let registry = self.config.extensions.clone();
        // Gh #45's mutation chain runs before the verdict: every
        // handler sees the previous handler's arguments.
        let mutated = match registry.mutate_tool_call(call).await {
            Ok(call) => call,
            Err(reason) => {
                let effective = call.clone();
                sink.on_event(TurnEvent::ToolStarted(effective.clone()));
                let denied = ToolResult::denied(call.call_id.clone(), reason);
                let composed = registry.compose_tool_result(&effective, denied).await;
                return TurnStep::Continue((effective, composed));
            }
        };
        let mut hook_errors: Vec<(String, String)> = Vec::new();
        let action = {
            let mut observe = |handle: &Arc<dyn lca_ext_abi::ExtensionDispatch>,
                               err: &DispatchError| {
                hook_errors.push((handle.name().to_string(), err.to_string()));
            };
            registry.pre_tool_use(&mutated, &mut observe).await
        };
        for (extension, detail) in hook_errors {
            if let Err(err) = self.record_extension_event(&extension, "error", &detail, sink) {
                return TurnStep::End(self.fail(StopReason::Error, err));
            }
        }

        // The card exists from the moment the model *asks*: pi builds tool
        // cards while the call is still streaming, and the session log has
        // already recorded the request (`Record::ToolCall` is written with
        // the response, before any permission). Emitting the start here is
        // what makes a denied, hook-refused, or schema-invalid call visible
        // at all - it settles into the same card instead of leaving the
        // transcript silent - and it keeps the `tool-call` envelope always
        // preceding its `tool-result` (docs/headless.md).
        //
        // Gh #622: the call that will run is resolved **before** it is announced.
        // A replacement may change the tool and its arguments - `ToolReplacement`
        // carries no call id, so the model's id (and its parent) survive it - and
        // announcing first is what let a hook's replacement diverge from the
        // record and the result. Denied and hook-refused calls still get a card:
        // the event is emitted with the call the turn decided on, before the
        // result that settles it.
        let mut effective = mutated;
        if let HookAction::Replace(replacement) = &action {
            effective.name = replacement.name.clone();
            effective.arguments = replacement.arguments.clone();
        }
        sink.on_event(TurnEvent::ToolStarted(effective.clone()));

        // Gh #258: resolution and verdict (names, never arguments).
        lca_debug::core::event(
            "tool.call",
            &format!(
                "name={} verdict={}",
                effective.name,
                match action {
                    HookAction::Deny(_) => "deny",
                    HookAction::Replace(_) => "replace",
                    HookAction::Allow => "allow",
                }
            ),
        );
        let started = std::time::Instant::now();
        let result = match action {
            HookAction::Deny(reason) => {
                // No permission prompt: the hook already answered
                // (FR-CORE-10).
                ToolResult::denied(effective.call_id.clone(), reason)
            }
            HookAction::Replace(_) => {
                // Gh #622: the name and arguments were taken above, with the id
                // and parent kept; the replacement runs like any other call.
                step!(
                    self.execute_after_permission(
                        &effective, &registry, sink, cancel, server, depth
                    )
                    .await
                )
            }
            HookAction::Allow => {
                step!(
                    self.execute_after_permission(
                        &effective, &registry, sink, cancel, server, depth
                    )
                    .await
                )
            }
        };
        // Gh #45's composition runs over the executed result: the
        // composed text is what the log keeps and the model sees.
        let result = registry.compose_tool_result(&effective, result).await;
        // Gh #628: a post-`tool_result` hook can rewrite the file on disk - the
        // formatter runs `rustfmt` as a subprocess, so its write never passes
        // through a tool - and the session's freshness record would still hold
        // the pre-format bytes, making the model's next `edit` fail as stale for
        // a file this very session just changed. The host re-observes the path
        // the call named, so the record is the content that is now there.
        //
        // Unconditional for `edit`/`write` (one re-read of a file this call
        // already touched), not conditional on the result text changing: a hook
        // that rewrites the file and says nothing would otherwise slip past.
        self.tools.reobserve_after_hooks(&effective);
        // Gh #258: timing and status (never the result text).
        lca_debug::core::event(
            "tool.done",
            &format!(
                "name={} ms={} status={:?}",
                effective.name,
                started.elapsed().as_millis(),
                result.status
            ),
        );
        TurnStep::Continue((effective, result))
    }

    /// Serve one nested request (gh #77): assign `<parent>/<n>`, run
    /// the full path at the next depth, emit its events with the
    /// parent attached, keep the bounded record, and reply. Never
    /// rejects a *call*: every tool-level failure answers as an error result.
    ///
    /// Gh #622: an end-of-**turn** failure (the store, not the tool) is not a tool
    /// failure, so it closes the child's `tool-call` pair through the same sink
    /// the start went through and then ends the turn. The shipped code answered
    /// the waiting guest and dropped the `TurnStep::End` on the floor, so a
    /// failure that stopped the turn looked to the UI like a call that never
    /// finished and to the loop like nothing had happened.
    async fn serve_nested(
        &mut self,
        request: lca_ext_abi::NestedCall,
        depth: u32,
        sink: &mut dyn TurnSink,
        cancel: &CancelFlag,
        server: &mut NestedServer,
    ) -> TurnStep<()> {
        let lca_ext_abi::NestedCall {
            parent_call_id,
            name,
            arguments,
            reply,
        } = request;
        // The child's id first: even a refused call answers with the
        // id its events would have carried.
        let nth = server.counts.entry(parent_call_id.clone()).or_insert(0);
        *nth += 1;
        let child_id = format!("{parent_call_id}/{nth}");
        let refused_id = child_id.clone();
        let refused = |reason: String| {
            let _ = reply.send(ToolResult::error(refused_id.clone(), reason));
        };
        if depth > MAX_NESTED_DEPTH {
            refused(format!(
                "tool `{name}` nests deeper than {MAX_NESTED_DEPTH} levels; refusing"
            ));
            return TurnStep::Continue(());
        }
        if cancel.is_cancelled() {
            refused("the turn was cancelled".to_string());
            return TurnStep::Continue(());
        }
        let registry = self.config.extensions.clone();
        // Gh #622: the orchestrator's origin, through the one predicate. The
        // refusal names the rule, because the orchestrator (a model too) reads it.
        if let Err(refusal) =
            registry.callable(&name, DispatchOrigin::Nested, self.config.plan_mode)
        {
            refused(refusal.to_string());
            return TurnStep::Continue(());
        }
        let call = ToolCall {
            call_id: child_id,
            name: name.clone(),
            arguments,
            parent_call_id: Some(parent_call_id.clone()),
        };
        let result = match Box::pin(self.run_call_full(&call, depth, sink, cancel, server)).await {
            TurnStep::Continue((_, mut result)) => {
                // A nested result is parsed by its caller, so mask it but add
                // no hidden note line (gh #718).
                let _ = lca_session::redact_tool_result_payload(&mut result);
                result
            }
            TurnStep::End(end) => {
                // The turn itself failed (the store, not the tool). The child's
                // start is paired through the sink before the turn ends, the
                // waiting guest is answered with the same result, and the end is
                // returned so the loop stops instead of carrying on from a
                // failure it swallowed (gh #622).
                let failed = ToolResult::error(
                    refused_id.clone(),
                    "the turn failed while serving the nested call".to_string(),
                );
                sink.on_event(TurnEvent::ToolFinished(failed.clone()));
                let _ = reply.send(failed);
                return TurnStep::End(end);
            }
        };
        sink.on_event(TurnEvent::ToolFinished(result.clone()));
        // The bounded record (gh #77's `nestedCalls`): filed under
        // the parent, where the parent's persist picks it up. The
        // first entries win; the parent's result carries what fits.
        let entries = server.records.entry(parent_call_id).or_default();
        if entries.len() < MAX_NESTED_RECORDS {
            entries.push(NestedSummary {
                name,
                status: result.status,
                content_head: result.content.chars().take(NESTED_CONTENT_HEAD).collect(),
                duration_ms: result.duration_ms,
            });
        }
        registry.on_post_tool_use(&call, &result).await;
        let _ = reply.send(result);
        TurnStep::Continue(())
    }

    /// Run the parent tool while serving nested requests (gh #77):
    /// the parent future borrows only its handle, never the turn, so
    /// the turn stays free to serve on the same task. Depth counts
    /// from the top-level call (0); children nest below it.
    async fn execute_with_nested(
        &mut self,
        parent: lca_ext_abi::DispatchFuture<'_, Result<ToolResult, DispatchError>>,
        depth: u32,
        sink: &mut dyn TurnSink,
        cancel: &CancelFlag,
        server: &mut NestedServer,
    ) -> TurnStep<Result<ToolResult, DispatchError>> {
        let mut parent = parent;
        // Gh #622: a closed channel disables the select arm. The shipped loop
        // matched `Some(request)` and fell through on `None`, so a closed channel
        // (another session's turn ending, in the shared-slot defect) made
        // `recv()` resolve immediately on every poll and the loop spun at 100% of
        // a core without ever yielding to the parent future.
        let mut nested_open = true;
        loop {
            tokio::select! {
                // Gh #622: the parent's own result is `Continue`; only a nested
                // call's end-of-turn failure leaves this loop as an `End`, and it
                // leaves through the caller's `step!`.
                result = &mut parent => return TurnStep::Continue(result),
                request = server.rx.recv(), if nested_open => {
                    match request {
                        Some(request) => {
                            step!(self.serve_nested(request, depth + 1, sink, cancel, server).await);
                        }
                        None => nested_open = false,
                    }
                }
            }
        }
    }

    /// Drain the turn backend's accrued nested-completion usage (#49)
    /// into the turn totals; returns it for result attribution. `None`
    /// without a backend, or when nothing accrued since the last drain.
    pub(super) fn drain_nested_usage(&self, total: &mut Usage) -> Option<Usage> {
        let drained = self.nested_backend.as_ref()?.take_usage()?;
        super::accumulate_usage(total, &drained);
        Some(drained)
    }

    /// Persist the result, emit its event, and observe (gh #45's
    /// `post-tool-use` still sees every call, composed or not).
    /// Shared by top-level calls and the mutation-blocked path so a
    /// denied-before-permission call records exactly like one.
    async fn finish_tool_call(
        &mut self,
        effective: &ToolCall,
        mut result: ToolResult,
        sink: &mut dyn TurnSink,
        server: &mut NestedServer,
        turn_usage: &mut Usage,
    ) -> TurnStep<()> {
        let registry = self.config.extensions.clone();
        // #49: this call's nested-completion usage attributes here
        // (programmatic callers read `extras`) and joins the turn
        // totals (session cost) below.
        if let Some(drained) = self.drain_nested_usage(turn_usage)
            && let Ok(json) = serde_json::to_string(&drained)
        {
            result.extras.insert("usage".to_string(), json);
        }
        // The id first: a `message_end` replacement below targets
        // this record, not the call. The bounded nested record
        // attaches here, so the event and the log share it (gh #77).
        let result_id = lca_session::new_record_id();
        let parent = match self.own_parent() {
            Ok(parent) => parent,
            Err(err) => {
                return TurnStep::End(self.fail(
                    StopReason::Error,
                    format!("cannot read the session log: {err}"),
                ));
            }
        };
        result.nested = std::mem::take(server.records.entry(result.call_id.clone()).or_default())
            .into_iter()
            .map(|summary| lca_protocol::NestedCallRecord {
                name: summary.name,
                status: summary.status,
                content_head: summary.content_head,
                duration_ms: summary.duration_ms,
            })
            .collect();
        // Gh #159/#718: the persisted tool-result and the live/model view are
        // one redacted truth; this runs before record construction and
        // ToolFinished. `spilled` already masked its display text and recorded
        // that count in `extras`, so add both counts and tell the model once.
        let hidden = lca_session::redact_tool_result_payload(&mut result);
        let earlier = result
            .extras
            .get("redacted")
            .and_then(|n| n.parse::<usize>().ok())
            .unwrap_or(0);
        result
            .content
            .push_str(&lca_session::hidden_note(hidden + earlier));
        // Gh #113: the tool's image bytes persist content-addressed
        // (hashes on the record, bytes in the attachment store), so
        // assembly and resume resolve them like user attachments. A
        // store failure fails the turn: silently dropping the image
        // would show the model a stub with no picture.
        let mut image_hashes = Vec::new();
        for image in &result.images {
            match crate::assemble::store_image_bytes_async(self.session, &image.bytes).await {
                Ok(hash) => image_hashes.push(hash),
                Err(err) => {
                    return TurnStep::End(self.fail(
                        StopReason::Error,
                        format!("cannot store the tool image: {err}"),
                    ));
                }
            }
        }
        if let Err(err) = self.store.append(
            self.session,
            Record::ToolResult {
                v: FORMAT_VERSION,
                ts: lca_session::now_ms(),
                id: result_id.clone(),
                // Gh #625 §2: the turn's own predecessor (the tool call that
                // asked for this result), not whatever the log's tail holds.
                parent,
                call_id: result.call_id.clone(),
                status: result.status,
                content: Some(result.content.clone()),
                attachment: result.extras.get("attachment").cloned(),
                truncated: result.truncated,
                duration_ms: result.duration_ms,
                exit_code: result.exit_code,
                full_output_path: result.full_output_path.clone(),
                nested: result.nested.clone(),
                images: image_hashes,
            },
        ) {
            return TurnStep::End(self.fail(
                StopReason::Error,
                format!("cannot write to the session log: {err}"),
            ));
        }
        // Gh #720: the result is the turn's new tail anchor, so the next record
        // links to it rather than to the assistant step that started the round.
        self.note_own(&result_id);
        sink.on_event(TurnEvent::ToolFinished(result.clone()));
        // Gh #45/#720: `message_end` fires for finalized tool results; the
        // replacement is the turn's next linked record and a failed write ends
        // the turn with the named error.
        if let Some(replacement) = registry
            .message_end_replacement("tool-result", &result.content)
            .await
        {
            step!(self.append_edit(&result_id, replacement));
        }
        registry.on_post_tool_use(effective, &result).await;
        TurnStep::Continue(())
    }

    /// The permission layer plus execution (FR-TOOL-3's path), shared by
    /// allow and replace, top-level and nested alike.
    async fn execute_after_permission(
        &mut self,
        call: &ToolCall,
        registry: &Arc<crate::registry::ExtensionRegistry>,
        sink: &mut dyn TurnSink,
        cancel: &CancelFlag,
        server: &mut NestedServer,
        depth: u32,
    ) -> TurnStep<ToolResult> {
        // Phase 2 seam note: hooks have already run by the time this is
        // called (FR-CORE-10: hook before permission).
        //
        // Gh #622: **the same predicate that declared the tool decides whether it
        // runs.** Before this, the executor asked only "who owns this name?" -
        // `tool_owner` - and ran whatever it found, so a disabled extension, a
        // `Hidden` tool, an orchestrator-only `Codemode` tool, a deactivated
        // `ActiveSet` entry, or a built-in excluded with `--no-builtin-tools`
        // executed when the model called it. The refusal is named and nothing
        // runs, prompts, or validates: a call that should never have been offered
        // is not worth asking the user about.
        let callable = match registry.callable(
            &call.name,
            DispatchOrigin::of_depth(depth),
            self.config.plan_mode,
        ) {
            Ok(callable) => callable,
            Err(refusal) => {
                return TurnStep::Continue(ToolResult::error(
                    call.call_id.clone(),
                    refusal.to_string(),
                ));
            }
        };
        //
        // Validate the arguments against the schema the model saw before the
        // tool runs (extension authoring guide); an invalid call never reaches
        // the tool. Extension schemas come from the registry, built-ins from
        // the executor's own table, discovery from its static spec.
        let schema = registry
            .tool_schema(&call.name)
            .map(|spec| spec.parameters.clone())
            .or_else(|| {
                ToolExecutor::specs(self.tools.resolved_shell())
                    .into_iter()
                    .find(|spec| spec.name == call.name)
                    .map(|spec| spec.parameters)
            })
            .or_else(|| {
                (call.name == crate::registry::TOOL_SEARCH_NAME)
                    .then(|| tool_search_spec().parameters)
            });
        if let Some(schema) = schema
            && let Err(reason) = lca_provider::validate_against_schema(&schema, &call.arguments)
        {
            return TurnStep::Continue(ToolResult::error(
                call.call_id.clone(),
                format!("invalid arguments for `{}`: {reason}", call.name),
            ));
        }
        // Gh #392: an edit or write previews its change before permission is
        // asked, so the user decides with the diff in front of them. A match
        // failure ends the call here: no permission question is put for a
        // change that cannot run. The read rules are loaded first so a file the
        // model may not read produces no preview.
        if depth == 0
            && matches!(callable, Callable::Builtin)
            && matches!(call.name.as_str(), "edit" | "write")
        {
            let filter = self
                .grants
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .read_filter(self.tools.workspace());
            self.tools.set_read_filter(filter);
            if let Some(preview) = self.tools.preview(call) {
                match preview {
                    Preview::Diff(diff) => {
                        let (diff, _) = lca_debug::secret::redact_tool_text(&diff);
                        sink.on_event(TurnEvent::ToolPreview {
                            call_id: call.call_id.clone(),
                            diff: Some(diff),
                            error: None,
                        })
                    }
                    Preview::Error(error) => {
                        let (shown, _) = lca_debug::secret::redact_tool_text(&error);
                        sink.on_event(TurnEvent::ToolPreview {
                            call_id: call.call_id.clone(),
                            diff: None,
                            error: Some(shown),
                        });
                        return TurnStep::Continue(ToolResult::error(call.call_id.clone(), error));
                    }
                }
            }
        }
        let approved = self.tools.required_permission(call);
        if let Some(action) = &approved {
            match self.authorize(call, action) {
                TurnStep::Continue(None) => {}
                TurnStep::Continue(Some(denied)) => return TurnStep::Continue(denied),
                TurnStep::End(outcome) => return TurnStep::End(outcome),
            }
        }
        // Gh #759: the read rules a search applies to every file it would open
        // or name are taken after the question, so an answer or a rule given
        // while the prompt was open counts. The store lock is released before
        // the search starts.
        if matches!(call.name.as_str(), "list" | "glob" | "grep") {
            let filter = self
                .grants
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .read_filter(self.tools.workspace());
            self.tools.set_read_filter(filter);
        }

        // Deferred discovery (gh #77): search, activate the hits, and
        // report them. The next request declares the newly active.
        if matches!(callable, Callable::ToolSearch) {
            let started = std::time::Instant::now();
            return TurnStep::Continue(stamp_duration(
                self.run_tool_search(call, registry),
                started,
            ));
        }

        // Extension tool or built-in: one dispatch table, no mode
        // branching at this call site beyond asking who owns the name
        // (FR-EXT-6 lives in the registry's single trait). Extension
        // execution drains the nested server while it runs (gh #77);
        // built-ins never nest, so they run straight through.
        //
        // Gh #622: the handle comes from the predicate's answer, not from a
        // second lookup, so there is no path from "not declared" to "runs".
        if let Callable::Extension(handle) = callable {
            // Gh #214: the dispatch timer backstops paths without
            // their own stamp (native handles); self-stamped results
            // (WASM, built-ins) keep theirs.
            let started = std::time::Instant::now();
            let executed = step!(
                self.execute_with_nested(
                    handle.execute_tool_for_turn(call, server.view.clone()),
                    depth,
                    sink,
                    cancel,
                    server,
                )
                .await
            );
            return TurnStep::Continue(match executed {
                Ok(result) => stamp_duration(result, started),
                Err(err) => {
                    let event = match err {
                        DispatchError::Disabled => "disabled",
                        _ => "error",
                    };
                    if let Err(write_err) =
                        self.record_extension_event(handle.name(), event, &err.to_string(), sink)
                    {
                        return TurnStep::End(self.fail(StopReason::Error, write_err));
                    }
                    ToolResult::error(call.call_id.clone(), err.to_string())
                }
            });
        }

        let cancel_for_tool = cancel.clone();
        // Gh #405 gap 4 + gh #715: decode through Utf8Stream (a pipe read is a
        // byte boundary, never a character boundary), mask through the strict
        // stream redactor before any consumer sees the text, and let the final
        // finished result redaction agree with it.
        let live = std::sync::Mutex::new(LiveOutput {
            call_id: &call.call_id,
            sink,
            decoder: lca_protocol::Utf8Stream::new(),
            redactor: lca_debug::secret::StreamRedactor::default(),
            fresh: false,
        });
        let result = {
            let mut on_output = |chunk: &[u8]| crate::lock(&live).push(chunk);
            let run = self.tools.execute_approved(
                call,
                approved.as_ref(),
                &mut on_output,
                &cancel_for_tool,
            );
            tokio::pin!(run);
            loop {
                tokio::select! {
                    biased;
                    result = &mut run => break result,
                    // A prompt or a progress line has no newline to wait for.
                    () = lca_tools::rt::sleep(LIVE_TICK) => crate::lock(&live).tick(),
                }
            }
        };
        crate::lock(&live).finish();
        TurnStep::Continue(result)
    }

    /// Deferred discovery served (gh #77): match, activate the hits,
    /// and report them with their namespaces. Unknown queries match
    /// nothing; an empty query lists every discoverable tool.
    fn run_tool_search(
        &self,
        call: &ToolCall,
        registry: &Arc<crate::registry::ExtensionRegistry>,
    ) -> ToolResult {
        let query = serde_json::from_str::<serde_json::Value>(&call.arguments)
            .ok()
            .and_then(|value| {
                value
                    .get("query")
                    .and_then(|q| q.as_str())
                    .map(str::to_string)
            })
            .unwrap_or_default();
        let hits = registry.tool_search(&query);
        if hits.is_empty() {
            return ToolResult::ok(
                call.call_id.clone(),
                format!("no undisclosed tools match `{query}`"),
            );
        }
        let names: Vec<String> = hits.iter().map(|spec| spec.name.clone()).collect();
        // #55: discovery records hits without disturbing the user's
        // own active set; the next request declares them.
        let _ = registry.note_discovered(&names);
        let mut lines = vec![format!("{} tool(s) activated:", hits.len())];
        for spec in &hits {
            match &spec.namespace {
                Some(namespace) => lines.push(format!(
                    "- {} [{}]: {}",
                    spec.name, namespace.name, spec.description
                )),
                None => lines.push(format!("- {}: {}", spec.name, spec.description)),
            }
        }
        ToolResult::ok(call.call_id.clone(), lines.join("\n"))
    }

    /// The called tool's annotations for the permission prompt (#78):
    /// extension specs from the registry, built-in specs from the
    /// executor table. `None` renders exactly `display`.
    fn tool_annotations(&self, name: &str) -> Option<lca_protocol::ToolAnnotations> {
        if let Some(hints) = self.config.extensions.tool_annotations(name) {
            return Some(hints);
        }
        lca_tools::ToolExecutor::specs(self.tools.resolved_shell())
            .into_iter()
            .find(|spec| spec.name == name)
            .and_then(|spec| spec.annotations)
    }

    /// The permission check for a gated tool: let the authorize flow take the
    /// shared store's lock for its own three phases, record the decision, and
    /// report a denial as a denied result. `Ok(None)` means proceed;
    /// `Ok(Some(result))` is the denial to return.
    ///
    /// Gh #630: the store is **not** locked here. `authorize` takes it to
    /// decide, releases it for the human, and takes it again to record - so a
    /// modal can never deadlock another thread's read of the store (the TUI's
    /// grants view, an extension's own capability check).
    fn authorize(
        &mut self,
        call: &ToolCall,
        action: &lca_permissions::Action,
    ) -> TurnStep<Option<ToolResult>> {
        // #78: the called tool's hints ride to the prompt;
        // built-ins without specs read `None`. Computed before the
        // authorize call so the prompt borrow below never aliases it.
        let annotations = self.tool_annotations(&call.name);
        let outcome = match lca_permissions::authorize(
            &self.grants,
            self.tools.workspace(),
            action,
            self.proposals,
            self.prompt,
            annotations.as_ref(),
        ) {
            Ok(outcome) => outcome,
            Err(err) => {
                // #152: a grant-store write failure warns instead of
                // evaporating; the `~/.lca/logs/lca.log` line is what a
                // later reader has when the turn itself only says it
                // failed.
                tracing::warn!(%err, "permission store error; failing the turn");
                return TurnStep::End(
                    self.fail(StopReason::Error, format!("permission store error: {err}")),
                );
            }
        };
        // A prompted answer and a yolo answer both belong in the log; a
        // rule denial is recorded too (ADR-0042: approve everything must
        // never mean forget everything). Gh #259: an allow rule's silent
        // allowance records the same way — the rule is the decision.
        if outcome.prompted || outcome.denied_by_rule || outcome.yolo || outcome.allowed_by_rule {
            let record = Record::Permission {
                v: FORMAT_VERSION,
                ts: lca_session::now_ms(),
                id: lca_session::new_record_id(),
                parent: None,
                action: action.display(),
                // Gh #636 §3: an auto-approve is recorded as itself, not as a
                // human `once` - a log that cannot tell the two apart is a log
                // that reports an answer nobody gave.
                decision: if outcome.stored_pattern.is_some() {
                    lca_protocol::PermissionDecision::Always
                } else if outcome.auto_approved || (outcome.yolo && outcome.allowed) {
                    lca_protocol::PermissionDecision::AutoOnce
                } else if outcome.allowed {
                    lca_protocol::PermissionDecision::Once
                } else {
                    lca_protocol::PermissionDecision::Denied
                },
                pattern: outcome.stored_pattern.clone(),
            };
            if let Err(err) = self.store.append(self.session, record) {
                tracing::error!(%err, "cannot record permission decision");
            }
        }
        if !outcome.allowed {
            let reason = if outcome.denied_by_rule {
                format!("A permission rule denied this action: {}", action.display())
            } else {
                format!("The user denied this action: {}", action.display())
            };
            return TurnStep::Continue(Some(ToolResult::denied(call.call_id.clone(), reason)));
        }
        TurnStep::Continue(None)
    }
}
