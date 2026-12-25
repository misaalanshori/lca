//! The `command` world's half of the probe: it declares the registered verb
//! name (`probe` → `cli-probe.probe`) and answers the interactive slash route.

wit_bindgen::generate!({
    path: "../../wit",
    world: "command",
    export_macro_name: "export_cli_probe_command",
    with: {
        "lca:host/ui-dialogs@0.7.0": generate,
        "lca:host/session-turns@0.7.0": generate,
        "lca:host/types@0.7.0": generate,
        "lca:host/completion@0.7.0": generate,
        "lca:host/fs@0.7.0": generate,
        "lca:host/state@0.7.0": generate,
        "lca:host/session-control@0.7.0": generate,
        "lca:host/net@0.7.0": generate,
        // Gh #168 slice 3: the command world's additive credentials import.
        "lca:host/credentials@0.7.0": generate,
        "lca:host/trust@0.7.0": generate,
        "lca:host/log@0.7.0": generate,
    },
});

use exports::lca::ext::command_spec::{Completion, Guest as SpecGuest, Spec};
use exports::lca::ext::invoke::{Effect, Guest as InvokeGuest};

fn wit_completion(completion: lca_protocol::Completion) -> Completion {
    match completion {
        lca_protocol::Completion::None => Completion::None,
        lca_protocol::Completion::File => Completion::File,
        lca_protocol::Completion::List(items) => Completion::Candidates(items),
    }
}

struct CommandComponent;

impl SpecGuest for CommandComponent {
    fn get_spec() -> Spec {
        let leaf = crate::command_leaf();
        Spec {
            name: leaf.name,
            hint: leaf.hint,
            completion: wit_completion(leaf.completion),
            extras: Vec::new(),
        }
    }
}

impl InvokeGuest for CommandComponent {
    fn run(_argument: String) -> Vec<Effect> {
        vec![Effect::ShowWidget(crate::command_notice())]
    }
}

export_cli_probe_command!(CommandComponent);
