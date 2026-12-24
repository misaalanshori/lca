//! Split from `lib.rs` (cycle 7, P3). Behaviour unchanged.

use super::*;

pub(super) type DispatchCommandSpec = lca_protocol::CommandSpec;

// Gh #353: `Inner`'s declaration table. The accessors live here rather than in
// `lib.rs` because this is the file that reads them (the two result crossings
// and the `tool_specs()` answer that fills them) - an inherent impl may be
// partitioned across files (gh #574), and `lib.rs` is at the ceiling.
impl Inner {
    /// Record what this host declares (gh #353): the specs `tool_specs()`
    /// returns, keyed by name, so a result crossing can validate against the
    /// declaration the model saw.
    pub(super) fn declare_specs(&self, specs: &[lca_protocol::ToolSpec]) {
        let mut table = lock(&self.declared_specs);
        table.clear();
        for spec in specs {
            table.insert(spec.name.clone(), spec.clone());
        }
    }

    /// The declaration for `name`, when this host declared one (gh #353).
    pub(super) fn declared_spec(&self, name: &str) -> Option<lca_protocol::ToolSpec> {
        lock(&self.declared_specs).get(name).cloned()
    }
}

// ---------------------------------------------------------------------------
// Gh #149: the tool-result status vocabulary, one mapping per crossing
// ---------------------------------------------------------------------------
//
// Every world's `bindgen!` expansion carries its own copy of the package's
// enums, so this is one small function per generated type rather than one
// generic - and each `match` is **exhaustive**, which is the point of the
// change: the `_ => ToolResultStatus::Error` arm this replaced turned a
// guest's `"Ok"` into a failed result indistinguishable from a real failure.

/// The guest's four-value status -> the protocol's (the single-tool crossing).
pub(super) fn to_result_status(
    status: lca_ext_abi::host::tool::lca::ext::types::ToolStatus,
) -> ToolResultStatus {
    use lca_ext_abi::host::tool::lca::ext::types::ToolStatus as W;
    match status {
        W::Ok => ToolResultStatus::Ok,
        W::Error => ToolResultStatus::Error,
        W::Denied => ToolResultStatus::Denied,
        W::Timeout => ToolResultStatus::Timeout,
    }
}

/// The catalog world's copy of the same vocabulary.
fn from_catalog_status(
    status: lca_ext_abi::host::tool_catalog::lca::ext::types::ToolStatus,
) -> ToolResultStatus {
    use lca_ext_abi::host::tool_catalog::lca::ext::types::ToolStatus as W;
    match status {
        W::Ok => ToolResultStatus::Ok,
        W::Error => ToolResultStatus::Error,
        W::Denied => ToolResultStatus::Denied,
        W::Timeout => ToolResultStatus::Timeout,
    }
}

/// The turn's status -> the `hooks` world's (gh #149). Two cases, its own
/// generated type, exhaustive - and separate from the tool-status mapping above
/// because the two vocabularies are separate: wiring one to the other is how a
/// `denied` tool result once became an `error` turn.
pub(super) fn to_wit_turn_status(
    status: lca_protocol::TurnStatus,
) -> lca_ext_abi::host::hooks::lca::ext::types::TurnStatus {
    use lca_ext_abi::host::hooks::lca::ext::types::TurnStatus as W;
    match status {
        lca_protocol::TurnStatus::Ok => W::Ok,
        lca_protocol::TurnStatus::Error => W::Error,
    }
}

/// The same for the `hooks-settle` world's own copy (its `settle-summary`).
fn to_settle_turn_status(
    status: lca_protocol::TurnStatus,
) -> lca_ext_abi::host::hooks_settle::lca::ext::types::TurnStatus {
    use lca_ext_abi::host::hooks_settle::lca::ext::types::TurnStatus as W;
    match status {
        lca_protocol::TurnStatus::Ok => W::Ok,
        lca_protocol::TurnStatus::Error => W::Error,
    }
}

/// The protocol's status -> the `hooks` world's (`post-tool-use` observes it).
fn to_wit_status(
    status: ToolResultStatus,
) -> lca_ext_abi::host::hooks::lca::ext::types::ToolStatus {
    use lca_ext_abi::host::hooks::lca::ext::types::ToolStatus as W;
    match status {
        ToolResultStatus::Ok => W::Ok,
        ToolResultStatus::Error => W::Error,
        ToolResultStatus::Denied => W::Denied,
        ToolResultStatus::Timeout => W::Timeout,
    }
}

/// The same, for the `hooks-tool-result` world (a separate generated copy of the
/// same package types).
fn to_hooks_tool_result_status(
    status: ToolResultStatus,
) -> lca_ext_abi::host::hooks_tool_result::lca::ext::types::ToolStatus {
    use lca_ext_abi::host::hooks_tool_result::lca::ext::types::ToolStatus as W;
    match status {
        ToolResultStatus::Ok => W::Ok,
        ToolResultStatus::Error => W::Error,
        ToolResultStatus::Denied => W::Denied,
        ToolResultStatus::Timeout => W::Timeout,
    }
}

pub(super) fn schema_work(inner: &Inner) -> Result<ToolSpec, CallError> {
    let (mut store, instance) = inner.checkout_tool(CallKind::OutOfTurn)?;
    let schema = instance
        .lca_ext_tool_schema()
        .call_get_schema(&mut store)
        .map_err(|err| inner.classify(err))?;
    let parameters = serde_json::from_str(&schema.parameters)
        .unwrap_or_else(|_| serde_json::json!({ "type": "object" }));
    inner.checkin_tool(store, instance);
    let extras: std::collections::BTreeMap<String, String> = schema
        .extras
        .into_iter()
        .map(|pair| (pair.key, pair.value))
        .collect();
    // Gh #353: the typed field, with #49's extras key as the compat read.
    let output_schema = output_schema_of(&schema.name, schema.output_schema.as_deref(), &extras)?;
    Ok(ToolSpec {
        name: schema.name,
        description: schema.description,
        parameters,
        output_schema,
        exposure: lca_protocol::ToolExposure::Direct,
        namespace: None,
        annotations: None,
        extras,
    })
}

