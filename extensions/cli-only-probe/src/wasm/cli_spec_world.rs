//! The optional `cli-spec` export: the only source of this extension's verb.

wit_bindgen::generate!({
    path: "../../wit",
    world: "cli-verb",
    export_macro_name: "export_cli_only_probe_spec",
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

export_cli_only_probe_spec!(CliSpecComponent);
