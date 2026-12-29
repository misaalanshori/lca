//! The tool-catalog world's calls (gh #77): discovery and dispatch for a
//! multi-tool suite. Split from `tool_hooks.rs` at gate 11's ceiling (gh #769).

use super::*;
use crate::tool_hooks::{output_schema_of, validate_structured_result};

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
    // Gh #769 part 5: answer from the declared specs while a call owns the
    // exclusive gate; wait only when nothing has been declared yet.
    let _pass = if inner.gate.is_some() {
        match crate::exclusive::try_enter(inner) {
            Some(pass) => Some(pass),
            None => {
                let declared = lock(&inner.declared_specs);
                if !declared.is_empty() {
                    let mut specs: Vec<ToolSpec> = declared.values().cloned().collect();
                    specs.sort_by(|a, b| a.name.cmp(&b.name));
                    return Ok(specs);
                }
                drop(declared);
                crate::exclusive::enter(inner)?
            }
        }
    } else {
        None
    };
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
    let _pass = crate::exclusive::enter(inner)?;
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