/// A tool's declared structured-result schema: the typed field, else the extras
/// key gh #49 established (gh #353, ADR-0053).
///
/// The typed field **wins** when a guest declares both - they are the same fact,
/// and the typed one is the one the WIT promises. The extras read stays for one
/// minor version so a guest built before the field still gets its payload
/// validated; `tests/regressions/353-*` is the scan that proves no in-tree guest
/// still needs it, which is the removal condition.
///
/// Malformed text - typed or in extras - is a **refused registration**, not a
/// silent "no schema": a declaration the host cannot read would otherwise look
/// exactly like no declaration at all, and the guest's author would never learn
/// that the payload they believe is checked is not.
fn output_schema_of(
    tool: &str,
    typed: Option<&str>,
    extras: &std::collections::BTreeMap<String, String>,
) -> Result<Option<serde_json::Value>, CallError> {
    let (text, declared_where) = match typed {
        Some(text) => (text, "declares"),
        None => match extras.get(lca_protocol::ToolSpec::OUTPUT_SCHEMA_KEY) {
            Some(text) => (text.as_str(), "declares (in its schema extras)"),
            None => return Ok(None),
        },
    };
    serde_json::from_str(text).map(Some).map_err(|err| {
        CallError::BadDeclaration(format!(
            "tool `{tool}` {declared_where} an `output-schema` that is not valid JSON: {err}\n               a declaration the host cannot read is a defect, not a no-op: fix the schema text in              your spec (docs/extension-authoring.md, \"Structured results\")"
        ))
    })
}

/// Validate a structured payload against a declared output schema, replacing the
/// result with a refusal when they disagree (gh #353, ADR-0053).
///
/// Public because a **native** handle is not an ABI crossing: the two WASM paths
/// call this from the host, and a native extension (or the conformance twin that
/// mirrors one) can hold itself to the same rule with the same copy by calling
/// it. That keeps one refusal sentence in the tree instead of two that drift. A
/// native handle that does not call it is unvalidated, which is the honest
/// asymmetry: there is no boundary between the host and code the host compiled.
pub fn check_structured_result(
    spec: &lca_protocol::ToolSpec,
    tool: &str,
    result: &mut lca_protocol::ToolResult,
) {
    validate_structured_result(Some(spec), tool, result);
}

/// Validate a guest's structured payload against its declared output schema, at
/// the result crossing (gh #353, ADR-0053).
///
/// **Refuse, never degrade.** A payload that disagrees with its declaration means
/// the extension has a defect: handing the model the text fallback and dropping
/// the structured data would hide it, and every programmatic caller would then
/// get a different answer than the tool promised. So the whole result becomes an
/// error naming the failing path - the same shape as an argument refusal, one
/// direction later.
///
/// A tool that declares no schema, or returns no structured payload, is untouched
/// - today's behaviour by construction.
fn validate_structured_result(
    declared: Option<&lca_protocol::ToolSpec>,
    tool: &str,
    result: &mut lca_protocol::ToolResult,
) {
    let Some(schema) = declared.and_then(|spec| spec.output_schema.as_ref()) else {
        return;
    };
    let Some(payload) = result
        .extras
        .get(lca_protocol::ToolSpec::STRUCTURED_CONTENT_KEY)
    else {
        return;
    };
    let Err(reason) = lca_provider::validate_against_schema(schema, payload) else {
        return;
    };
    *result = lca_protocol::ToolResult::error(
        result.call_id.clone(),
        format!(
            "tool `{tool}` returned a structured result that does not match its declared output              schema:\n  at {reason}\n  the extension's schema and its payload disagree; rebuild the              extension against this host's `wit/` (docs/extension-authoring.md, \"Structured              results\") or fix the payload"
        ),
    );
}

pub(super) struct InFlightGuard<'a> {
    pub(super) inner: &'a Inner,
}

impl Drop for InFlightGuard<'_> {
    fn drop(&mut self) {
        self.inner.in_flight.fetch_sub(1, Ordering::SeqCst);
    }
}

pub(super) fn execute_work(
    inner: &Inner,
    call: ToolCall,
    view: Option<Arc<dyn lca_ext_abi::ToolsRegistryView>>,
) -> Result<lca_protocol::ToolResult, CallError> {
    let (mut store, instance) = inner.checkout_tool(CallKind::Turn)?;
    // Gh #622: this call's `tools` surface, if the turn handed one in.
    store.data_mut().call_tools_view = view;
    // The `tools` import parents through this store: a nested call
    // made while this execute runs carries this call's id (gh #77).
    store.data_mut().executing_call = Some(call.call_id.clone());
    let guest_call = lca_ext_abi::host::tool::lca::ext::types::ToolCall {
        call_id: call.call_id,
        name: call.name,
        arguments: call.arguments,
        // Gh #149: a nested call keeps its link instead of a guest splitting the id.
        parent: call.parent_call_id,
        extras: Vec::new(),
    };
    let _inside_guest = inner.in_flight_guard();
    // Gh #258: the guest-export crossing (name and timing, never
    // arguments or results — both cross trust boundaries).
    let tool_name = guest_call.name.clone();
    lca_debug::wasm::event("export.tools.execute", &format!("name={tool_name}"));
    let started = std::time::Instant::now();
    let guest_result = instance
        .lca_ext_execute()
        .call_run(&mut store, &guest_call)
        .map_err(|err| inner.classify(err))?;
    // Gh #149: the guest's status is a `tool-status` enum now, so the log line
    // prints the protocol name the four cases map to - the wire spelling, which
    // is what a reader of `LCA_LOG` already expects.
    let status = to_result_status(guest_result.status);
    lca_debug::wasm::event(
        "export.tools.done",
        &format!(
            "name={tool_name} ms={} status={}",
            started.elapsed().as_millis(),
            status.as_str()
        ),
    );
    inner.checkin_tool(store, instance);
    // Gh #214: active execution time (the prompt resolved before
    // dispatch, so waits never inflate it) plus the WIT mirror.
    let ms = started.elapsed().as_millis() as u64;
    let mut extras: std::collections::BTreeMap<String, String> = guest_result
        .extras
        .into_iter()
        .map(|pair| (pair.key, pair.value))
        .collect();
    extras.insert("duration-ms".to_string(), ms.to_string());
    let mut result = lca_protocol::ToolResult {
        call_id: guest_result.call_id,
        status,
        content: guest_result.content.unwrap_or_default(),
        truncated: guest_result.truncated,
        // Gh #192 P2: guest-returned images cross the result boundary with the
        // same media-type/bytes shape the built-in tools use.
        images: guest_result
            .images
            .into_iter()
            .map(|image| lca_protocol::ImageContent {
                media_type: image.media_type,
                bytes: image.bytes,
            })
            .collect(),
        // #49: structured side data rides through verbatim; the
        // model reads `content`, programs read `extras`.
        extras,
        duration_ms: Some(ms),
        exit_code: None,
        full_output_path: None,
        nested: Vec::new(),
    };
    // Gh #353: the first of the two result crossings.
    let declared = inner.declared_spec(&tool_name);
    validate_structured_result(declared.as_ref(), &tool_name, &mut result);
    Ok(result)
}

