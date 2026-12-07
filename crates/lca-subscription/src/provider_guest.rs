//! The one WASM provider guest (gh #633 slice 3): the component shell every
//! provider extension's `wasm_mode.rs` is now a **declaration** of.
//!
//! ## What it owns, and why it is one copy
//!
//! Before this macro each provider carried its own `wasm_mode.rs` - seven near-copies
//! of the same adapter - and the copies had already drifted: `meta` dropped
//! `ChatMessage.extras` (so a WASM turn could not see ADR-0038's steering marker),
//! seven of eight `GuestCap`s omitted `net_response_headers` (so a rate limit's
//! `retry-after` never reached the kit), the guests hardcoded `retryable: false` on a
//! mid-stream failure, and a failed open came back as `Err(String)`, losing the class
//! and retryability the host's retry rule reads. One adapter is how those stop being
//! seven separate questions.
//!
//! The macro owns everything that is *the same for every provider*:
//!
//! * the `wit_bindgen` binding for the `provider` world, and the `GuestCap` /
//!   `OauthCap` views over the host imports - **including `net_response_headers`**
//!   and `resource_read`, the two the trait's defaults silently emptied;
//! * the WIT-to-protocol request conversion, with `extras` copied on messages,
//!   tools, the request and model rows (the reserved-map contract, gh #316/#566);
//! * the `completion-stream` resource, including gh #566's seeded failure (a failed
//!   open crosses as the stream's own typed error, so `retryable` survives);
//! * the event mapping table and the identity/login/model shells.
//!
//! A provider supplies only its **declaration**: the driver type it speaks, the
//! function that opens one (the *same* function its native delivery calls), and the
//! identity functions it already had. There is deliberately no per-provider control
//! flow in here that another provider lacks - `tests/regressions/633-one-adapter.rs`
//! is the row that keeps it that way.
//!
//! Usage (every parameter is a path or a closure; the closures take `&dyn
//! ProviderCap` so the extension's own functions stay usable from both modes):
//!
//! ```ignore
//! lca_subscription::wasm_provider_guest! {
//!     struct MetaWasm,
//!     driver: lca_subscription::ChatDriver<'static>,
//!     open: |cap: &'static dyn ProviderCap, request: &CompletionRequest| {
//!         crate::open_stream(cap, request)
//!     },
//!     models: |cap: &dyn ProviderCap| crate::list_models(cap),
//!     login: |cap: &dyn ProviderCap, oauth: &dyn OauthCap| crate::run_login(cap, oauth),
//!     logout: |cap: &dyn ProviderCap| crate::run_logout(cap),
//!     usage: |cap: &dyn ProviderCap| crate::run_usage(cap),
//!     options: |_cap: &dyn ProviderCap| Vec::new(),
//!     submit: |_cap: &dyn ProviderCap, _oauth: &dyn OauthCap, _answer: &LoginAnswer| {
//!         Ok(Vec::new())
//!     },
//! }
//! ```

