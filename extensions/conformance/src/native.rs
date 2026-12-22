use super::*;
use lca_tools::Capabilities;
use std::sync::{Arc, Mutex};

/// The native twin of the guest's `Cap`: it calls the same
/// [`Capabilities`] engine the WASM host's imports call.
/// The native twin's capability handle: the shared engine, its own
/// injected dialog prompter (gh #124 - the fixture answers both twins
/// through scripted prompters, so the verdicts agree by construction),
/// and the tool registry surface backing nested calls (gh #77).
pub struct NativeCap {
    cap: Arc<Capabilities>,
    dialogs: lca_permissions::SharedDialogs,
    tools_view: Option<Arc<dyn lca_ext_abi::ToolsRegistryView>>,
}

impl Cap for NativeCap {
    fn dialog_confirm(&self, title: &str, message: &str) -> Result<bool, String> {
        use lca_permissions::DialogPrompt;
        Ok(self.dialogs.clone().confirm(title, message))
    }
    /// The native twin of the picker (gh #407 §4.8): the same slot, the same
    /// answer, so a divergence would be the twin's and not the ABI's.
    fn dialog_select(&self, title: &str, options: &[String]) -> Result<Option<String>, String> {
        use lca_permissions::DialogPrompt;
        Ok(self.dialogs.clone().select(title, options))
    }
    /// The native twin of the multi-line editor, same crossing.
    fn dialog_editor(&self, title: &str, prefill: Option<&str>) -> Result<Option<String>, String> {
        use lca_permissions::DialogPrompt;
        Ok(self.dialogs.clone().editor(title, prefill))
    }
    /// The native twin of the single-line field, same crossing.
    fn dialog_input(
        &self,
        label: &str,
        placeholder: Option<&str>,
    ) -> Result<Option<String>, String> {
        use lca_permissions::DialogPrompt;
        Ok(self.dialogs.clone().input(label, placeholder))
    }
    /// The native twin of the questionnaire import (gh #407): the same
    /// `SharedDialogs` slot the WASM host holds, mapped between the protocol's
    /// records and the permissions crate's - the same conversion the host's
    /// import does, so a divergence would be the twin's, not the ABI's.
    fn dialog_questionnaire(
        &self,
        title: &str,
        questions: &[lca_protocol::UiQuestion],
    ) -> Result<Option<Vec<lca_protocol::UiAnswer>>, String> {
        use lca_permissions::DialogPrompt;
        let asked: Vec<lca_permissions::Question> = questions
            .iter()
            .map(|question| lca_permissions::Question {
                header: question.header.clone(),
                prompt: question.prompt.clone(),
                options: question.options.clone(),
                multiple: question.multiple,
            })
            .collect();
        Ok(self
            .dialogs
            .clone()
            .questionnaire(title, &asked)
            .map(|answers| {
                answers
                    .into_iter()
                    .map(|answer| lca_protocol::UiAnswer {
                        header: answer.header,
                        picks: answer
                            .picks
                            .into_iter()
                            .map(|pick| lca_protocol::UiPick {
                                text: pick.text,
                                custom: pick.custom,
                            })
                            .collect(),
                    })
                    .collect()
            }))
    }
    fn tools_execute(&self, parent_call_id: &str, name: &str, args: &str) -> ModeOutcome {
        // The native twin of the `tools` import (gh #77): the grant
        // gates first, exactly like the guest's import.
        if let Err(err) = self.cap.check_tools() {
            return ModeOutcome {
                ok: false,
                text: err.to_string(),
                extras: Default::default(),
            };
        }
        // Without a loaded registry there is nothing to call
        // through, and both twins report the same absence.
        let Some(view) = &self.tools_view else {
            return ModeOutcome {
                ok: false,
                text: "no tool registry is loaded".to_string(),
                extras: Default::default(),
            };
        };
        if view.is_callable(name) {
            // A registry-backed native runs inside a turn in the real
            // path (the turn serves); standalone, the slot is absent
            // and the call fails the same way the guest's would.
            match view.nested_slot() {
                Some(slot) => {
                    let (reply_tx, reply_rx) = std::sync::mpsc::channel();
                    let request = lca_ext_abi::NestedCall {
                        parent_call_id: parent_call_id.to_string(),
                        name: name.to_string(),
                        arguments: args.to_string(),
                        reply: reply_tx,
                    };
                    if slot.send(request).is_err() {
                        return ModeOutcome {
                            ok: false,
                            text: "the turn is gone; the nested call was dropped".to_string(),
                            extras: Default::default(),
                        };
                    }
                    match reply_rx.recv() {
                        Ok(result) => ModeOutcome {
                            ok: result.status == lca_protocol::ToolResultStatus::Ok,
                            text: result.content,
                            extras: Default::default(),
                        },
                        Err(_) => ModeOutcome {
                            ok: false,
                            text: "the turn dropped the nested call".to_string(),
                            extras: Default::default(),
                        },
                    }
                }
                None => ModeOutcome {
                    ok: false,
                    text: "no turn is running to serve the nested call".to_string(),
                    extras: Default::default(),
                },
            }
        } else {
            ModeOutcome {
                ok: false,
                text: format!("tool `{name}` is not callable right now"),
                extras: Default::default(),
            }
        }
    }
    fn fs_read(&self, scope: &str, path: &str) -> Result<Vec<u8>, CapabilityError> {
        self.cap.fs_read(scope, path)
    }
    fn fs_write(&self, scope: &str, path: &str, bytes: &[u8]) -> Result<(), CapabilityError> {
        self.cap.fs_write(scope, path, bytes)
    }
    fn fs_stat(&self, scope: &str, path: &str) -> Result<(bool, u64), CapabilityError> {
        self.cap.fs_stat(scope, path)
    }
    fn fs_list(&self, scope: &str, path: &str) -> Result<Vec<String>, CapabilityError> {
        self.cap.fs_list(scope, path)
    }
    fn resource_list(&self, prefix: &str) -> Result<Vec<(String, u64)>, CapabilityError> {
        self.cap.resource_list(prefix)
    }
    fn resource_read(&self, path: &str) -> Result<Vec<u8>, CapabilityError> {
        self.cap.resource_read(path)
    }
    fn state_read(&self, key: &str) -> Result<Option<Vec<u8>>, CapabilityError> {
        self.cap.state_read(key)
    }
    fn state_write(&self, key: &str, value: &[u8]) -> Result<(), CapabilityError> {
        self.cap.state_write(key, value)
    }
    fn state_delete(&self, key: &str) -> Result<(), CapabilityError> {
        self.cap.state_delete(key)
    }
    fn state_list(&self) -> Result<Vec<(String, u64)>, CapabilityError> {
        self.cap.state_list()
    }
    fn process_spawn(
        &self,
        program: &str,
        args: &[String],
        cwd: &str,
    ) -> Result<u32, CapabilityError> {
        self.cap.process_spawn(program, args, cwd)
    }
    fn process_read_stdout(
        &self,
        handle: u32,
        max: usize,
    ) -> Result<Option<Vec<u8>>, CapabilityError> {
        self.cap.process_read_stdout(handle, max)
    }
    fn process_read_stderr(
        &self,
        handle: u32,
        max: usize,
    ) -> Result<Option<Vec<u8>>, CapabilityError> {
        self.cap.process_read_stderr(handle, max)
    }
    fn process_write_stdin(&self, handle: u32, bytes: &[u8]) -> Result<u64, CapabilityError> {
        self.cap.process_write_stdin(handle, bytes)
    }
    fn process_wait(&self, handle: u32) -> Result<i32, CapabilityError> {
        self.cap.process_wait(handle)
    }
    fn process_kill(&self, handle: u32) -> Result<(), CapabilityError> {
        self.cap.process_kill(handle)
    }
    fn pty_spawn(
        &self,
        program: &str,
        args: &[String],
        cwd: &str,
        rows: u16,
        cols: u16,
    ) -> Result<u32, CapabilityError> {
        self.cap.pty_spawn(program, args, cwd, rows, cols)
    }
    fn pty_read(&self, handle: u32, max: usize) -> Result<Option<Vec<u8>>, CapabilityError> {
        self.cap.pty_read(handle, max)
    }
    fn pty_write(&self, handle: u32, bytes: &[u8]) -> Result<u64, CapabilityError> {
        self.cap.pty_write(handle, bytes)
    }
    fn pty_resize(&self, handle: u32, rows: u16, cols: u16) -> Result<(), CapabilityError> {
        self.cap.pty_resize(handle, rows, cols)
    }
    fn pty_wait(&self, handle: u32) -> Result<i32, CapabilityError> {
        self.cap.pty_wait(handle)
    }
    fn pty_kill(&self, handle: u32) -> Result<(), CapabilityError> {
        self.cap.pty_kill(handle)
    }
    /// Gh #302: a whole GET over the capability engine - the same shape
    /// the WASM half runs over the import, so the two modes' answers
    /// differ only when the host itself does.
    /// Gh #170: a native twin reads the process environment, but the *grant*
    /// is the manifest's declared list - the same set the host forwarded to a
    /// component. Without that gate a compiled-in extension could read a
    /// variable a sandboxed one cannot, which is precisely the native/WASM
    /// divergence #170 exists to close.
    fn env_get(&self, name: &str) -> Option<String> {
        if !crate::declared_env_names().iter().any(|key| key == name) {
            return None;
        }
        std::env::var(name).ok()
    }

