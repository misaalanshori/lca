//! WASM hook dispatch (gh #45 + the six legacy points): every
//! `ExtensionDispatch` hook method over its component call. Split from
//! `lib.rs` for the workspace file ceiling (gate 11).

use super::*;
use crate::catalog::{catalog_specs_work, execute_catalog_work};
use crate::tool_hooks::{
    before_compact_work, before_settle_work, cache_decision_work, compact_failed_work,
    message_end_work, observe_work, pre_tool_work, pre_turn_work, session_close_work,
    stream_event_work, stream_guard_work, tool_call_work, tool_result_work, trust_work,
    turn_end_work,
};

impl lca_ext_abi::ExtensionDispatch for WasmExtension {
    fn may_mutate_workspace(&self) -> bool {
        // The engine's grants are the truth the call itself is gated on.
        self.inner.cap.may_mutate_workspace()
    }

    fn name(&self) -> &str {
        &self.inner.name
    }

    fn manifest_text(&self) -> Option<String> {
        Some(self.inner.manifest_text.clone())
    }

    fn delivery(&self) -> DeliveryMode {
        DeliveryMode::Wasm
    }

    /// Gh #629 §3: a disabled extension releases the OS handles its calls
    /// created. A trap's scope already released its own generation, so this
    /// never double-releases another concurrent call's handles in the trap
    /// path; this method is only reached from the registry's administrative
    /// toggle.
    fn on_disabled(&self) {
        self.inner.cap.release_call_handles();
    }

    fn worlds(&self) -> Vec<World> {
        // Gh #288: the string→`World` mapping is `lca_ext_abi::WORLDS`, not a
        // `match` here. It used to be this `match`, plus a `==` chain in the
        // loader, plus the schema's `enum` - three copies of one fact. The
        // validator in `Manifest::parse` now refuses any name the table does not
        // hold, so by the time a manifest reaches here every entry resolves;
        // keeping `filter_map` is belt-and-braces for a manifest built in code.
        self.inner
            .worlds
            .iter()
            .filter_map(|world| lca_ext_abi::parse_world(world))
            .collect()
    }

    /// Install the tool registry surface (gh #77): the running turn
    /// calls this so the `tools` import serves through it.
    fn set_tools_view(&self, view: Arc<dyn lca_ext_abi::ToolsRegistryView>) {
        *self
            .inner
            .tools_view
            .lock()
            .unwrap_or_else(|poison| poison.into_inner()) = Some(view);
    }

    fn tool_specs(&self) -> Result<Vec<ToolSpec>, DispatchError> {
        // A suite guest serves every tool through the catalog (gh
        // #77); a single-tool guest wraps its one schema as a direct
        // tool with no namespace, exactly the pre-catalog shape.
        let specs = if self.worlds().contains(&World::ToolCatalog) {
            self.blocking(catalog_specs_work)
                .map_err(|err| to_dispatch(err, self.name()))?
        } else if !self.worlds().contains(&World::Tool) {
            return Err(DispatchError::MissingWorld {
                extension: self.name().to_string(),
                world: "tool",
            });
        } else {
            vec![self.schema().map_err(|err| to_dispatch(err, self.name()))?]
        };
        // Gh #353: remember what we declared, so the result crossing validates a
        // structured payload against the **same** spec the model was shown.
        self.inner.declare_specs(&specs);
        Ok(specs)
    }