/// Expand the provider guest from a provider's declaration.
///
/// See the module docs for what the macro owns and the example for its shape.
#[macro_export]
macro_rules! wasm_provider_guest {
    (
        struct $wasm:ident,
        driver: $driver:ty,
        open: $open:expr,
        models: $models:expr,
        login: $login:expr,
        logout: $logout:expr,
        usage: $usage:expr,
        options: $options:expr,
        submit: $submit:expr $(,)?
    ) => {
        wit_bindgen::generate!({
            path: "../../wit",
            world: "provider",
            export_macro_name: "export_provider",
            with: {
                "lca:host/log@0.7.0": generate,
                "lca:host/net@0.7.0": generate,
                "lca:host/oauth@0.7.0": generate,
                "lca:host/credentials@0.7.0": generate,
                "lca:host/resources@0.7.0": generate,
                "lca:host/state@0.7.0": generate,
            },
        });

        use core::cell::RefCell;

        use exports::lca::ext::provider_completion::{
            CompletionStream, Guest as CompletionGuest, GuestCompletionStream,
            StreamEvent as WasmEvent,
        };
        use exports::lca::ext::provider_identity::{
            Guest as IdentityGuest, IdentityOutcome as WasmOutcome, TokenUsage,
        };
        use exports::lca::ext::provider_login::{
            Guest as LoginGuest, LoginAnswer as WasmLoginAnswer,
            LoginOption as WasmLoginOption, LoginResult as WasmLoginResult,
        };
        use exports::lca::ext::provider_models::{Guest as ModelsGuest, ModelInfo as WasmModel};
        use lca::ext::types::{ExtraPair, Usage as WasmUsage};
        use lca::host::{credentials, log, net, oauth, resources};
        use lca_protocol::{OauthCap, ProviderCap};

        fn map_net(err: net::Error) -> lca_protocol::CapabilityError {
            use lca_protocol::CapabilityError as E;
            match err {
                net::Error::Permission(d) => E::Permission(d),
                net::Error::NotGranted(d) => E::NotGranted(d),
                net::Error::Dns(d) => E::Io(d),
                net::Error::Tls(d) => E::Io(d),
                net::Error::Io(d) => E::Io(d),
                net::Error::Invalid(d) => E::Invalid(d),
            }
        }

        /// The resource import's error, mapped the same way its
        /// siblings map theirs (gh #314): `permission` and `not-found`
        /// keep their meaning because callers act differently on them -
        /// a refused path is a bug, a missing one may be an optional
        /// resource.
        fn map_resources(err: resources::Error) -> lca_protocol::CapabilityError {
            use lca_protocol::CapabilityError as E;
            match err {
                resources::Error::Permission(d) => E::Permission(d),
                resources::Error::NotFound(d) => E::NotFound(d),
                resources::Error::Invalid(d) => E::Invalid(d),
            }
        }

        fn map_oauth(err: oauth::Error) -> lca_protocol::CapabilityError {
            use lca_protocol::CapabilityError as E;
            match err {
                oauth::Error::Permission(d) => E::Permission(d),
                oauth::Error::NotGranted(d) => E::NotGranted(d),
                oauth::Error::Timeout(d) => E::Timeout(d),
                oauth::Error::Io(d) => E::Io(d),
                oauth::Error::Invalid(d) => E::Invalid(d),
            }
        }

        /// One diagnostics line through the always-granted `log` import (gh #295:
        /// a partial catalog read must be observable). Every provider used to
        /// carry this three-line wrapper in its own `wasm_mode.rs`; it is part of
        /// the shell, so it lives here.
        pub(crate) fn log_warn(message: &str) {
            log::warn(message);
        }

        /// The guest's capability view: host imports only.
        struct GuestCap;

        /// A `'static` view so the streaming driver can borrow the
        /// capability view for as long as its resource lives (a unit
        /// struct: free).
        static GUEST_CAP: GuestCap = GuestCap;

        impl ProviderCap for GuestCap {
            fn net_request(
                &self,
                method: &str,
                url: &str,
                headers: &[(&str, &str)],
                body: Option<&[u8]>,
            ) -> Result<u32, lca_protocol::CapabilityError> {
                net::request(
                    method,
                    url,
                    &headers
                        .iter()
                        .map(|(key, value)| (key.to_string(), value.to_string()))
                        .collect::<Vec<_>>(),
                    body,
                )
                .map_err(map_net)
            }

            fn net_response_status(
                &self,
                handle: u32,
            ) -> Result<u16, lca_protocol::CapabilityError> {
                net::response_status(handle).map_err(map_net)
            }

            fn net_read_body(
                &self,
                handle: u32,
                max: usize,
            ) -> Result<Option<Vec<u8>>, lca_protocol::CapabilityError> {
                net::read_body(handle, max as u64).map_err(map_net)
            }

            // Gh #314: the trait's default returns an empty list, which
            // compiled fine and silently cost the WASM path every header
            // the native path sees - `retry-after` above all, so a rate
            // limit was invisible and the kit could not back off on the
            // server's own clock the way native does.
            fn net_response_headers(
                &self,
                handle: u32,
            ) -> Result<Vec<(String, String)>, lca_protocol::CapabilityError> {
                net::response_headers(handle).map_err(map_net)
            }

            fn net_close_response(
                &self,
                handle: u32,
            ) -> Result<(), lca_protocol::CapabilityError> {
                net::close_response(handle).map_err(map_net)
            }

            fn credentials_get(&self, key: &str) -> Option<String> {
                credentials::get(key)
            }

            fn credentials_set(
                &self,
                key: &str,
                value: &str,
            ) -> Result<(), lca_protocol::CapabilityError> {
                credentials::set(key, value).map_err(|err| match err {
                    credentials::Error::Permission(d) => lca_protocol::CapabilityError::Permission(d),
                    credentials::Error::NotGranted(d) => {
                        lca_protocol::CapabilityError::NotGranted(d)
                    }
                    credentials::Error::Io(d) => lca_protocol::CapabilityError::Io(d),
                    credentials::Error::Invalid(d) => lca_protocol::CapabilityError::Invalid(d),
                })
            }

            fn credentials_delete(
                &self,
                key: &str,
            ) -> Result<(), lca_protocol::CapabilityError> {
                credentials::delete(key).map_err(|err| match err {
                    credentials::Error::Permission(d) => lca_protocol::CapabilityError::Permission(d),
                    credentials::Error::NotGranted(d) => {
                        lca_protocol::CapabilityError::NotGranted(d)
                    }
                    credentials::Error::Io(d) => lca_protocol::CapabilityError::Io(d),
                    credentials::Error::Invalid(d) => lca_protocol::CapabilityError::Invalid(d),
                })
            }

            // Gh #314: the trait's default reports `NotFound` for every
            // path, so a WASM provider could not read its own `resources/`
            // bag - presets, curated model lists, any data-only package
            // content. The import was already bound in this world; only
            // the delegation was missing.
            fn resource_read(
                &self,
                path: &str,
            ) -> Result<Vec<u8>, lca_protocol::CapabilityError> {
                resources::read(path).map_err(map_resources)
            }
        }

        impl OauthCap for GuestCap {
            fn oauth_begin(
                &self,
                redirect_path: &str,
                state: &str,
            ) -> Result<(String, u32), lca_protocol::CapabilityError> {
                oauth::begin(redirect_path, state).map_err(map_oauth)
            }

            fn oauth_open(&self, url: &str) -> Result<(), lca_protocol::CapabilityError> {
                oauth::open(url).map_err(map_oauth)
            }

            fn oauth_await(
                &self,
                handle: u32,
            ) -> Result<Vec<(String, String)>, lca_protocol::CapabilityError> {
                oauth::await_callback(handle).map_err(map_oauth)
            }

            fn oauth_end(&self, handle: u32) -> Result<(), lca_protocol::CapabilityError> {
                oauth::end_flow(handle).map_err(map_oauth)
            }
        }

        fn to_wit_usage(usage: &lca_protocol::Usage) -> WasmUsage {
            WasmUsage {
                input: usage.input,
                output: usage.output,
                cache_read: usage.cache_read,
                cache_write: usage.cache_write,
                cache_write_hour: usage.cache_write_1h,
                cost: usage.cost,
                extras: usage
                    .extras
                    .iter()
                    .map(|(key, value)| ExtraPair {
                        key: key.clone(),
                        value: value.clone(),
                    })
                    .collect(),
            }
        }

        fn to_wit_event(event: lca_protocol::StreamEvent) -> WasmEvent {
            use lca_protocol::StreamEvent as P;
            match event {
                P::TextDelta { delta } => WasmEvent::TextDelta(delta),
                P::ReasoningDelta { delta } => WasmEvent::ReasoningDelta(delta),
                P::ToolCallStart { call_id, name } => WasmEvent::ToolCallStart((call_id, name)),
                P::ToolCallArgDelta { call_id, delta } => {
                    WasmEvent::ToolCallArgDelta((call_id, delta))
                }
                // Gh #624: a rewritten payload crosses as the **reserved hatch**,
                // not a new `stream-event` case - a case would change the
                // component's type and stop every committed guest from loading.
                P::ToolCallArgsReplace {
                    call_id,
                    arguments,
                } => WasmEvent::VendorEvent((
                    lca_protocol::TOOL_CALL_ARGS_REPLACE_KIND.to_string(),
                    serde_json::json!({"call_id": call_id, "arguments": arguments}).to_string(),
                )),
                P::ToolCallEnd { call_id } => WasmEvent::ToolCallEnd(call_id),
                P::Usage { usage } => WasmEvent::Usage(to_wit_usage(&usage)),
                P::Error { message, retryable } => WasmEvent::Error((message, retryable)),
                // 0.7 (gh #581): a typed case now. This kit is the path most providers
                // take, so the cut rides the typed event rather than the escape hatch.
                P::Truncated => WasmEvent::Truncated,
                P::VendorEvent { kind, payload } => {
                    WasmEvent::VendorEvent((kind, payload.to_string()))
                }
            }
        }

        fn to_wit_outcome(outcome: lca_protocol::IdentityOutcome) -> WasmOutcome {
            match outcome {
                lca_protocol::IdentityOutcome::Ok => WasmOutcome::Ok,
                lca_protocol::IdentityOutcome::NotSupported => WasmOutcome::NotSupported,
                lca_protocol::IdentityOutcome::Failed(reason) => WasmOutcome::Failed(reason),
            }
        }

        pub struct $wasm;

        /// The `completion-stream` resource: a pull stream over the provider's
        /// driver, so events leave as the host yields body chunks.
        pub struct QueuedStream {
            driver: RefCell<Option<$driver>>,
            /// The failure an open returned, delivered as the stream's first
            /// (and only) event (gh #566). `retryable` survives this way; the
            /// class does not - see `open_stream`'s note.
            seed: RefCell<Option<(String, bool)>>,
        }

        impl GuestCompletionStream for QueuedStream {
            fn next(&self) -> Option<WasmEvent> {
                // Gh #566: a failed open is delivered as the stream's own typed
                // error, not as the `result<_, string>` the WIT signature
                // allows - so `retryable` is the wire kit's exact answer and the
                // turn loop's retry rule acts on it, instead of the host
                // re-guessing from the message text.
                if let Some((message, retryable)) = self.seed.borrow_mut().take() {
                    return Some(WasmEvent::Error((message, retryable)));
                }
                let mut slot = self.driver.borrow_mut();
                let driver = slot.as_mut()?;
                match driver.next_event() {
                    None => {
                        *slot = None;
                        None
                    }
                    Some(Ok(event)) => Some(to_wit_event(event)),
                    Some(Err(failure)) => {
                        *slot = None;
                        Some(WasmEvent::Error((failure.message, failure.retryable)))
                    }
                }
            }
        }

        /// Open one stream: **the declaration's `open`**, which is the same
        /// function the native delivery calls, so a provider cannot have a guest
        /// path that differs from its native one.
        fn open_stream(
            request: &::lca_protocol::CompletionRequest,
        ) -> Result<$driver, ::lca_protocol::StreamFailure> {
            ($open)(&GUEST_CAP, request)
        }

        impl ModelsGuest for $wasm {
            fn list_models(settings: Vec<ExtraPair>) -> Vec<WasmModel> {
                let settings: Vec<(String, String)> = settings
                    .into_iter()
                    .map(|pair| (pair.key, pair.value))
                    .collect();
                ($models)(&GUEST_CAP, &settings)
                    .into_iter()
                    .map(|model| WasmModel {
                        id: model.id,
                        name: model.name,
                        context_window: model.context_window,
                        max_tokens: model.max_tokens,
                        // Gh #316: the ABI record has carried `extras`
                        // since its first draft (`wit/world-provider.wit`)
                        // and the host copies it through untouched, so
                        // hardcoding an empty list here made the WASM
                        // path advertise every model as having no
                        // metadata - no vision, no thinking levels, no
                        // prompt-cache lifetimes - while native kept it.
                        // An omission, not an ABI-shape problem: no WIT
                        // change, no new field.
                        extras: model
                            .extras
                            .into_iter()
                            .map(|(key, value)| ExtraPair { key, value })
                            .collect(),
                    })
                    .collect()
            }
        }

        impl CompletionGuest for $wasm {
            type CompletionStream = QueuedStream;

            fn stream_completion(
                request: exports::lca::ext::provider_completion::CompletionRequest,
            ) -> Result<CompletionStream, String> {
                let messages = request
                    .messages
                    .iter()
                    .map(|message| lca_protocol::ChatMessage {
                        // Gh #149: the role is a `message-role` enum, so this
                        // match is exhaustive - a fifth case breaks every
                        // provider's build instead of reading as `tool`.
                        role: match message.role {
                            lca::ext::types::MessageRole::System => {
                                lca_protocol::MessageRole::System
                            }
                            lca::ext::types::MessageRole::User => lca_protocol::MessageRole::User,
                            lca::ext::types::MessageRole::Assistant => {
                                lca_protocol::MessageRole::Assistant
                            }
                            lca::ext::types::MessageRole::Tool => lca_protocol::MessageRole::Tool,
                        },
                        content: message
                            .content
                            .iter()
                            .map(|block| match block {
                                lca::ext::types::ContentBlock::Text(text) => {
                                    lca_protocol::ContentBlock::Text { text: text.clone() }
                                }
                                lca::ext::types::ContentBlock::Image((media_type, bytes)) => {
                                    lca_protocol::ContentBlock::Image {
                                        media_type: media_type.clone(),
                                        bytes: bytes.clone(),
                                    }
                                }
                                // 0.7 (gh #352): a reasoning block crosses typed, with its replay
                                // signature; a guest that needs the signature reads it from here.
                                lca::ext::types::ContentBlock::Reasoning(block) => {
                                    lca_protocol::ContentBlock::Reasoning {
                                        reasoning: block.text.clone(),
                                        signature: block.signature.clone(),
                                    }
                                }
                            })
                            .collect(),
                        tool_calls: message
                            .tool_calls
                            .iter()
                            .map(|call| lca_protocol::ToolCall {
                                call_id: call.call_id.clone(),
                                name: call.name.clone(),
                                arguments: call.arguments.clone(),
                                parent_call_id: call.parent.clone(),
                            })
                            .collect(),
                        tool_call_id: message.tool_call_id.clone(),
                        usage: None,
                        // Gh #566: the WIT `message` record carries
                        // `extras: list<extra-pair>` and the host copies it
                        // through verbatim (the reserved-map contract). Writing
                        // an empty map here dropped every per-message extra a
                        // WASM-delivered subscription provider would have seen -
                        // `extras["queue"]` (ADR-0038's steering marker) above
                        // all, so a WASM codex/grok turn could not tell a steered
                        // message from a typed one. Same omission gh #316 fixed
                        // for `ModelInfo.extras` one screen above, and the same
                        // fix: copy the pairs, no ABI change.
                        extras: message
                            .extras
                            .iter()
                            .map(|pair| (pair.key.clone(), pair.value.clone()))
                            .collect(),
                    })
                    .collect();
                let tools = request
                    .tools
                    .iter()
                    .map(|tool| lca_protocol::ToolSpec {
                        name: tool.name.clone(),
                        description: tool.description.clone(),
                        parameters: serde_json::from_str(&tool.parameters)
                            .unwrap_or_else(|_| serde_json::json!({ "type": "object" })),
                        output_schema: None,
                        exposure: lca_protocol::ToolExposure::Direct,
            namespace: None,
            annotations: None,
            extras: tool
                            .extras
                            .iter()
                            .map(|pair| (pair.key.clone(), pair.value.clone()))
                            .collect(),
                    })
                    .collect();
                let protocol_request = lca_protocol::CompletionRequest {
                    messages,
                    tools,
                    model: request.model,
                    stable_prefix: request.stable_prefix as usize,
                    extras: request
                        .extras
                        .iter()
                        .map(|pair| (pair.key.clone(), pair.value.clone()))
                        .collect(),
                };
                match open_stream(&protocol_request) {
                    Ok(driver) => Ok(CompletionStream::new(QueuedStream {
                        driver: RefCell::new(Some(driver)),
                        seed: RefCell::new(None),
                    })),
                    // Gh #566: the stream is created and carries the failure as
                    // its own typed error, so the exact `retryable` reaches the
                    // turn loop's retry rule. Returned as `Err(String)` instead,
                    // the host would re-derive it from the message text.
                    Err(failure) => Ok(CompletionStream::new(QueuedStream {
                        driver: RefCell::new(None),
                        seed: RefCell::new(Some(::lca_subscription::open_failure_event(&failure))),
                    })),
                }
            }
        }

        impl IdentityGuest for $wasm {
            fn login() -> WasmOutcome {
                match ($login)(&GUEST_CAP, &GUEST_CAP) {
                    Ok(outcome) => to_wit_outcome(outcome),
                    Err(err) => WasmOutcome::Failed(err.0),
                }
            }

            fn logout() -> WasmOutcome {
                to_wit_outcome(($logout)(&GUEST_CAP, &GUEST_CAP))
            }

            fn usage() -> Result<TokenUsage, WasmOutcome> {
                match ($usage)(&GUEST_CAP) {
                    Ok(usage) => Ok(TokenUsage {
                        input: usage.input,
                        output: usage.output,
                        cache_read: usage.cache_read,
                        cache_write: usage.cache_write,
                        cache_write_hour: usage.cache_write_1h,
                        cost: usage.cost,
                        extras: usage
                            .extras
                            .iter()
                            .map(|(key, value)| ExtraPair {
                                key: key.clone(),
                                value: value.clone(),
                            })
                            .collect(),
                    }),
                    // The declaration answers a **protocol** outcome, so a provider
                    // with no usage endpoint says `NotSupported` rather than a
                    // failure with an invented reason; the shell maps it to WIT.
                    Err(outcome) => Err(to_wit_outcome(outcome)),
                }
            }
        }

        impl LoginGuest for $wasm {
            fn login_options() -> Vec<WasmLoginOption> {
                ($options)(&GUEST_CAP)
                    .into_iter()
                    .map(|option| WasmLoginOption {
                        id: option.id,
                        name: option.name,
                        kind: option.kind,
                        host: option.host,
                        fields: option.fields,
                        extras: option
                            .extras
                            .into_iter()
                            .map(|(key, value)| ExtraPair { key, value })
                            .collect(),
                    })
                    .collect()
            }

            fn login_submit(answer: WasmLoginAnswer) -> WasmLoginResult {
                let answer = ::lca_protocol::LoginAnswer {
                    choice: answer.choice,
                    values: answer
                        .values
                        .into_iter()
                        .map(|pair| (pair.key, pair.value))
                        .collect(),
                };
                match ($submit)(&GUEST_CAP, &GUEST_CAP, &answer) {
                    Ok(settings) => WasmLoginResult::Settings(
                        settings
                            .into_iter()
                            .map(|(key, value)| ExtraPair { key, value })
                            .collect(),
                    ),
                    Err(reason) => WasmLoginResult::Failed(reason),
                }
            }
        }

        export_provider!($wasm);

    };
}