pub(super) fn command_specs_work(inner: &Inner) -> Result<Vec<DispatchCommandSpec>, CallError> {
    let (mut store, instance) = inner.checkout_command(CallKind::OutOfTurn)?;
    let spec = instance
        .lca_ext_command_spec()
        .call_get_spec(&mut store)
        .map_err(|err| inner.classify(err))?;
    inner.checkin_command(store, instance);
    Ok(vec![DispatchCommandSpec {
        name: spec.name,
        hint: spec.hint,
        completion: to_completion(spec.completion),
        extras: spec
            .extras
            .into_iter()
            .map(|pair| (pair.key, pair.value))
            .collect(),
    }])
}

/// The guest's declared autocomplete trigger prefixes (gh #408).
///
/// Every prefix is validated against the one shared rule (`lca-protocol`'s
/// `validate_trigger`) here, at discovery: an invalid prefix is refused by name
/// with the reason, not silently skipped or handed to the editor.
pub(super) fn autocomplete_triggers_work(inner: &Inner) -> Result<Vec<String>, CallError> {
    let (mut store, instance) = inner.checkout_autocomplete_trigger(CallKind::OutOfTurn)?;
    let prefixes = instance
        .lca_ext_autocomplete()
        .call_get_triggers(&mut store)
        .map_err(|err| inner.classify(err))?;
    inner.checkin_autocomplete_trigger(store, instance);
    for prefix in &prefixes {
        if let Err(refusal) = lca_protocol::validate_trigger(prefix) {
            return Err(CallError::InvalidArguments(format!(
                "the extension's autocomplete trigger `{prefix}` is refused: {refusal}"
            )));
        }
    }
    Ok(prefixes)
}

/// One autocomplete trigger query (gh #408). The outer result is the call's
/// transport outcome; the inner result is the guest's `result<list<row>, string>`
/// mapped into the protocol row. A row count over the host cap is a guest-style
/// refusal naming the count, matching the chain's own cap.
pub(super) fn autocomplete_query_work(
    inner: &Inner,
    prefix: &str,
    token: &str,
) -> Result<Result<Vec<lca_protocol::AutocompleteRow>, String>, CallError> {
    let (mut store, instance) = inner.checkout_autocomplete_trigger(CallKind::OutOfTurn)?;
    let answer = instance
        .lca_ext_autocomplete()
        .call_query(&mut store, prefix, token)
        .map_err(|err| inner.classify(err))?;
    inner.checkin_autocomplete_trigger(store, instance);
    Ok(match answer {
        Ok(rows) => {
            if rows.len() > lca_protocol::MAX_TRIGGER_ROWS {
                Err(format!(
                    "the query returned {} rows; the host cap is {}",
                    rows.len(),
                    lca_protocol::MAX_TRIGGER_ROWS
                ))
            } else {
                Ok(rows
                    .into_iter()
                    .map(|row| lca_protocol::AutocompleteRow {
                        value: row.value,
                        label: row.label,
                        description: row.description,
                    })
                    .collect())
            }
        }
        Err(reason) => Err(reason),
    })
}

/// The optional `command-argv` export's component export name (gh #171
/// slice 6). Presence is what keeps a slice-1 command guest loading; the host
/// probes it before building the companion world's pre.
pub(crate) const COMMAND_ARGV_EXPORT: &str = "lca:ext/command-argv@0.7.0";

pub(super) fn invoke_work(
    inner: &Inner,
    leaf: &str,
    argument: &str,
    forbid_dialogs: bool,
) -> Result<Vec<CommandEffect>, CallError> {
    // Command dispatch runs on the loop thread by default (gh #124): no
    // questions. Gh #224: a command whose spec declares `extras["dialogs"] =
    // "true"` is invoked off that thread by the interface; the caller's gate
    // arrives as `forbid_dialogs`, so only the loop-thread call is refused
    // while an off-thread invocation may ask the host's dialogs.
    let run = || {
        let (mut store, instance) = inner.checkout_command(CallKind::OutOfTurn)?;
        let effect = instance
            .lca_ext_invoke()
            .call_run(&mut store, argument)
            .map_err(|err| inner.classify(err))?;
        let _ = leaf;
        inner.checkin_command(store, instance);
        // Gh #123: the guest answers with an ordered plan; the host only
        // translates it, in the guest's order, and the executor applies it.
        Ok(effect.into_iter().map(to_effect).collect())
    };
    if forbid_dialogs {
        super::host_imports::without_dialogs(run)
    } else {
        run()
    }
}