    fn net_fetch(&self, url: &str) -> Result<(u16, Vec<u8>), CapabilityError> {
        let handle = self.cap.net_request_asking("GET", url, &[], None)?;
        let outcome = (|| {
            let status = self.cap.net_response_status(handle)?;
            let mut body = Vec::new();
            while let Some(chunk) = self.cap.net_read_body(handle, 64 * 1024)? {
                if chunk.is_empty() {
                    break;
                }
                body.extend_from_slice(&chunk);
                if body.len() >= 1024 * 1024 {
                    break;
                }
            }
            Ok((status, body))
        })();
        let _ = self.cap.net_close_response(handle);
        outcome
    }
}

impl crate::IdentityCap for NativeCap {
    fn credentials_set(&self, key: &str, value: &str) -> Result<(), CapabilityError> {
        self.cap.credentials_set(key, value)
    }
    fn credentials_get(&self, key: &str) -> Result<Option<String>, CapabilityError> {
        self.cap.credentials_get(key)
    }
    fn credentials_delete(&self, key: &str) -> Result<(), CapabilityError> {
        self.cap.credentials_delete(key)
    }
    fn oauth_begin(
        &self,
        redirect_path: &str,
        state: &str,
    ) -> Result<(String, u32), CapabilityError> {
        self.cap.oauth_begin(redirect_path, state)
    }
    fn oauth_open(&self, url: &str) -> Result<(), CapabilityError> {
        self.cap.oauth_open(url)
    }
    fn oauth_await(&self, handle: u32) -> Result<Vec<(String, String)>, CapabilityError> {
        self.cap.oauth_await(handle)
    }
    fn oauth_end(&self, handle: u32) -> Result<(), CapabilityError> {
        self.cap.oauth_end(handle)
    }
    fn resource_read(&self, path: &str) -> Result<Vec<u8>, CapabilityError> {
        self.cap.resource_read(path)
    }
    fn net_response_headers(&self, handle: u32) -> Result<Vec<(String, String)>, CapabilityError> {
        self.cap.net_response_headers(handle)
    }

