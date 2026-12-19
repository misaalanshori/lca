//! The `autocomplete-trigger` world's conformance guest (gh #408).

wit_bindgen::generate!({
    path: "../../wit",
    world: "autocomplete-trigger",
    export_macro_name: "export_autocomplete_trigger",
    with: {
        "lca:host/log@0.7.0": generate,
        "lca:host/resources@0.7.0": generate,
        "lca:host/state@0.7.0": generate,
    },
});

use exports::lca::ext::autocomplete::{Guest as AutocompleteGuest, Row as WasmRow};

pub struct AutocompleteTriggerWasm;

impl AutocompleteGuest for AutocompleteTriggerWasm {
    fn get_triggers() -> Vec<String> {
        crate::autocomplete_trigger_shared::prefixes()
    }

    fn query(prefix: String, token: String) -> Result<Vec<WasmRow>, String> {
        crate::autocomplete_trigger_shared::query(&prefix, &token).map(|rows| {
            rows.into_iter()
                .map(|row| WasmRow {
                    value: row.value,
                    label: row.label,
                    description: row.description,
                })
                .collect()
        })
    }
}

export_autocomplete_trigger!(AutocompleteTriggerWasm);