/// Invoke a `command` guest with raw argv when it exported `command-argv`;
/// otherwise fall back to slice-1 `invoke` with the raw/joined `argument`
/// (gh #171 slice 6).
pub(super) fn invoke_argv_work(
    inner: &Inner,
    leaf: &str,
    argument: &str,
    args: &[String],
    forbid_dialogs: bool,
) -> Result<Vec<CommandEffect>, CallError> {
    if inner.command_argv.is_none() {
        return invoke_work(inner, leaf, argument, forbid_dialogs);
    }
    let run = || {
        let (mut store, instance) = inner.checkout_command_argv(CallKind::OutOfTurn)?;
        let effects = instance
            .lca_ext_command_argv()
            .call_invoke_argv(&mut store, args)
            .map_err(|err| inner.classify(err))?;
        let _ = leaf;
        inner.checkin_command_argv(store, instance);
        Ok(effects.into_iter().map(to_effect_argv).collect())
    };
    if forbid_dialogs {
        super::host_imports::without_dialogs(run)
    } else {
        run()
    }
}

/// One effect from the optional `command-argv` export's generated copy of the
/// shared vocabulary.
fn to_effect_argv(
    effect: lca_ext_abi::host::command_argv_verb::exports::lca::ext::command_argv::Effect,
) -> CommandEffect {
    use lca_ext_abi::host::command_argv_verb::exports::lca::ext::command_argv::Effect;
    match effect {
        Effect::InsertText(text) => CommandEffect::InsertText(text),
        Effect::SubmitPrompt(text) => CommandEffect::SubmitPrompt(text),
        Effect::SendMessage(text) => CommandEffect::SendMessage(text),
        Effect::SwitchSession(id) => CommandEffect::SwitchSession(id),
        Effect::SetModel(id) => CommandEffect::SetModel(id),
        Effect::ShowWidget(text) => CommandEffect::ShowWidget(text),
        Effect::Confirm(prompt) => CommandEffect::Confirm(prompt),
        Effect::None => CommandEffect::None,
    }
}

/// The guest's completion case, in the protocol's vocabulary (gh #123).
///
/// The one place the WIT shape and the host's shape meet: a second mapping
/// anywhere else would be the drift this change exists to remove.
fn to_completion(
    completion: lca_ext_abi::host::command::exports::lca::ext::command_spec::Completion,
) -> lca_protocol::Completion {
    use lca_ext_abi::host::command::exports::lca::ext::command_spec::Completion;
    match completion {
        Completion::None => lca_protocol::Completion::None,
        Completion::File => lca_protocol::Completion::File,
        Completion::Candidates(items) => lca_protocol::Completion::List(items),
    }
}

/// One effect of a command's ordered plan, translated (gh #123).
fn to_effect(
    effect: lca_ext_abi::host::command::exports::lca::ext::invoke::Effect,
) -> CommandEffect {
    use lca_ext_abi::host::command::exports::lca::ext::invoke::Effect;
    match effect {
        Effect::InsertText(text) => CommandEffect::InsertText(text),
        Effect::SubmitPrompt(text) => CommandEffect::SubmitPrompt(text),
        Effect::SendMessage(text) => CommandEffect::SendMessage(text),
        Effect::SwitchSession(id) => CommandEffect::SwitchSession(id),
        Effect::SetModel(id) => CommandEffect::SetModel(id),
        Effect::ShowWidget(text) => CommandEffect::ShowWidget(text),
        Effect::Confirm(prompt) => CommandEffect::Confirm(prompt),
        Effect::None => CommandEffect::None,
    }
}

pub(super) fn pre_tool_work(inner: &Inner, call: ToolCall) -> Result<HookAction, CallError> {
    let (mut store, instance) = inner.checkout_hooks(CallKind::Turn)?;
    let action = instance
        .lca_ext_hook_pre_tool_use()
        .call_on_pre_tool_use(
            &mut store,
            &lca_ext_abi::host::hooks::exports::lca::ext::hook_pre_tool_use::ToolCall {
                call_id: call.call_id,
                name: call.name,
                arguments: call.arguments,
                parent: call.parent_call_id,
                extras: Vec::new(),
            },
        )
        .map_err(|err| inner.classify(err))?;
    use lca_ext_abi::host::hooks::exports::lca::ext::hook_pre_tool_use::Action;
    inner.checkin_hooks(store, instance);
    Ok(match action {
        Action::Allow => HookAction::Allow,
        Action::Deny(reason) => HookAction::Deny(reason),
        // Gh #622: the WIT payload carries no call id (`tool-replacement`), so the
        // host has nothing to preserve here - the core stamps the model's id and
        // parent onto whatever runs.
        Action::Replace(replacement) => HookAction::Replace(ToolReplacement {
            name: replacement.name,
            arguments: replacement.arguments,
        }),
    })
}

