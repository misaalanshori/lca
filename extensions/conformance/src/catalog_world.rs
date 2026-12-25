wit_bindgen::generate!({
    path: "../../wit",
    world: "tool-catalog",
    export_macro_name: "export_tool_catalog",
    with: {
        "lca:host/log@0.7.0": generate,
        "lca:host/fs@0.7.0": generate,
        "lca:host/process@0.7.0": generate,
        "lca:host/pty@0.7.0": generate,
        "lca:host/ui-dialogs@0.7.0": generate,
        "lca:host/resources@0.7.0": generate,
        "lca:host/state@0.7.0": generate,
        "lca:host/tools@0.7.0": generate,
        // Gh #645 phase 2: the world gained `net`, so this guest's list names it.
        "lca:host/net@0.7.0": generate,
        "lca:host/trust@0.7.0": generate,
    },
});

// Reuse the single-tool world's capability view: one guest, one host.
use crate::{mode_and_args, tool_world::GuestCap};
use exports::lca::ext::catalog::{Guest as CatalogGuest, ToolAnnotations, ToolNamespace, ToolSpec};
use exports::lca::ext::catalog_run::{Guest as RunGuest, ToolResult as WasmResult};
use lca::ext::types::ToolCall;

fn to_wit_spec(spec: &lca_protocol::ToolSpec) -> ToolSpec {
    ToolSpec {
        name: spec.name.clone(),
        description: spec.description.clone(),
        parameters: spec.parameters.to_string(),
        output_schema: spec.output_schema.as_ref().map(|schema| schema.to_string()),
        exposure: spec.exposure.as_str().to_string(),
        namespace: spec.namespace.as_ref().map(|namespace| ToolNamespace {
            name: namespace.name.clone(),
            description: namespace.description.clone(),
            instructions: namespace.instructions.clone(),
        }),
        annotations: spec
            .annotations
            .as_ref()
            .map(|annotations| ToolAnnotations {
                read_only_hint: annotations.read_only_hint,
                destructive_hint: annotations.destructive_hint,
                idempotent_hint: annotations.idempotent_hint,
                open_world_hint: annotations.open_world_hint,
            }),
        extras: spec
            .extras
            .iter()
            .map(|(key, value)| lca::ext::types::ExtraPair {
                key: key.clone(),
                value: value.clone(),
            })
            .collect(),
    }
}

pub struct CatalogComponent;

impl CatalogGuest for CatalogComponent {
    fn get_tools() -> Vec<ToolSpec> {
        crate::catalog_specs().iter().map(to_wit_spec).collect()
    }
}

impl RunGuest for CatalogComponent {
    fn run_tool(name: String, call: ToolCall) -> WasmResult {
        // Every suite tool dispatches through the same shared modes;
        // the name only matters for exposure, never behavior.
        let _ = name;
        let (mode, args) = mode_and_args(&call.arguments);
        if mode == "log" {
            lca::host::log::info(&"x".repeat(50_000));
        }
        let outcome = crate::run_tool_mode(
            &GuestCap,
            &call.call_id,
            call.parent.as_deref(),
            &mode,
            &args,
        );
        WasmResult {
            call_id: call.call_id,
            // Gh #149: the four-value status crosses as an enum, and every case
            // is mapped - the fixture's `status` mode is what lets a row prove
            // `denied` is not quietly reported as `error`.
            status: match crate::mode_status(&outcome) {
                lca_protocol::ToolResultStatus::Ok => lca::ext::types::ToolStatus::Ok,
                lca_protocol::ToolResultStatus::Error => lca::ext::types::ToolStatus::Error,
                lca_protocol::ToolResultStatus::Denied => lca::ext::types::ToolStatus::Denied,
                lca_protocol::ToolResultStatus::Timeout => lca::ext::types::ToolStatus::Timeout,
            },
            content: Some(outcome.text),
            truncated: false,
            images: Vec::new(),
            extras: outcome
                .extras
                .into_iter()
                .map(|(key, value)| lca::ext::types::ExtraPair { key, value })
                .collect(),
        }
    }
}

export_tool_catalog!(CatalogComponent);