    // Gh #302: the same whole-GET shape the WASM half runs over the
    // import, here over the capability engine - so the two modes'
    // answers differ only when the host itself does.
    fn net_fetch(&self, url: &str) -> Result<(u16, Vec<u8>), CapabilityError> {
        let handle = self.cap.net_request_asking("GET", url, &[], None)?;
        let outcome = (|| {
            let status = self.cap.net_response_status(handle)?;
            let mut body = Vec::new();
            while let Some(chunk) = self.cap.net_read_body(handle, 64 * 1024)? {
                if chunk.is_empty() {
                    break;
                }
                body.extend_from_slice(&chunk);
                if body.len() >= 1024 * 1024 {
                    break;
                }
            }
            Ok((status, body))
        })();
        let _ = self.cap.net_close_response(handle);
        outcome
    }
}

/// The native-linked conformance extension: same schema, same shared
/// dispatch, same capability engine (FR-EXT-6).
pub struct NativeConformance {
    cap: Arc<Capabilities>,
    dialogs: lca_permissions::SharedDialogs,
    tools_view: Mutex<Option<Arc<dyn lca_ext_abi::ToolsRegistryView>>>,
}

impl NativeConformance {
    /// Wrap the extension's capability engine.
    pub fn new(cap: Arc<Capabilities>) -> NativeConformance {
        NativeConformance {
            cap,
            dialogs: lca_permissions::SharedDialogs::default(),
            tools_view: Mutex::new(None),
        }
    }

    /// Inject the dialog prompter the twin asks through (gh #124).
    pub fn with_dialogs(mut self, dialogs: lca_permissions::SharedDialogs) -> NativeConformance {
        self.dialogs = dialogs;
        self
    }