pub(super) fn observe_work(
    inner: &Inner,
    observation: Option<&PostToolObservation>,
    status: Option<lca_protocol::TurnStatus>,
    attention: Option<&str>,
) -> Result<(), CallError> {
    let (mut store, instance) = inner.checkout_hooks(CallKind::Turn)?;
    if let Some(observation) = observation {
        use lca_ext_abi::host::hooks::lca::ext::types as wit;
        instance
            .lca_ext_hook_post_tool_use()
            .call_on_post_tool_use(
                &mut store,
                &lca_ext_abi::host::hooks::exports::lca::ext::hook_post_tool_use::ToolCall {
                    call_id: observation.call.call_id.clone(),
                    name: observation.call.name.clone(),
                    arguments: observation.call.arguments.clone(),
                    parent: observation.call.parent_call_id.clone(),
                    extras: Vec::new(),
                },
                &lca_ext_abi::host::hooks::exports::lca::ext::hook_post_tool_use::ToolResult {
                    call_id: observation.result.call_id.clone(),
                    status: to_wit_status(observation.result.status),
                    content: Some(observation.result.content.clone()),
                    truncated: observation.result.truncated,
                    images: observation
                        .result
                        .images
                        .iter()
                        .map(|image| wit::ImageContent {
                            media_type: image.media_type.clone(),
                            bytes: image.bytes.clone(),
                        })
                        .collect(),
                    extras: Vec::new(),
                },
            )
            .map_err(|err| inner.classify(err))?;
    } else if let Some(status) = status {
        instance
            .lca_ext_hook_post_turn_end()
            .call_on_post_turn_end(&mut store, to_wit_turn_status(status))
            .map_err(|err| inner.classify(err))?;
    } else if let Some(reason) = attention {
        instance
            .lca_ext_hook_attention_required()
            .call_on_attention_required(&mut store, reason)
            .map_err(|err| inner.classify(err))?;
    }
    inner.checkin_hooks(store, instance);
    Ok(())
}

/// The `pre-turn` hook: the turn's text in, the effort override out (gh #198,
/// gh #634).
///
/// Its own function rather than another arm of [`observe_work`] because it is the
/// one hook point that **answers** something the turn acts on; the shared observer
/// returns `()` by construction. The call runs on the same pool checkout the other
/// hooks use.
pub(super) fn pre_turn_work(inner: &Inner, prompt: &str) -> Result<Option<String>, CallError> {
    let (mut store, instance) = inner.checkout_hooks(CallKind::OutOfTurn)?;
    let answer = instance
        .lca_ext_hook_pre_turn()
        .call_on_pre_turn(&mut store, prompt)
        .map_err(|err| inner.classify(err))?;
    inner.checkin_hooks(store, instance);
    Ok(answer.filter(|level| !level.trim().is_empty()))
}

pub(super) fn session_close_work(inner: &Inner) -> Result<(), CallError> {
    let (mut store, instance) = inner.checkout_hooks(CallKind::OutOfTurn)?;
    instance
        .lca_ext_hook_session_close()
        .call_on_session_close(&mut store)
        .map_err(|err| inner.classify(err))?;
    inner.checkin_hooks(store, instance);
    Ok(())
}

/// Parse one catalog spec (gh #77): exposure refuses loudly on
/// unknown values; everything else degrades to the single-tool shape
/// (`direct`, no namespace, no annotations).
fn parse_catalog_spec(
    spec: &lca_ext_abi::host::tool_catalog::exports::lca::ext::catalog::ToolSpec,
) -> Result<ToolSpec, CallError> {
    let exposure = lca_protocol::ToolExposure::parse(&spec.exposure)
        .map_err(|err| CallError::InvalidArguments(err.to_string()))?;
    let parameters = serde_json::from_str(&spec.parameters)
        .unwrap_or_else(|_| serde_json::json!({ "type": "object" }));
    let extras: std::collections::BTreeMap<String, String> = spec
        .extras
        .iter()
        .map(|pair| (pair.key.clone(), pair.value.clone()))
        .collect();
    let output_schema = output_schema_of(&spec.name, spec.output_schema.as_deref(), &extras)?;
    Ok(ToolSpec {
        name: spec.name.clone(),
        description: spec.description.clone(),
        parameters,
        output_schema,
        exposure,
        namespace: spec
            .namespace
            .as_ref()
            .map(|namespace| lca_protocol::ToolNamespace {
                name: namespace.name.clone(),
                description: namespace.description.clone(),
                instructions: namespace.instructions.clone(),
            }),
        annotations: spec
            .annotations
            .as_ref()
            .map(|annotations| lca_protocol::ToolAnnotations {
                read_only_hint: annotations.read_only_hint,
                destructive_hint: annotations.destructive_hint,
                idempotent_hint: annotations.idempotent_hint,
                open_world_hint: annotations.open_world_hint,
            }),
        extras,
    })
}

pub(super) fn catalog_specs_work(inner: &Inner) -> Result<Vec<ToolSpec>, CallError> {
    let (mut store, instance) = inner.checkout_tool_catalog(CallKind::OutOfTurn)?;
    let specs = instance
        .lca_ext_catalog()
        .call_get_tools(&mut store)
        .map_err(|err| inner.classify(err))?;
    inner.checkin_tool_catalog(store, instance);
    specs.iter().map(parse_catalog_spec).collect()
}

pub(super) fn execute_catalog_work(
    inner: &Inner,
    name: &str,
    call: ToolCall,
    view: Option<Arc<dyn lca_ext_abi::ToolsRegistryView>>,
) -> Result<lca_protocol::ToolResult, CallError> {
    let (mut store, instance) = inner.checkout_tool_catalog(CallKind::Turn)?;
    store.data_mut().call_tools_view = view;
    store.data_mut().executing_call = Some(call.call_id.clone());
    let guest_call = lca_ext_abi::host::tool_catalog::lca::ext::types::ToolCall {
        call_id: call.call_id,
        name: call.name,
        arguments: call.arguments,
        parent: call.parent_call_id,
        extras: Vec::new(),
    };
    let _inside_guest = inner.in_flight_guard();
    let guest_result = instance
        .lca_ext_catalog_run()
        .call_run_tool(&mut store, name, &guest_call)
        .map_err(|err| inner.classify(err))?;
    inner.checkin_tool_catalog(store, instance);
    let mut result = map_guest_result(guest_result);
    // Gh #353: the second result crossing. A tool served through the catalog is
    // validated exactly like the single-tool world's - the registry dispatches
    // both through one path, and the boundary is the same boundary.
    let declared = inner.declared_spec(name);
    validate_structured_result(declared.as_ref(), name, &mut result);
    Ok(result)
}

