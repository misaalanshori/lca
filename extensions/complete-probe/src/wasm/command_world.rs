//! The `command` world's half of the completion probe: `get-spec` declares the
//! candidate list, `run` writes the side-effect marker on `touch`.

wit_bindgen::generate!({
    path: "../../wit",
    world: "command",
    export_macro_name: "export_complete_probe_command",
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
use lca::host::fs;

struct CommandComponent;

impl SpecGuest for CommandComponent {
    fn get_spec() -> Spec {
        let leaf = crate::command_leaf();
        let completion = match leaf.completion {
            lca_protocol::Completion::None => Completion::None,
            lca_protocol::Completion::File => Completion::File,
            lca_protocol::Completion::List(items) => Completion::Candidates(items),
        };
        Spec {
            name: leaf.name,
            hint: leaf.hint,
            completion,
            extras: Vec::new(),
        }
    }
}

impl InvokeGuest for CommandComponent {
    fn run(argument: String) -> Vec<Effect> {
        match argument.as_str() {
            "touch" => match fs::write("workspace", crate::SIDE_EFFECT_FILE, b"ran") {
                Ok(()) => vec![Effect::ShowWidget("ran".to_string())],
                Err(_) => vec![Effect::ShowWidget("write failed".to_string())],
            },
            _ => vec![Effect::ShowWidget("listed".to_string())],
        }
    }
}

export_complete_probe_command!(CommandComponent);