    fn execute_tool<'a>(
        &'a self,
        call: &'a ToolCall,
    ) -> lca_ext_abi::DispatchFuture<'a, Result<lca_protocol::ToolResult, DispatchError>> {
        // No turn handed a view in: the store falls back to the handle's
        // installed slot, which is what every pre-#622 caller (and a test) has.
        self.run_tool(call, None)
    }

    /// Gh #622: the turn's own `tools` surface travels with the call, so the
    /// guest's `tools` import reads its turn's endpoint even when two sessions
    /// share this handle.
    fn execute_tool_for_turn<'a>(
        &'a self,
        call: &'a ToolCall,
        view: std::sync::Arc<dyn lca_ext_abi::ToolsRegistryView>,
    ) -> lca_ext_abi::DispatchFuture<'a, Result<lca_protocol::ToolResult, DispatchError>> {
        self.run_tool(call, Some(view))
    }

    fn command_specs(&self) -> Result<Vec<DispatchCommandSpec>, DispatchError> {
        if !self.worlds().contains(&World::Command) {
            return Err(DispatchError::MissingWorld {
                extension: self.name().to_string(),
                world: "command",
            });
        }
        self.blocking(command_specs_work)
            .map_err(|err| to_dispatch(err, self.name()))
    }

    fn cli_spec(&self) -> Result<Option<lca_protocol::CliSpec>, DispatchError> {
        if !self.worlds().contains(&World::Cli) {
            return Err(DispatchError::MissingWorld {
                extension: self.name().to_string(),
                world: "cli",
            });
        }
        self.blocking(crate::cli::cli_spec_work)
            .map_err(|err| to_dispatch(err, self.name()))
    }

    fn run_cli(&self, argv: &[String]) -> Result<i32, DispatchError> {
        if !self.worlds().contains(&World::Cli) {
            return Err(DispatchError::MissingWorld {
                extension: self.name().to_string(),
                world: "cli",
            });
        }
        let argv = argv.to_vec();
        self.blocking(move |inner| crate::cli::cli_run_work(inner, &argv))
            .map_err(|err| to_dispatch(err, self.name()))
    }

    fn invoke_command(
        &self,
        _name: &str,
        argument: &str,
    ) -> Result<Vec<CommandEffect>, DispatchError> {
        if !self.worlds().contains(&World::Command) {
            return Err(DispatchError::MissingWorld {
                extension: self.name().to_string(),
                world: "command",
            });
        }
        let leaf = _name.to_string();
        let argument = argument.to_string();
        // Gh #224: the loop-thread gate is a fact about the *caller*. Read it
        // before the work moves to the driver thread, and refuse dialogs on
        // the guest call only when a caller that may not ask (the interface
        // thread) invoked us; a dialog-capable command runs off that thread.
        let forbid_dialogs = lca_tools::dialogs_forbidden();
        self.blocking(move |inner| invoke_work(inner, &leaf, &argument, forbid_dialogs))
            .map_err(|err| to_dispatch(err, self.name()))
    }

    fn invoke_command_argv(
        &self,
        name: &str,
        argument: &str,
        args: &[String],
    ) -> Result<Vec<CommandEffect>, DispatchError> {
        if !self.worlds().contains(&World::Command) {
            return Err(DispatchError::MissingWorld {
                extension: self.name().to_string(),
                world: "command",
            });
        }
        let leaf = name.to_string();
        let argument = argument.to_string();
        let args = args.to_vec();
        let forbid_dialogs = lca_tools::dialogs_forbidden();
        self.blocking(move |inner| invoke_argv_work(inner, &leaf, &argument, &args, forbid_dialogs))
            .map_err(|err| to_dispatch(err, self.name()))
    }

    fn provider_models(
        &self,
        settings: &[(String, String)],
    ) -> Result<Vec<ModelInfo>, DispatchError> {
        if !self.worlds().contains(&World::Provider) {
            return Err(DispatchError::MissingWorld {
                extension: self.name().to_string(),
                world: "provider",
            });
        }
        let settings = settings.to_vec();
        self.blocking(move |inner| provider_models_work(inner, &settings))
            .map_err(|err| to_dispatch(err, self.name()))
    }

    fn stream_completion<'a>(
        &'a self,
        request: CompletionRequest,
        sink: &'a dyn EventSink,
    ) -> lca_ext_abi::DispatchFuture<'a, Result<(), DispatchError>> {
        Box::pin(async move {
            if !self.worlds().contains(&World::Provider) {
                return Err(DispatchError::MissingWorld {
                    extension: self.name().to_string(),
                    world: "provider",
                });
            }
            // The component call runs on the blocking pool (ADR-0014);
            // events cross back through an unbounded bridge the async
            // side drains into `sink` with real backpressure. A dropped
            // `sink` (or a dropped future) ends the stream: the bridge
            // send fails and the work loop stops (FR-CONC-3).
            let (stx, mut srx) = tokio::sync::mpsc::unbounded_channel();
            struct Bridge(tokio::sync::mpsc::UnboundedSender<lca_protocol::StreamEvent>);
            impl EventSink for Bridge {
                fn push(&self, event: lca_protocol::StreamEvent) -> bool {
                    self.0.send(event).is_ok()
                }
            }
            let work_inner = self.inner.clone();
            let fail_inner = self.inner.clone();
            let bump_inner = self.inner.clone();
            let extension = self.inner.name.clone();
            let mut join = tokio::task::spawn_blocking(move || {
                provider_stream_work(&work_inner, request, Arc::new(Bridge(stx)))
            });
            let mut joined: Option<Result<Result<(), CallError>, tokio::task::JoinError>> = None;
            loop {
                if joined.is_some() {
                    while let Some(event) = srx.recv().await {
                        let _ = sink.push(event);
                    }
                    break;
                }
                tokio::select! {
                    maybe = srx.recv() => match maybe {
                        None => break,
                        Some(event) => if !sink.push(event) {
                            // Receiver gone: trap the guest so the blocking
                            // work ends promptly, then drain the bridge. Gh
                            // #627: the bump only reaches a scope that is
                            // cancelled, so this no longer assassinates a
                            // sibling call on the same extension.
                            bump_inner.bump_epoch();
                            while srx.recv().await.is_some() {}
                            break;
                        },
                    },
                    result = &mut join => joined = Some(result),
                }
            }
            let result = match joined {
                Some(result) => result,
                None => join.await,
            };
            match result {
                Ok(inner_result) => inner_result.map_err(|err| to_dispatch(err, &extension)),
                Err(_) => {
                    fail_inner.disable();
                    Err(DispatchError::Failed(format!(
                        "{extension}: host call panicked"
                    )))
                }
            }
        })
    }

    fn identity_login(
        &self,
    ) -> lca_ext_abi::DispatchFuture<'static, Result<IdentityOutcome, DispatchError>> {
        let inner = self.inner.clone();
        let extension = inner.name.clone();
        Box::pin(async move {
            if !inner.worlds.contains(&"provider".to_string()) {
                return Err(DispatchError::MissingWorld {
                    extension,
                    world: "provider",
                });
            }
            pool_call(inner, |inner| {
                identity_simple_work(inner, IdentityOp::Login)
            })
            .await
            .map_err(|err| to_dispatch(err, &extension))
        })
    }

    fn identity_logout(
        &self,
    ) -> lca_ext_abi::DispatchFuture<'static, Result<IdentityOutcome, DispatchError>> {
        let inner = self.inner.clone();
        let extension = inner.name.clone();
        Box::pin(async move {
            if !inner.worlds.contains(&"provider".to_string()) {
                return Err(DispatchError::MissingWorld {
                    extension,
                    world: "provider",
                });
            }
            pool_call(inner, |inner| {
                identity_simple_work(inner, IdentityOp::Logout)
            })
            .await
            .map_err(|err| to_dispatch(err, &extension))
        })
    }

    fn identity_usage(
        &self,
    ) -> lca_ext_abi::DispatchFuture<'static, Result<Result<Usage, IdentityOutcome>, DispatchError>>
    {
        let inner = self.inner.clone();
        let extension = inner.name.clone();
        Box::pin(async move {
            if !inner.worlds.contains(&"provider".to_string()) {
                return Err(DispatchError::MissingWorld {
                    extension,
                    world: "provider",
                });
            }
            pool_call(inner, identity_usage_work)
                .await
                .map_err(|err| to_dispatch(err, &extension))
        })
    }

    fn login_options(
        &self,
    ) -> lca_ext_abi::DispatchFuture<'static, Result<Vec<lca_protocol::LoginOption>, DispatchError>>
    {
        let inner = self.inner.clone();
        let extension = inner.name.clone();
        Box::pin(async move {
            // A provider without the login surface has no options; the host
            // still shows its own "Custom endpoint…" entry.
            if !inner.worlds.contains(&"provider".to_string()) {
                return Ok(Vec::new());
            }
            pool_call(inner, login_options_work)
                .await
                .map_err(|err| to_dispatch(err, &extension))
        })
    }

    fn login_submit(
        &self,
        answer: lca_protocol::LoginAnswer,
    ) -> lca_ext_abi::DispatchFuture<'static, Result<Vec<(String, String)>, DispatchError>> {
        let inner = self.inner.clone();
        let extension = inner.name.clone();
        Box::pin(async move {
            if !inner.worlds.contains(&"provider".to_string()) {
                return Ok(Vec::new());
            }
            pool_call(inner, move |inner| login_submit_work(inner, answer))
                .await
                .map_err(|err| to_dispatch(err, &extension))
        })
    }

    fn compact(
        &self,
        records: &[lca_protocol::Record],
    ) -> lca_ext_abi::DispatchFuture<'static, Result<String, DispatchError>> {
        if !self.worlds().contains(&World::Compaction) {
            return Box::pin(std::future::ready(Err(DispatchError::MissingWorld {
                extension: self.name().to_string(),
                world: "compaction",
            })));
        }
        let records = records.to_vec();
        let inner = self.inner.clone();
        let extension = inner.name.clone();
        Box::pin(async move {
            pool_call(inner, move |inner| compact_work(inner, records))
                .await
                .map_err(|err| to_dispatch(err, &extension))
        })
    }

    fn transform_messages(
        &self,
        messages: Vec<lca_protocol::ChatMessage>,
    ) -> lca_ext_abi::DispatchFuture<
        'static,
        Result<Result<Vec<lca_protocol::ChatMessage>, String>, DispatchError>,
    > {
        if !self.worlds().contains(&World::ContextTransform) {
            return Box::pin(std::future::ready(Err(DispatchError::MissingWorld {
                extension: self.name().to_string(),
                world: "context-transform",
            })));
        }
        let inner = self.inner.clone();
        let extension = inner.name.clone();
        Box::pin(async move {
            pool_call(inner, move |inner| transform_work(inner, messages))
                .await
                .map_err(|err| to_dispatch(err, &extension))
        })
    }

    fn ui_regions(&self) -> Vec<String> {
        // The trait still speaks strings (the interface layer keys its scroll
        // state by region name); the *vocabulary* is `UiRegion`, and this is the
        // one place it is spelled out for that boundary.
        self.inner
            .ui_regions
            .iter()
            .map(|region| region.as_str().to_string())
            .collect()
    }

    fn render(&self, region: &str) -> Result<Option<lca_protocol::WidgetTree>, DispatchError> {
        let Some(region) = declared_region(&self.inner, region) else {
            // Gh #149: an unknown spelling is a refusal that names the value,
            // never a `None` that looks like an empty region. Nothing in this
            // tree can reach it - the interface passes literals and the manifest
            // is parsed into the enum - so this is the guard for a future caller
            // that builds a region name from data.
            return Err(unknown_region(region));
        };
        if !self.worlds().contains(&World::Ui) || !self.inner.ui_regions.contains(&region) {
            if self.worlds().contains(&World::Ui) {
                // Declared the world but not this region: the denial is
                // recorded, the export is never called (catalog `ui`).
                self.inner.cap.note_ui_denial(region.as_str());
            }
            return Ok(None);
        }
        // Frame-time call: the same blocking thread a registration call
        // uses (Wasmtime's sync WASI needs no runtime poll). A small
        // wasm component answers within the frame budget; ponytail:
        // measure with NFR-4's numbers if a heavy extension ever
        // misses it.
        self.blocking(move |inner| render_work(inner, region))
            .map_err(|err| to_dispatch(err, self.name()))
    }

    fn tool_card_tools(&self) -> Vec<String> {
        if !self.worlds().contains(&World::ToolRenderer) {
            return Vec::new();
        }
        self.inner.tool_cards.clone()
    }

    /// Gh #407 §4.4: the pull-shaped tool-card seam. The host asks only for a
    /// tool the manifest granted; a refusal, an invalid tree or a trap answers
    /// the fallback path rather than failing the transcript, and the failure is
    /// journaled once per tool (`Inner::note_tool_card_failure`).
    fn render_tool_card(
        &self,
        card: &lca_protocol::ToolCard,
    ) -> Result<Result<lca_protocol::WidgetTree, String>, DispatchError> {
        if !self.worlds().contains(&World::ToolRenderer) {
            return Err(DispatchError::MissingWorld {
                extension: self.name().to_string(),
                world: "tool-renderer",
            });
        }
        if !self
            .inner
            .tool_cards
            .iter()
            .any(|tool| tool == &card.tool_name)
        {
            let reason = format!(
                "the manifest does not declare `{}` for tool cards",
                card.tool_name
            );
            self.inner.note_tool_card_failure(&card.tool_name, &reason);
            return Ok(Err(reason));
        }
        let asked = card.clone();
        match self.blocking(move |inner| render_tool_card_work(inner, &asked)) {
            Ok(Ok(tree)) => {
                if let Err(problem) = tree.validate() {
                    let reason = format!("invalid row: {problem}");
                    self.inner.note_tool_card_failure(&card.tool_name, &reason);
                    return Ok(Err(reason));
                }
                Ok(Ok(tree))
            }
            Ok(Err(reason)) => {
                self.inner.note_tool_card_failure(&card.tool_name, &reason);
                Ok(Err(reason))
            }
            Err(err) => {
                let dispatch = to_dispatch(err, self.name());
                self.inner
                    .note_tool_card_failure(&card.tool_name, &dispatch.to_string());
                Err(dispatch)
            }
        }
    }

    fn has_editor_component(&self) -> bool {
        if !self.worlds().contains(&World::EditorComponent) {
            return false;
        }
        self.inner.editor_component_granted
    }

    /// Gh #407 §4.4: the pull-shaped composer-row seam. The host asks the
    /// guest for rows each frame the composer is drawn; a refusal, an invalid
    /// tree or a trap falls back to the app editor for that frame, and the
    /// failure is journaled once per extension (`Inner::note_editor_component_failure`).
    fn render_editor(
        &self,
        composer: &lca_protocol::Composer,
    ) -> Result<Result<lca_protocol::WidgetTree, String>, DispatchError> {
        if !self.worlds().contains(&World::EditorComponent) {
            return Err(DispatchError::MissingWorld {
                extension: self.name().to_string(),
                world: "editor-component",
            });
        }
        if !self.inner.editor_component_granted {
            let reason =
                "the manifest does not declare the `editor-component` capability".to_string();
            self.inner.note_editor_component_failure(&reason);
            return Ok(Err(reason));
        }
        let asked = composer.clone();
        match self.blocking(move |inner| render_editor_work(inner, &asked)) {
            Ok(Ok(tree)) => {
                if let Err(problem) = tree.validate() {
                    let reason = format!("invalid row: {problem}");
                    self.inner.note_editor_component_failure(&reason);
                    return Ok(Err(reason));
                }
                Ok(Ok(tree))
            }
            Ok(Err(reason)) => {
                self.inner.note_editor_component_failure(&reason);
                Ok(Err(reason))
            }
            Err(err) => {
                let dispatch = to_dispatch(err, self.name());
                self.inner
                    .note_editor_component_failure(&dispatch.to_string());
                Err(dispatch)
            }
        }
    }

    fn autocomplete_triggers(&self) -> Result<Vec<String>, DispatchError> {
        if !self.worlds().contains(&World::AutocompleteTrigger) {
            return Ok(Vec::new());
        }
        self.blocking(crate::tool_hooks::autocomplete_triggers_work)
            .map_err(|err| to_dispatch(err, self.name()))
    }

    fn autocomplete_query(
        &self,
        prefix: &str,
        token: &str,
    ) -> Result<Result<Vec<lca_protocol::AutocompleteRow>, String>, DispatchError> {
        if !self.worlds().contains(&World::AutocompleteTrigger) {
            return Err(DispatchError::MissingWorld {
                extension: self.name().to_string(),
                world: "autocomplete-trigger",
            });
        }
        let prefix = prefix.to_string();
        let token = token.to_string();
        self.blocking(move |inner| {
            crate::tool_hooks::autocomplete_query_work(inner, &prefix, &token)
        })
        .map_err(|err| to_dispatch(err, self.name()))
    }

    fn on_ui_event(
        &self,
        region: &str,
        input: &lca_protocol::UiInput,
    ) -> Result<lca_protocol::UiEffect, DispatchError> {
        let Some(region) = declared_region(&self.inner, region) else {
            return Err(unknown_region(region));
        };
        if !self.worlds().contains(&World::Ui) || !self.inner.ui_regions.contains(&region) {
            return Ok(lca_protocol::UiEffect::None);
        }
        let input = input.clone();
        self.blocking(move |inner| event_work(inner, region, &input))
            .map_err(|err| to_dispatch(err, self.name()))
    }

    fn serve_http_mount(
        &self,
        session: &str,
    ) -> Option<std::sync::Arc<dyn lca_protocol::http::ServeHttpNamespace>> {
        crate::serve_http::mount_for(self, session)
    }

    fn interrupt(&self) {
        // FR-CONC-1: epoch interruption, independent of the fuel budget.
        //
        // Gh #627: a cancel is a statement about **the turn**, not about the
        // extension. It is recorded as the turn's, and it marks the turn-scoped
        // calls that are live *now* - never the extension, so a UI render, a
        // slash command or an inbound `serve-http` request that starts after
        // this line starts clean (the brick this issue is about), and one that
        // is running right now is not the turn's work and is left alone.
        self.inner.turn_cancel.store(true, Ordering::SeqCst);
        if self.inner.scopes.cancel_turn_calls() > 0 {
            // The bump is what reaches a guest mid-execution; each store's
            // deadline callback answers it for its own scope only.
            self.inner.bump_epoch();
            // Gh #769 part 4: a manifest with cancel_grace_ms gets one extra
            // bump after the grace, so a guest that does not react in time is
            // still stopped. The thread holds a Weak so it never keeps the
            // extension alive, and a late bump is harmless to other calls.
            let grace = self.inner.limits.cancel_grace;
            if !grace.is_zero() {
                let weak = Arc::downgrade(&self.inner);
                let _ = std::thread::Builder::new()
                    .name("lca-ext-grace".to_string())
                    .spawn(move || {
                        std::thread::sleep(grace);
                        if let Some(inner) = weak.upgrade() {
                            inner.bump_epoch();
                        }
                    });
            }
        }
        // An epoch bump only fires at a guest code point, so a host import
        // blocked in a long wait would never see it: flag the capability
        // engine too, and the wait polls its way out (FR-CONC-1, NFR-29).
        self.inner.cap.cancel();
    }

    /// Install the turn's nested-completion backend where empty (#49).
    /// Anything else downcasts to nothing and is ignored, so a foreign
    /// object can never rewire the capability engine.
    fn set_completion_backend(&self, backend: &Arc<dyn std::any::Any + Send + Sync>) {
        if let Ok(shared) = backend.clone().downcast::<lca_tools::SharedBackend>() {
            self.inner.cap.install_completion_backend(&shared);
        }
    }

    /// Install the session-turn feed (gh #354, ADR-0052). Anything else
    /// downcasts to nothing and is ignored, like the completion backend above:
    /// a foreign object never rewires the capability engine.
    fn set_turn_source(&self, turns: &Arc<dyn std::any::Any + Send + Sync>) {
        if let Ok(shared) = turns.clone().downcast::<lca_tools::SharedTurns>() {
            self.inner.cap.set_turn_source(shared.0.clone());
        }
    }

    /// Install the branch-scoped UI-state source (gh #407 §4.7). Anything else
    /// downcasts to nothing and is ignored, like the turn feed above.
    fn set_ui_state_source(&self, state: &Arc<dyn std::any::Any + Send + Sync>) {
        if let Ok(shared) = state.clone().downcast::<lca_tools::SharedUiState>() {
            self.inner.cap.set_ui_state_source(shared.0.clone());
        }
    }

    /// Install the session-control source (gh #135). Anything else downcasts
    /// to nothing and is ignored, like the two sources above.
    fn set_session_control_source(&self, source: &Arc<dyn std::any::Any + Send + Sync>) {
        if let Ok(shared) = source.clone().downcast::<lca_tools::SharedSessionControl>() {
            self.inner.cap.set_session_control_source(shared.0.clone());
        }
    }

    /// Install the screen/keys source (gh #168). Anything else downcasts to
    /// nothing and is ignored, like the sources above.
    fn set_screen_source(&self, source: &Arc<dyn std::any::Any + Send + Sync>) {
        if let Ok(shared) = source.clone().downcast::<lca_tools::SharedScreen>() {
            self.inner.cap.set_screen_source(shared.0.clone());
        }
    }

    fn turn_started(&self) {
        // Gh #627: the boundary owns **the turn's own** cancellation record and
        // nothing else. A call's scope clears itself when the call ends, so
        // there is no latch here to clear; what a new turn must not inherit is
        // the previous turn's cancel, which is this flag. The capability engine
        // reset stays for native handles, which have no scopes (gh #97).
        self.inner.turn_cancel.store(false, Ordering::SeqCst);
        self.inner.cap.reset_cancellation();
    }

    fn oauth_manual_callback(
        &self,
        params: Vec<(String, String)>,
        origin: Option<&str>,
    ) -> Result<(), DispatchError> {
        self.inner
            .cap
            .oauth_deliver_manual(params, origin)
            .map_err(|err| DispatchError::Failed(err.to_string()))
    }

    fn oauth_last_url(&self) -> Option<String> {
        // Read, never pop: the recorded URL is also what the provider-flow
        // tests assert on, and the host asks once per poll.
        self.inner.cap.oauth_opened().last().cloned()
    }

    fn on_pre_turn(
        &self,
        prompt: &str,
    ) -> lca_ext_abi::DispatchFuture<'static, Result<Option<String>, DispatchError>> {
        let inner = self.inner.clone();
        let name = inner.name.clone();
        let prompt = prompt.to_string();
        Box::pin(async move {
            if !inner.worlds.contains(&"hooks".to_string()) {
                return Ok(None);
            }
            pool_call(inner, move |inner| pre_turn_work(inner, &prompt))
                .await
                .map_err(|err| to_dispatch(err, &name))
        })
    }

    fn on_pre_tool_use<'a>(
        &'a self,
        call: &'a ToolCall,
    ) -> lca_ext_abi::DispatchFuture<'a, Result<HookAction, DispatchError>> {
        Box::pin(async move {
            if !self.worlds().contains(&World::Hooks) {
                return Ok(HookAction::Allow);
            }
            let call = call.clone();
            self.on_blocking_pool(move |inner| pre_tool_work(inner, call))
                .await
                .map_err(|err| to_dispatch(err, self.name()))
        })
    }

    fn on_post_tool_use<'a>(
        &'a self,
        observation: &'a PostToolObservation,
    ) -> lca_ext_abi::DispatchFuture<'a, Result<(), DispatchError>> {
        Box::pin(async move {
            if !self.worlds().contains(&World::Hooks) {
                return Ok(());
            }
            let observation = observation.clone();
            self.on_blocking_pool(move |inner| observe_work(inner, Some(&observation), None, None))
                .await
                .map_err(|err| to_dispatch(err, self.name()))
        })
    }

    fn on_post_turn_end(
        &self,
        status: lca_protocol::TurnStatus,
    ) -> lca_ext_abi::DispatchFuture<'static, Result<(), DispatchError>> {
        let inner = self.inner.clone();
        let name = inner.name.clone();
        Box::pin(async move {
            if !inner.worlds.contains(&"hooks".to_string()) {
                return Ok(());
            }
            pool_call(inner, move |inner| {
                observe_work(inner, None, Some(status), None)
            })
            .await
            .map_err(|err| to_dispatch(err, &name))
        })
    }

    fn on_attention_required<'a>(
        &'a self,
        reason: &'a str,
    ) -> lca_ext_abi::DispatchFuture<'a, Result<(), DispatchError>> {
        Box::pin(async move {
            if !self.worlds().contains(&World::Hooks) {
                return Ok(());
            }
            let reason = reason.to_string();
            self.on_blocking_pool(move |inner| observe_work(inner, None, None, Some(&reason)))
                .await
                .map_err(|err| to_dispatch(err, self.name()))
        })
    }

    fn on_session_close(&self) -> lca_ext_abi::DispatchFuture<'static, Result<(), DispatchError>> {
        let inner = self.inner.clone();
        let name = inner.name.clone();
        Box::pin(async move {
            if !inner.worlds.contains(&"hooks".to_string()) {
                return Ok(());
            }
            pool_call(inner, session_close_work)
                .await
                .map_err(|err| to_dispatch(err, &name))
        })
    }

    // Gh #45's opt-in worlds: an undeclared world answers with the
    // default, so old guests behave exactly like defaulted natives.
    fn on_message_end<'a>(
        &'a self,
        role: &'a str,
        text: &'a str,
    ) -> lca_ext_abi::DispatchFuture<'a, Result<Option<String>, DispatchError>> {
        Box::pin(async move {
            if !self.worlds().contains(&World::HooksMessage) {
                return Ok(None);
            }
            let (role, text) = (role.to_string(), text.to_string());
            self.on_blocking_pool(move |inner| message_end_work(inner, &role, &text))
                .await
                .map_err(|err| to_dispatch(err, self.name()))
        })
    }

    fn on_tool_call<'a>(
        &'a self,
        call: &'a ToolCall,
    ) -> lca_ext_abi::DispatchFuture<'a, Result<lca_protocol::ToolCallPatch, DispatchError>> {
        Box::pin(async move {
            if !self.worlds().contains(&World::HooksToolCall) {
                return Ok(lca_protocol::ToolCallPatch::default());
            }
            let call = call.clone();
            self.on_blocking_pool(move |inner| tool_call_work(inner, call))
                .await
                .map_err(|err| to_dispatch(err, self.name()))
        })
    }

    fn on_tool_result<'a>(
        &'a self,
        call: &'a ToolCall,
        result: &'a lca_protocol::ToolResult,
    ) -> lca_ext_abi::DispatchFuture<'a, Result<lca_protocol::ToolResultPatch, DispatchError>> {
        Box::pin(async move {
            if !self.worlds().contains(&World::HooksToolResult) {
                return Ok(lca_protocol::ToolResultPatch::default());
            }
            let (call, result) = (call.clone(), result.clone());
            self.on_blocking_pool(move |inner| tool_result_work(inner, &call, &result))
                .await
                .map_err(|err| to_dispatch(err, self.name()))
        })
    }

    fn on_stream_event<'a>(
        &'a self,
        provider: &'a str,
        model: &'a str,
        kind: &'a str,
        data: &'a str,
    ) -> lca_ext_abi::DispatchFuture<'a, Result<(), DispatchError>> {
        Box::pin(async move {
            if !self.worlds().contains(&World::HooksStream) {
                return Ok(());
            }
            let (provider, model, kind, data) = (
                provider.to_string(),
                model.to_string(),
                kind.to_string(),
                data.to_string(),
            );
            self.on_blocking_pool(move |inner| {
                stream_event_work(inner, &provider, &model, &kind, &data)
            })
            .await
            .map_err(|err| to_dispatch(err, self.name()))
        })
    }

    fn stream_guard_check<'a>(
        &'a self,
        tail: &'a str,
        window_dropped: bool,
    ) -> lca_ext_abi::DispatchFuture<'a, Result<lca_protocol::StreamGuardVerdict, DispatchError>>
    {
        Box::pin(async move {
            if !self.worlds().contains(&World::HooksStreamGuard) || !self.inner.stream_guard_granted
            {
                return Ok(lca_protocol::StreamGuardVerdict::Continue);
            }
            let tail = tail.to_string();
            self.on_blocking_pool(move |inner| stream_guard_work(inner, &tail, window_dropped))
                .await
                .map_err(|err| to_dispatch(err, self.name()))
        })
    }

    fn on_turn_end(
        &self,
        rounds: u32,
        tool_calls: u32,
        status: lca_protocol::TurnStatus,
    ) -> lca_ext_abi::DispatchFuture<'static, Result<lca_protocol::SettleDecision, DispatchError>>
    {
        let inner = self.inner.clone();
        let name = inner.name.clone();
        Box::pin(async move {
            if !inner.worlds.contains(&"hooks-settle".to_string()) {
                return Ok(lca_protocol::SettleDecision::default());
            }
            pool_call(inner, move |inner| {
                turn_end_work(inner, rounds, tool_calls, status)
            })
            .await
            .map_err(|err| to_dispatch(err, &name))
        })
    }

    fn on_agent_before_settle(
        &self,
        rounds: u32,
        tool_calls: u32,
        status: lca_protocol::TurnStatus,
    ) -> lca_ext_abi::DispatchFuture<'static, Result<lca_protocol::SettleDecision, DispatchError>>
    {
        let inner = self.inner.clone();
        let name = inner.name.clone();
        Box::pin(async move {
            if !inner.worlds.contains(&"hooks-settle".to_string()) {
                return Ok(lca_protocol::SettleDecision::default());
            }
            pool_call(inner, move |inner| {
                before_settle_work(inner, rounds, tool_calls, status)
            })
            .await
            .map_err(|err| to_dispatch(err, &name))
        })
    }

    fn on_session_before_compact<'a>(
        &'a self,
        reason: &'a str,
    ) -> lca_ext_abi::DispatchFuture<'a, Result<lca_protocol::CompactVerdict, DispatchError>> {
        Box::pin(async move {
            if !self.worlds().contains(&World::HooksCompaction) {
                return Ok(lca_protocol::CompactVerdict::Allow);
            }
            let reason = reason.to_string();
            self.on_blocking_pool(move |inner| before_compact_work(inner, &reason))
                .await
                .map_err(|err| to_dispatch(err, self.name()))
        })
    }

    fn on_session_compact_failed<'a>(
        &'a self,
        reason: &'a str,
        error: Option<&'a str>,
    ) -> lca_ext_abi::DispatchFuture<'a, Result<(), DispatchError>> {
        Box::pin(async move {
            if !self.worlds().contains(&World::HooksCompaction) {
                return Ok(());
            }
            let (reason, error) = (reason.to_string(), error.map(str::to_string));
            self.on_blocking_pool(move |inner| {
                compact_failed_work(inner, &reason, error.as_deref())
            })
            .await
            .map_err(|err| to_dispatch(err, self.name()))
        })
    }

    fn on_cache_warming_decision<'a>(
        &'a self,
        provider: &'a str,
        model: &'a str,
    ) -> lca_ext_abi::DispatchFuture<'a, Result<bool, DispatchError>> {
        Box::pin(async move {
            if !self.worlds().contains(&World::HooksCache) {
                return Ok(true);
            }
            let (provider, model) = (provider.to_string(), model.to_string());
            self.on_blocking_pool(move |inner| cache_decision_work(inner, &provider, &model))
                .await
                .map_err(|err| to_dispatch(err, self.name()))
        })
    }

    fn on_project_trust<'a>(
        &'a self,
        cwd: &'a str,
    ) -> lca_ext_abi::DispatchFuture<'a, Result<(lca_protocol::TrustVote, bool), DispatchError>>
    {
        Box::pin(async move {
            if !self.worlds().contains(&World::HooksTrust) {
                return Ok((lca_protocol::TrustVote::Undecided, false));
            }
            let cwd = cwd.to_string();
            self.on_blocking_pool(move |inner| trust_work(inner, &cwd))
                .await
                .map_err(|err| to_dispatch(err, self.name()))
        })
    }
}