/// Map a catalog-world result onto the protocol result (the same
/// status vocabulary as the single-tool world).
fn map_guest_result(
    guest_result: lca_ext_abi::host::tool_catalog::exports::lca::ext::catalog_run::ToolResult,
) -> lca_protocol::ToolResult {
    lca_protocol::ToolResult {
        call_id: guest_result.call_id,
        status: from_catalog_status(guest_result.status),
        content: guest_result.content.unwrap_or_default(),
        truncated: guest_result.truncated,
        images: guest_result
            .images
            .into_iter()
            .map(|image| lca_protocol::ImageContent {
                media_type: image.media_type,
                bytes: image.bytes,
            })
            .collect(),
        // #49: like the single-tool world, structured side data rides
        // through verbatim.
        extras: guest_result
            .extras
            .into_iter()
            .map(|pair| (pair.key, pair.value))
            .collect(),
        // Gh #214: nested calls run inside the parent's timed window;
        // the parent's stamp covers them (their own `duration-ms`
        // extra, if a guest set one, still rides through verbatim).
        duration_ms: None,
        exit_code: None,
        full_output_path: None,
        nested: Vec::new(),
    }
}

pub(super) fn message_end_work(
    inner: &Inner,
    role: &str,
    text: &str,
) -> Result<Option<String>, CallError> {
    if inner.hooks_message.is_none() {
        return Ok(None);
    }
    let (mut store, instance) = inner.checkout_hooks_message(CallKind::Turn)?;
    let out = instance
        .lca_ext_hook_message_end()
        .call_on_message_end(&mut store, role, text)
        .map_err(|err| inner.classify(err))?;
    inner.checkin_hooks_message(store, instance);
    Ok(out.replacement)
}

pub(super) fn tool_call_work(
    inner: &Inner,
    call: ToolCall,
) -> Result<lca_protocol::ToolCallPatch, CallError> {
    if inner.hooks_tool_call.is_none() {
        return Ok(lca_protocol::ToolCallPatch::default());
    }
    let (mut store, instance) = inner.checkout_hooks_tool_call(CallKind::Turn)?;
    let guest = lca_ext_abi::host::hooks_tool_call::lca::ext::types::ToolCall {
        call_id: call.call_id,
        name: call.name,
        arguments: call.arguments,
        parent: call.parent_call_id,
        extras: Vec::new(),
    };
    let out = instance
        .lca_ext_hook_tool_call()
        .call_on_tool_call(&mut store, &guest)
        .map_err(|err| inner.classify(err))?;
    inner.checkin_hooks_tool_call(store, instance);
    Ok(lca_protocol::ToolCallPatch {
        arguments: out.arguments,
        block: out.block,
    })
}

pub(super) fn tool_result_work(
    inner: &Inner,
    call: &ToolCall,
    result: &lca_protocol::ToolResult,
) -> Result<lca_protocol::ToolResultPatch, CallError> {
    if inner.hooks_tool_result.is_none() {
        return Ok(lca_protocol::ToolResultPatch::default());
    }
    let (mut store, instance) = inner.checkout_hooks_tool_result(CallKind::Turn)?;
    use lca_ext_abi::host::hooks_tool_result::lca::ext::types as wit;
    let guest_call = wit::ToolCall {
        call_id: call.call_id.clone(),
        name: call.name.clone(),
        arguments: call.arguments.clone(),
        parent: call.parent_call_id.clone(),
        extras: Vec::new(),
    };
    let guest_result = wit::ToolResult {
        call_id: result.call_id.clone(),
        status: to_hooks_tool_result_status(result.status),
        content: Some(result.content.clone()),
        truncated: result.truncated,
        images: result
            .images
            .iter()
            .map(|image| wit::ImageContent {
                media_type: image.media_type.clone(),
                bytes: image.bytes.clone(),
            })
            .collect(),
        extras: Vec::new(),
    };
    let out = instance
        .lca_ext_hook_tool_result()
        .call_on_tool_result(&mut store, &guest_call, &guest_result)
        .map_err(|err| inner.classify(err))?;
    inner.checkin_hooks_tool_result(store, instance);
    Ok(lca_protocol::ToolResultPatch {
        content: out.content,
        is_error: out.is_error,
    })
}

pub(super) fn stream_event_work(
    inner: &Inner,
    provider: &str,
    model: &str,
    kind: &str,
    data: &str,
) -> Result<(), CallError> {
    if inner.hooks_stream.is_none() {
        return Ok(());
    }
    let (mut store, instance) = inner.checkout_hooks_stream(CallKind::Turn)?;
    instance
        .lca_ext_hook_stream_event()
        .call_on_stream_event(&mut store, provider, model, kind, data)
        .map_err(|err| inner.classify(err))?;
    inner.checkin_hooks_stream(store, instance);
    Ok(())
}

/// One live stream-guard consult (`hooks-stream-guard` world, gh #194).
///
/// A guest answer is data; an empty rule id or reminder is refused as an
/// invalid answer (the caller treats that as a failing guard and fails open).
pub(super) fn stream_guard_work(
    inner: &Inner,
    tail: &str,
    window_dropped: bool,
) -> Result<lca_protocol::StreamGuardVerdict, CallError> {
    if inner.hooks_stream_guard.is_none() {
        return Ok(lca_protocol::StreamGuardVerdict::Continue);
    }
    let (mut store, instance) = inner.checkout_hooks_stream_guard(CallKind::Turn)?;
    let verdict = instance
        .lca_ext_hook_stream_guard()
        .call_check_text(&mut store, tail, window_dropped)
        .map_err(|err| inner.classify(err))?;
    inner.checkin_hooks_stream_guard(store, instance);
    use lca_ext_abi::host::hooks_stream_guard::exports::lca::ext::hook_stream_guard::Verdict as Wit;
    Ok(match verdict {
        Wit::Continue => lca_protocol::StreamGuardVerdict::Continue,
        Wit::Trip(trigger) => {
            let rule_id = trigger.rule_id.trim();
            if rule_id.is_empty() || trigger.reminder.trim().is_empty() {
                return Err(CallError::InvalidArguments(
                    "a stream guard trip needs a non-empty rule id and reminder".to_string(),
                ));
            }
            lca_protocol::StreamGuardVerdict::Trip(lca_protocol::StreamGuardTrip {
                rule_id: rule_id.to_string(),
                reminder: trigger.reminder,
            })
        }
    })
}

