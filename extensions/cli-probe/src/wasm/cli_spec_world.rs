//! The optional `cli-spec` export (gh #171 slice 3): generates the
//! companion `cli-verb` world so the component exports `lca:ext/cli-spec`
//! alongside `wasi:cli/run`. The `cli` world above is unchanged, so a
//! slice-2 guest without this module still loads and runs.

wit_bindgen::generate!({
    path: "../../wit",
    world: "cli-verb",
    export_macro_name: "export_cli_probe_spec",
});

use exports::lca::ext::cli_spec::{Guest as SpecGuest, Spec};

struct CliSpecComponent;

impl SpecGuest for CliSpecComponent {
    fn get_spec() -> Spec {
        let spec = crate::cli_spec();
        Spec {
            name: spec.name,
            hint: spec.hint,
            description: spec.description,
        }
    }
}

export_cli_probe_spec!(CliSpecComponent);