    /// The tool schema (identical to the guest's).
    #[allow(clippy::expect_used)] // the fixture's own scripted schema string is JSON by construction.
    pub fn schema(&self) -> lca_protocol::ToolSpec {
        let (name, description, parameters) = schema_json();
        lca_protocol::ToolSpec {
            name,
            description,
            parameters: serde_json::from_str(&parameters).expect("schema is json"),
            output_schema: Some(crate::output_schema_value()),
            exposure: lca_protocol::ToolExposure::Direct,
            namespace: None,
            annotations: None,
            extras: crate::schema_extras(),
        }
    }

    /// Execute one call through the shared dispatch. Guest-only modes
    /// report unknown here; the conformance diff never uses them.
    pub fn execute(&self, call: &ToolCall) -> ToolResult {
        let (mode, args) = mode_and_args(&call.arguments);
        let outcome = run_shared(
            &NativeCap {
                cap: self.cap.clone(),
                dialogs: self.dialogs.clone(),
                tools_view: self
                    .tools_view
                    .lock()
                    .unwrap_or_else(|poison| poison.into_inner())
                    .clone(),
            },
            &call.call_id,
            call.parent_call_id.as_deref(),
            &mode,
            &args,
        );
        let mut result = outcome_to_result(&call.call_id, outcome);
        // Gh #353: the native twin holds itself to the same rule the WASM
        // crossings get from the host - through the host's own helper, so the
        // refusal copy is one sentence in one place and the conformance diff
        // compares two answers rather than two implementations.
        let spec = self.schema();
        lca_ext_host::check_structured_result(&spec, &spec.name, &mut result);
        result
    }
}

impl lca_ext_abi::ExtensionDispatch for NativeConformance {
    fn name(&self) -> &str {
        "conformance"
    }

    fn delivery(&self) -> lca_ext_abi::DeliveryMode {
        lca_ext_abi::DeliveryMode::Native
    }

    fn worlds(&self) -> Vec<lca_ext_abi::World> {
        vec![
            lca_ext_abi::World::Tool,
            lca_ext_abi::World::ToolCatalog,
            lca_ext_abi::World::Command,
            lca_ext_abi::World::Hooks,
            lca_ext_abi::World::HooksMessage,
            lca_ext_abi::World::HooksToolCall,
            lca_ext_abi::World::HooksToolResult,
            lca_ext_abi::World::HooksStream,
            lca_ext_abi::World::HooksStreamGuard,
            lca_ext_abi::World::HooksSettle,
            lca_ext_abi::World::HooksCompaction,
            lca_ext_abi::World::HooksCache,
            lca_ext_abi::World::HooksTrust,
            lca_ext_abi::World::Provider,
            lca_ext_abi::World::Compaction,
            lca_ext_abi::World::ContextTransform,
            lca_ext_abi::World::Ui,
            lca_ext_abi::World::ToolRenderer,
            lca_ext_abi::World::ServeHttp,
            lca_ext_abi::World::EditorComponent,
            lca_ext_abi::World::AutocompleteTrigger,
        ]
    }