fn map_settle(
    out: lca_ext_abi::host::hooks_settle::exports::lca::ext::hook_turn_end::SettleDecision,
) -> lca_protocol::SettleDecision {
    lca_protocol::SettleDecision {
        append: out.append,
        continue_once: out.continue_once,
    }
}

pub(super) fn turn_end_work(
    inner: &Inner,
    rounds: u32,
    tool_calls: u32,
    status: lca_protocol::TurnStatus,
) -> Result<lca_protocol::SettleDecision, CallError> {
    if inner.hooks_settle.is_none() {
        return Ok(lca_protocol::SettleDecision::default());
    }
    let (mut store, instance) = inner.checkout_hooks_settle(CallKind::Turn)?;
    let summary =
        lca_ext_abi::host::hooks_settle::exports::lca::ext::hook_turn_end::SettleSummary {
            rounds,
            tool_calls,
            status: to_settle_turn_status(status),
        };
    let out = instance
        .lca_ext_hook_turn_end()
        .call_on_turn_end(&mut store, summary)
        .map_err(|err| inner.classify(err))?;
    inner.checkin_hooks_settle(store, instance);
    Ok(map_settle(out))
}

pub(super) fn before_settle_work(
    inner: &Inner,
    rounds: u32,
    tool_calls: u32,
    status: lca_protocol::TurnStatus,
) -> Result<lca_protocol::SettleDecision, CallError> {
    if inner.hooks_settle.is_none() {
        return Ok(lca_protocol::SettleDecision::default());
    }
    let (mut store, instance) = inner.checkout_hooks_settle(CallKind::Turn)?;
    let summary =
        lca_ext_abi::host::hooks_settle::exports::lca::ext::hook_turn_end::SettleSummary {
            rounds,
            tool_calls,
            status: to_settle_turn_status(status),
        };
    let out = instance
        .lca_ext_hook_agent_before_settle()
        .call_on_agent_before_settle(&mut store, summary)
        .map_err(|err| inner.classify(err))?;
    inner.checkin_hooks_settle(store, instance);
    Ok(map_settle(out))
}

pub(super) fn before_compact_work(
    inner: &Inner,
    reason: &str,
) -> Result<lca_protocol::CompactVerdict, CallError> {
    if inner.hooks_compaction.is_none() {
        return Ok(lca_protocol::CompactVerdict::Allow);
    }
    let (mut store, instance) = inner.checkout_hooks_compaction(CallKind::Turn)?;
    let out = instance
        .lca_ext_hook_session_before_compact()
        .call_on_session_before_compact(&mut store, reason)
        .map_err(|err| inner.classify(err))?;
    use lca_ext_abi::host::hooks_compaction::exports::lca::ext::hook_session_before_compact::CompactVerdict as WitVerdict;
    inner.checkin_hooks_compaction(store, instance);
    Ok(match out {
        WitVerdict::Allow => lca_protocol::CompactVerdict::Allow,
        WitVerdict::Deny(reason) => lca_protocol::CompactVerdict::Deny(reason),
    })
}

pub(super) fn compact_failed_work(
    inner: &Inner,
    reason: &str,
    error: Option<&str>,
) -> Result<(), CallError> {
    if inner.hooks_compaction.is_none() {
        return Ok(());
    }
    let (mut store, instance) = inner.checkout_hooks_compaction(CallKind::Turn)?;
    instance
        .lca_ext_hook_session_compact_failed()
        .call_on_session_compact_failed(&mut store, reason, error)
        .map_err(|err| inner.classify(err))?;
    inner.checkin_hooks_compaction(store, instance);
    Ok(())
}

pub(super) fn cache_decision_work(
    inner: &Inner,
    provider: &str,
    model: &str,
) -> Result<bool, CallError> {
    if inner.hooks_cache.is_none() {
        return Ok(true);
    }
    let (mut store, instance) = inner.checkout_hooks_cache(CallKind::Turn)?;
    let out = instance
        .lca_ext_hook_cache_warming()
        .call_on_cache_warming_decision(&mut store, provider, model)
        .map_err(|err| inner.classify(err))?;
    inner.checkin_hooks_cache(store, instance);
    Ok(out.warm)
}

pub(super) fn trust_work(
    inner: &Inner,
    cwd: &str,
) -> Result<(lca_protocol::TrustVote, bool), CallError> {
    if inner.hooks_trust.is_none() {
        return Ok((lca_protocol::TrustVote::Undecided, false));
    }
    let (mut store, instance) = inner.checkout_hooks_trust(CallKind::Turn)?;
    let out = instance
        .lca_ext_hook_project_trust()
        .call_on_project_trust(&mut store, cwd)
        .map_err(|err| inner.classify(err))?;
    inner.checkin_hooks_trust(store, instance);
    Ok((lca_protocol::TrustVote::parse(&out.trusted), out.remember))
}

#[cfg(test)]
mod output_schema_tests {
    //! Gh #353 (ADR-0053): the declaration's two reads (typed field, extra-key
    //! fallback) and the malformed-declaration refusal. These are unit rows
    //! because the functions are the *only* place the schema text is parsed, and
    //! the behavioural wiring through both crossings is covered in
    //! `tests/output_schema_353.rs`.

    use super::{output_schema_of, validate_structured_result};

    fn extras(pairs: &[(&str, &str)]) -> std::collections::BTreeMap<String, String> {
        pairs
            .iter()
            .map(|(key, value)| (key.to_string(), value.to_string()))
            .collect()
    }