/// A region name from the interface layer, resolved to the vocabulary (gh #149).
fn declared_region(inner: &Inner, region: &str) -> Option<lca_protocol::UiRegion> {
    let _ = inner;
    lca_protocol::UiRegion::parse(region)
}

/// The refusal for a region name that is not in the vocabulary. It names the
/// value and the four that exist, because the caller is building a name from
/// something and the fix is at that site.
fn unknown_region(region: &str) -> DispatchError {
    let names = lca_protocol::UiRegion::ALL
        .iter()
        .map(|region| region.as_str())
        .collect::<Vec<_>>()
        .join(", ");
    DispatchError::Failed(format!(
        "`{region}` is not a ui region ({names}); a region name comes from a manifest's \
         capabilities.ui.regions or from the interface's own constants"
    ))
}

impl WasmExtension {
    /// One tool call, with an optional per-call `tools` surface (gh #622).
    fn run_tool<'a>(
        &'a self,
        call: &'a ToolCall,
        view: Option<Arc<dyn lca_ext_abi::ToolsRegistryView>>,
    ) -> lca_ext_abi::DispatchFuture<'a, Result<lca_protocol::ToolResult, DispatchError>> {
        // `worlds()` is the dispatch trait's; name it here so the inherent method
        // reads the same answer the trait does.
        let worlds = lca_ext_abi::ExtensionDispatch::worlds(self);
        self.run_tool_in(call, view, worlds)
    }

    /// The body, with the worlds already read (a second `&self` borrow inside the
    /// future would not be `Send`-safe across the pool hop).
    fn run_tool_in<'a>(
        &'a self,
        call: &'a ToolCall,
        view: Option<Arc<dyn lca_ext_abi::ToolsRegistryView>>,
        worlds: Vec<World>,
    ) -> lca_ext_abi::DispatchFuture<'a, Result<lca_protocol::ToolResult, DispatchError>> {
        Box::pin(async move {
            // Suite tools run through the catalog by name (gh #77);
            // the single-tool world keeps its nameless `run`.
            if worlds.contains(&World::ToolCatalog) {
                let (name, call) = (call.name.clone(), call.clone());
                return self
                    .on_blocking_pool(move |inner| execute_catalog_work(inner, &name, call, view))
                    .await
                    .map_err(|err| to_dispatch(err, self.name()));
            }
            if !worlds.contains(&World::Tool) {
                return Err(DispatchError::MissingWorld {
                    extension: self.name().to_string(),
                    world: "tool",
                });
            }
            let call = call.clone();
            self.on_blocking_pool(move |inner| execute_work(inner, call, view))
                .await
                .map_err(|err| to_dispatch(err, self.name()))
        })
    }
}