    /// The native twin's `serve-http` mount (gh #363, ADR-0049): the same
    /// shared script the WASM guest runs, so the two delivery modes agree by
    /// construction rather than by two implementations that happen to match.
    ///
    /// This is what makes the conformance comparison meaningful: the *host*
    /// owns the listener in both modes, so what differs between them is only
    /// how a request reaches the handler.
    fn stream_guard_check<'a>(
        &'a self,
        tail: &'a str,
        _window_dropped: bool,
    ) -> lca_ext_abi::DispatchFuture<
        'a,
        Result<lca_protocol::StreamGuardVerdict, lca_protocol::DispatchError>,
    > {
        Box::pin(std::future::ready(Ok(crate::stream_guard_verdict(tail))))
    }

    fn serve_http_mount(
        &self,
        session: &str,
    ) -> Option<Arc<dyn lca_protocol::http::ServeHttpNamespace>> {
        Some(Arc::new(NativeServeHttpMount {
            session: session.to_string(),
        }))
    }

    fn tool_card_tools(&self) -> Vec<String> {
        vec!["conformance".to_string()]
    }

    fn render_tool_card(
        &self,
        card: &lca_protocol::ToolCard,
    ) -> Result<Result<lca_protocol::WidgetTree, String>, lca_protocol::DispatchError> {
        if crate::tool_card_should_trap(card) {
            // Guest-only by design: a native panic would take the host process
            // with it (the same split the tool world's `trap` mode uses).
            return Ok(Err("the conformance trap probe is guest-only".to_string()));
        }
        let answer = crate::tool_card_script(card).and_then(|nodes| {
            let tree = lca_protocol::WidgetTree { nodes };
            match tree.validate() {
                Ok(()) => Ok(tree),
                Err(problem) => Err(format!("invalid row: {problem}")),
            }
        });
        Ok(answer)
    }

    fn autocomplete_triggers(&self) -> Result<Vec<String>, lca_protocol::DispatchError> {
        Ok(crate::autocomplete_trigger_prefixes())
    }

    fn autocomplete_query(
        &self,
        prefix: &str,
        token: &str,
    ) -> Result<Result<Vec<lca_protocol::AutocompleteRow>, String>, lca_protocol::DispatchError>
    {
        // Mirror the host crossing's cap verdict byte for byte, so both
        // delivery modes refuse an oversized answer with the same row text.
        Ok(
            match crate::autocomplete_trigger_shared::query(prefix, token) {
                Ok(rows) if rows.len() > lca_protocol::MAX_TRIGGER_ROWS => Err(format!(
                    "the query returned {} rows; the host cap is {}",
                    rows.len(),
                    lca_protocol::MAX_TRIGGER_ROWS
                )),
                other => other,
            },
        )
    }

    fn has_editor_component(&self) -> bool {
        true
    }

    fn render_editor(
        &self,
        composer: &lca_protocol::Composer,
    ) -> Result<Result<lca_protocol::WidgetTree, String>, lca_protocol::DispatchError> {
        if crate::editor_component_should_trap(composer) {
            // Guest-only by design: a native panic would take the host process
            // with it (the same split the tool-card trap probe uses).
            return Ok(Err(
                "the conformance editor trap probe is guest-only".to_string()
            ));
        }
        let answer = crate::editor_component_script(composer).and_then(|nodes| {
            let tree = lca_protocol::WidgetTree { nodes };
            match tree.validate() {
                Ok(()) => Ok(tree),
                Err(problem) => Err(format!("invalid row: {problem}")),
            }
        });
        Ok(answer)
    }

    fn ui_regions(&self) -> Vec<String> {
        vec![
            "status-line".to_string(),
            "footer".to_string(),
            "panel".to_string(),
            "modal".to_string(),
        ]
    }

    fn render(
        &self,
        region: &str,
    ) -> Result<Option<lca_protocol::WidgetTree>, lca_protocol::DispatchError> {
        Ok(crate::ui_script(region).map(|nodes| lca_protocol::WidgetTree { nodes }))
    }

    fn on_ui_event(
        &self,
        region: &str,
        input: &lca_protocol::UiInput,
    ) -> Result<lca_protocol::UiEffect, lca_protocol::DispatchError> {
        Ok(crate::ui_event_script(region, input))
    }

    fn compact(
        &self,
        records: &[lca_protocol::Record],
    ) -> lca_ext_abi::DispatchFuture<'static, Result<String, lca_protocol::DispatchError>> {
        let excerpts = compact_excerpts(records);
        let cap = self.cap.clone();
        Box::pin(async move {
            tokio::task::spawn_blocking(move || {
                let ask = || -> Result<String, String> {
                    let messages = vec![lca_protocol::ChatMessage::text(
                        lca_protocol::MessageRole::User,
                        "conformance completion request",
                    )];
                    cap.complete(messages)
                        .map(|(text, _usage)| text)
                        .map_err(|err| err.to_string())
                };
                compact_script(&excerpts, Some(&ask as &dyn Fn() -> Result<String, String>))
                    .map_err(|reason| {
                        // Mirror the host's wrapping byte for byte so
                        // the refusal reads identically in both modes
                        // (NFR-25): to_dispatch prefixes the extension
                        // and the invalid-arguments class, the host's
                        // compact work prefixes the refusal.
                        lca_protocol::DispatchError::Failed(format!(
                            "{}: invalid arguments: compaction refused: {reason}",
                            "conformance"
                        ))
                    })
            })
            .await
            .map_err(|_| lca_protocol::DispatchError::Failed("conformance panicked".into()))
            .and_then(std::convert::identity)
        })
    }

    fn transform_messages(
        &self,
        messages: Vec<lca_protocol::ChatMessage>,
    ) -> lca_ext_abi::DispatchFuture<
        'static,
        Result<Result<Vec<lca_protocol::ChatMessage>, String>, lca_protocol::DispatchError>,
    > {
        Box::pin(std::future::ready(Ok(transform_script(messages))))
    }

    fn provider_models(
        &self,
        settings: &[(String, String)],
    ) -> Result<Vec<lca_protocol::ModelInfo>, lca_protocol::DispatchError> {
        Ok(crate::provider_models(settings))
    }

    fn stream_completion<'a>(
        &'a self,
        request: lca_protocol::CompletionRequest,
        sink: &'a dyn lca_protocol::EventSink,
    ) -> lca_ext_abi::DispatchFuture<'a, Result<(), lca_protocol::DispatchError>> {
        // The script is deterministic, so both modes push the same
        // events in the same order before completing (NFR-25).
        for event in crate::scripted_events_for(&request) {
            sink.push(event);
        }
        Box::pin(std::future::ready(Ok(())))
    }

    fn identity_login(
        &self,
    ) -> lca_ext_abi::DispatchFuture<
        'static,
        Result<lca_protocol::IdentityOutcome, lca_protocol::DispatchError>,
    > {
        let cap = self.cap.clone();
        // Lazy: the oauth flow blocks in `oauth_await`, so the caller
        // must be able to run this future off the test thread.
        Box::pin(async move {
            Ok(crate::scripted_login(&NativeCap {
                cap,
                dialogs: lca_permissions::SharedDialogs::default(),
                tools_view: None,
            }))
        })
    }

    fn identity_logout(
        &self,
    ) -> lca_ext_abi::DispatchFuture<
        'static,
        Result<lca_protocol::IdentityOutcome, lca_protocol::DispatchError>,
    > {
        Box::pin(std::future::ready(Ok(crate::scripted_logout())))
    }

    fn identity_usage(
        &self,
    ) -> lca_ext_abi::DispatchFuture<
        'static,
        Result<
            Result<lca_protocol::Usage, lca_protocol::IdentityOutcome>,
            lca_protocol::DispatchError,
        >,
    > {
        // Gh #314: the same probe the guest runs, through the native
        // capability engine, so the two reports can be compared.
        // The engine-backed identity view, so the probe runs the native
        // path's own capability calls.
        let probe = crate::probe_capability_report(&NativeCap {
            cap: self.cap.clone(),
            dialogs: self.dialogs.clone(),
            tools_view: self.tools_view.lock().ok().and_then(|slot| slot.clone()),
        });
        Box::pin(std::future::ready(Ok(Ok(
            crate::scripted_usage_report_with(probe),
        ))))
    }

    fn login_options(
        &self,
    ) -> lca_ext_abi::DispatchFuture<
        'static,
        Result<Vec<lca_protocol::LoginOption>, lca_protocol::DispatchError>,
    > {
        Box::pin(std::future::ready(Ok(crate::scripted_login_options())))
    }

    fn login_submit(
        &self,
        answer: lca_protocol::LoginAnswer,
    ) -> lca_ext_abi::DispatchFuture<
        'static,
        Result<Vec<(String, String)>, lca_protocol::DispatchError>,
    > {
        Box::pin(std::future::ready(
            crate::scripted_login_submit(&answer).map_err(lca_protocol::DispatchError::Failed),
        ))
    }

    fn interrupt(&self) {
        // A native call shares the caller's thread, so there is no epoch
        // to bump: flag the capability engine directly, and a blocked
        // host wait (the oauth callback) polls its way out (FR-CONC-1,
        // NFR-21). This is the pattern a native extension with a
        // blocking host wait must follow - together with `turn_started`
        // below, which clears the flag again.
        self.cap.cancel();
    }

    fn turn_started(&self) {
        // The other half of `interrupt` (FR-CONC-1's turn boundary): clear
        // the flag the previous turn's cancel left behind. The WASM host
        // does the same in its own `turn_started`; the native/WASM diff in
        // the conformance run depends on the two behaving alike.
        self.cap.reset_cancellation();
    }

    fn set_tools_view(&self, view: Arc<dyn lca_ext_abi::ToolsRegistryView>) {
        *self
            .tools_view
            .lock()
            .unwrap_or_else(|poison| poison.into_inner()) = Some(view);
    }

    fn tool_specs(&self) -> Result<Vec<lca_protocol::ToolSpec>, lca_protocol::DispatchError> {
        // The suite serves every tool through the catalog (gh #77);
        // the twin matches the guest exactly.
        Ok(crate::catalog_specs())
    }

    fn execute_tool<'a>(
        &'a self,
        call: &'a ToolCall,
    ) -> lca_ext_abi::DispatchFuture<
        'a,
        Result<lca_protocol::ToolResult, lca_protocol::DispatchError>,
    > {
        let result = self.execute(call);
        Box::pin(std::future::ready(Ok(result)))
    }

    fn command_specs(&self) -> Result<Vec<lca_protocol::CommandSpec>, lca_protocol::DispatchError> {
        Ok(vec![command_leaf()])
    }

    fn invoke_command(
        &self,
        _name: &str,
        argument: &str,
    ) -> Result<Vec<lca_protocol::CommandEffect>, lca_protocol::DispatchError> {
        // Gh #354: the feed through the engine, exactly as the guest reaches it
        // through the import - so the cross-mode row compares the two channels
        // rather than one channel against itself.
        let turns: Vec<(String, String)> = self
            .cap
            .recent_turns(u32::MAX)
            .into_iter()
            .map(|message| (message.role.as_str().to_string(), message.text))
            .collect();
        Ok(invoke_command(argument, &turns))
    }

    fn invoke_command_argv(
        &self,
        _name: &str,
        _argument: &str,
        args: &[String],
    ) -> Result<Vec<lca_protocol::CommandEffect>, lca_protocol::DispatchError> {
        Ok(invoke_command_argv(args))
    }

    /// Install the session-turn feed (gh #354), the same type-free carrier the
    /// WASM host downcasts.
    fn set_turn_source(&self, turns: &Arc<dyn std::any::Any + Send + Sync>) {
        if let Ok(shared) = turns.clone().downcast::<lca_tools::SharedTurns>() {
            self.cap.set_turn_source(shared.0.clone());
        }
    }

    fn on_pre_tool_use<'a>(
        &'a self,
        call: &'a ToolCall,
    ) -> lca_ext_abi::DispatchFuture<
        'a,
        Result<lca_protocol::HookAction, lca_protocol::DispatchError>,
    > {
        let action = pre_tool_action(&call.name);
        Box::pin(std::future::ready(Ok(action)))
    }

    fn on_post_tool_use<'a>(
        &'a self,
        _observation: &'a lca_protocol::PostToolObservation,
    ) -> lca_ext_abi::DispatchFuture<'a, Result<(), lca_protocol::DispatchError>> {
        Box::pin(std::future::ready(Ok(())))
    }

    fn on_post_turn_end(
        &self,
        _status: lca_protocol::TurnStatus,
    ) -> lca_ext_abi::DispatchFuture<'static, Result<(), lca_protocol::DispatchError>> {
        Box::pin(std::future::ready(Ok(())))
    }

    // Gh #45's twins: marker-gated behavior, inert by default, so
    // ordinary turns never notice them. The guest mirrors every
    // branch; the cross-mode tests drive the markers directly.
    fn on_message_end<'a>(
        &'a self,
        _role: &'a str,
        text: &'a str,
    ) -> lca_ext_abi::DispatchFuture<'a, Result<Option<String>, lca_protocol::DispatchError>> {
        let replacement = crate::redact_text(text);
        Box::pin(std::future::ready(Ok(replacement)))
    }

    fn on_tool_call<'a>(
        &'a self,
        call: &'a ToolCall,
    ) -> lca_ext_abi::DispatchFuture<
        'a,
        Result<lca_protocol::ToolCallPatch, lca_protocol::DispatchError>,
    > {
        let patch = crate::mutate_args(&call.arguments);
        Box::pin(std::future::ready(Ok(patch)))
    }

    fn on_tool_result<'a>(
        &'a self,
        call: &'a ToolCall,
        result: &'a lca_protocol::ToolResult,
    ) -> lca_ext_abi::DispatchFuture<
        'a,
        Result<lca_protocol::ToolResultPatch, lca_protocol::DispatchError>,
    > {
        // Gh #149: the status echo, identical to the guest's - the native twin
        // answers with the case it received, which is the only way the
        // `ToolResultStatus -> ToolStatus` mapping is observable rather than
        // merely compiled.
        if call.name == crate::STATUS_ECHO_TOOL {
            let patch = lca_protocol::ToolResultPatch {
                content: Some(format!("status-echo: {}", result.status.as_str())),
                is_error: None,
            };
            return Box::pin(std::future::ready(Ok(patch)));
        }
        let patch = lca_protocol::ToolResultPatch {
            content: crate::redact_text(&result.content),
            is_error: None,
        };
        Box::pin(std::future::ready(Ok(patch)))
    }

    fn on_turn_end(
        &self,
        rounds: u32,
        _tool_calls: u32,
        status: lca_protocol::TurnStatus,
    ) -> lca_ext_abi::DispatchFuture<
        'static,
        Result<lca_protocol::SettleDecision, lca_protocol::DispatchError>,
    > {
        // Gh #149: the settle echo, identical to the guest's - the same marker,
        // the same sentence, so the cross-mode row compares two answers rather
        // than one side against a default.
        let decision = if rounds == crate::TURN_STATUS_ECHO_ROUNDS {
            lca_protocol::SettleDecision {
                append: Some(format!("settle-echo: {}", status.as_str())),
                continue_once: false,
            }
        } else {
            lca_protocol::SettleDecision::default()
        };
        Box::pin(std::future::ready(Ok(decision)))
    }

    fn on_session_before_compact<'a>(
        &'a self,
        _reason: &'a str,
    ) -> lca_ext_abi::DispatchFuture<
        'a,
        Result<lca_protocol::CompactVerdict, lca_protocol::DispatchError>,
    > {
        Box::pin(std::future::ready(Ok(lca_protocol::CompactVerdict::Allow)))
    }

    fn on_cache_warming_decision<'a>(
        &'a self,
        _provider: &'a str,
        model: &'a str,
    ) -> lca_ext_abi::DispatchFuture<'a, Result<bool, lca_protocol::DispatchError>> {
        // Marker-gated vote: models carrying `no-warm` decline.
        Box::pin(std::future::ready(Ok(!model.contains("no-warm"))))
    }

    fn on_project_trust<'a>(
        &'a self,
        cwd: &'a str,
    ) -> lca_ext_abi::DispatchFuture<
        'a,
        Result<(lca_protocol::TrustVote, bool), lca_protocol::DispatchError>,
    > {
        // Marker-gated vote: fixture paths decide, everything else
        // falls through to the operator.
        let vote = if cwd.contains("trust-yes") {
            (lca_protocol::TrustVote::Yes, true)
        } else if cwd.contains("trust-no") {
            (lca_protocol::TrustVote::No, false)
        } else {
            (lca_protocol::TrustVote::Undecided, false)
        };
        Box::pin(std::future::ready(Ok(vote)))
    }

    fn on_attention_required<'a>(
        &'a self,
        _reason: &'a str,
    ) -> lca_ext_abi::DispatchFuture<'a, Result<(), lca_protocol::DispatchError>> {
        Box::pin(std::future::ready(Ok(())))
    }

    fn on_session_close(
        &self,
    ) -> lca_ext_abi::DispatchFuture<'static, Result<(), lca_protocol::DispatchError>> {
        Box::pin(std::future::ready(Ok(())))
    }
}