    const SCHEMA: &str = r#"{"type":"object","properties":{"answer":{"type":"integer"}}}"#;

    // Verifies: gh #353 row 4 - a guest that declares the schema **only** in its
    // schema extras still gets its result validated. This is the compatibility
    // read, and its removal condition is "#581's pattern": no in-tree guest needs
    // it (`tests/regressions/353-*` scans for the key).
    #[test]
    fn the_extras_key_is_read_when_the_typed_field_is_absent() {
        let declared = output_schema_of("legacy", None, &extras(&[("output-schema", SCHEMA)]))
            .expect("extras-only declaration reads");
        let schema = declared.expect("a schema came back");
        assert!(schema.to_string().contains("answer"), "{schema}");
    }

    // Verifies: gh #353 row 5 - the typed field **wins** when a guest declares
    // both. The two schemas disagree on purpose (`answer` is a string in the
    // extras copy), so the outcome says which one was used.
    #[test]
    fn the_typed_field_wins_over_the_extras_key() {
        let declared = output_schema_of(
            "both",
            Some(SCHEMA),
            &extras(&[(
                "output-schema",
                r#"{"type":"object","properties":{"answer":{"type":"string"}}}"#,
            )]),
        )
        .expect("reads")
        .expect("a schema came back");
        let mut result = lca_protocol::ToolResult::ok("c1", "text");
        result.extras.insert(
            "structured_content".to_string(),
            r#"{"answer":"text"}"#.to_string(),
        );
        let spec = lca_protocol::ToolSpec {
            name: "both".to_string(),
            description: String::new(),
            parameters: serde_json::json!({"type": "object"}),
            output_schema: Some(declared),
            exposure: lca_protocol::ToolExposure::Direct,
            namespace: None,
            annotations: None,
            extras: Default::default(),
        };
        validate_structured_result(Some(&spec), "both", &mut result);
        assert_eq!(
            result.status,
            lca_protocol::ToolResultStatus::Error,
            "the typed schema (integer) refused a string: {result:?}"
        );
    }

    // Verifies: gh #353 row 6 - malformed schema text is refused **where it is
    // read**, with copy that names the field and says what to do. A silent
    // "no schema" would look exactly like no declaration at all.
    #[test]
    fn a_malformed_typed_declaration_is_refused_with_copy() {
        let err = output_schema_of("report", Some("{ not json"), &Default::default())
            .expect_err("malformed text is an error");
        let text = err.to_string();
        assert!(text.contains("tool `report`"), "{text}");
        assert!(text.contains("output-schema"), "{text}");
        assert!(text.contains("not valid JSON"), "{text}");
        assert!(text.contains("docs/extension-authoring.md"), "{text}");
    }

    // Verifies: gh #353 row 6's fallback half - a malformed declaration in the
    // **extras** key is refused too, not skipped in favour of "no schema".
    #[test]
    fn a_malformed_extras_declaration_is_refused_too() {
        let err = output_schema_of(
            "legacy",
            None,
            &extras(&[("output-schema", "\"unterminated")]),
        )
        .expect_err("malformed extras text is an error");
        assert!(err.to_string().contains("schema extras"), "{err}");
    }

    // Verifies: gh #353 - no declaration and no payload are both no-ops, so the
    // unchanged-behaviour half is a property of the function and not of a caller.
    #[test]
    fn no_declaration_reads_as_none() {
        assert!(
            output_schema_of("plain", None, &Default::default())
                .expect("no declaration is not an error")
                .is_none()
        );
    }

    #[test]
    fn a_payload_without_structured_content_is_never_validated() {
        let spec = lca_protocol::ToolSpec {
            name: "t".to_string(),
            description: String::new(),
            parameters: serde_json::json!({"type": "object"}),
            output_schema: Some(serde_json::json!({"type": "object"})),
            exposure: lca_protocol::ToolExposure::Direct,
            namespace: None,
            annotations: None,
            extras: Default::default(),
        };
        let mut result = lca_protocol::ToolResult::ok("c1", "just text");
        validate_structured_result(Some(&spec), "t", &mut result);
        assert_eq!(result.status, lca_protocol::ToolResultStatus::Ok);
        assert_eq!(result.content, "just text");
    }
}

#[cfg(test)]
mod turn_status_tests {
    //! Gh #149 (ADR-0054): the two turn-status conversions, case by case. The
    //! settle half is observable through the fixture's echo
    //! (`conformance_diff::hooks`), but `post-turn-end` hands the status to a world
    //! whose exports return nothing, so this is where that mapping is pinned: a
    //! flipped arm is a wrong answer no row outside this file could see.

    use lca_protocol::TurnStatus;

    #[test]
    fn the_hooks_crossing_maps_both_turn_status_cases() {
        use lca_ext_abi::host::hooks::lca::ext::types::TurnStatus as W;
        assert!(matches!(super::to_wit_turn_status(TurnStatus::Ok), W::Ok));
        assert!(matches!(
            super::to_wit_turn_status(TurnStatus::Error),
            W::Error
        ));
    }

    #[test]
    fn the_settle_crossing_maps_both_turn_status_cases() {
        use lca_ext_abi::host::hooks_settle::lca::ext::types::TurnStatus as W;
        assert!(matches!(
            super::to_settle_turn_status(TurnStatus::Ok),
            W::Ok
        ));
        assert!(matches!(
            super::to_settle_turn_status(TurnStatus::Error),
            W::Error
        ));
    }

    /// The two cases are **not** the same answer: a mapping that sent both to one
    /// variant would pass a per-case row written as `matches!` on a wildcard.
    #[test]
    fn the_two_turn_status_cases_are_distinct() {
        use lca_ext_abi::host::hooks_settle::lca::ext::types::TurnStatus as W;
        assert_ne!(
            super::to_settle_turn_status(TurnStatus::Ok),
            super::to_settle_turn_status(TurnStatus::Error)
        );
        let _ = W::Ok;
    }
}