/// The native twin's `serve-http` namespace (gh #363): the same script the WASM
/// guest runs, reached through the host's listener instead of a component call.
///
/// The delivery modes differ in exactly one way — a WIT record crossing into a
/// guest versus a plain struct — which is what the comparison is meant to
/// isolate. If both modes answer differently, the difference is a marshalling
/// or host-wiring defect, never a difference in the script.
pub struct NativeServeHttpMount {
    session: String,
}

impl lca_protocol::http::ServeHttpNamespace for NativeServeHttpMount {
    fn extension(&self) -> &str {
        "conformance"
    }

    fn session(&self) -> &str {
        &self.session
    }

    fn answer(
        &self,
        base_url: &str,
        request: lca_protocol::http::HttpRequest,
    ) -> Result<lca_protocol::http::HttpResponse, lca_protocol::CapabilityError> {
        let outcome = crate::serve_http_answer(
            base_url,
            &crate::ServeHttpProbe {
                method: request.method,
                path: request.path,
                query: request.query,
                headers: request.headers,
                body: request.body,
            },
        );
        match outcome {
            crate::ServeHttpOutcome::Answer {
                status,
                headers,
                body,
            } => Ok(lca_protocol::http::HttpResponse {
                status,
                headers,
                body,
            }),
            crate::ServeHttpOutcome::NotGranted(reason) => {
                Err(lca_protocol::CapabilityError::NotGranted(reason))
            }
            crate::ServeHttpOutcome::Failed(reason) => {
                Err(lca_protocol::CapabilityError::Permission(reason))
            }
        }
    }

    fn record_refusal(&self, _parameter: &str, _reason: &str) {}
}
