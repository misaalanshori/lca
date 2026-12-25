//! WASM command delivery: the spec and a graceful decline. The
//! `command` world imports no `net` (link-time refusal by design), so
//! the sandboxed guest cannot reach the server — it says so in text,
//! and the native twin does the work.

wit_bindgen::generate!({
    path: "../../wit",
    world: "command",
    export_macro_name: "export_command",
    with: {
        "lca:host/ui-dialogs@0.7.0": generate,
        // Gh #354: the command world gained the turn feed plus the `completion`
        // and `fs` imports it never had; every world's `generate!` must map
        // exactly the imports it declares.
        "lca:host/session-turns@0.7.0": generate,
        "lca:host/types@0.7.0": generate,
        "lca:host/completion@0.7.0": generate,
        "lca:host/fs@0.7.0": generate,
        // Gh #634 slice 2: the bag a command writes and another world reads.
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

/// The typed completion in the WIT shape (gh #123). The case names differ only
/// where WIT's grammar forced them (`candidates`, because `list` is a keyword).
fn wit_completion(completion: lca_protocol::Completion) -> Completion {
    match completion {
        lca_protocol::Completion::None => Completion::None,
        lca_protocol::Completion::File => Completion::File,
        lca_protocol::Completion::List(items) => Completion::Candidates(items),
    }
}

/// One command's ordered plan, in the WIT shape (gh #123).
///
/// `AttachImage` is host-only (the built-in `/attach`); a guest never produces it,
/// so it is dropped rather than given an invented encoding.
fn wit_effects(effects: Vec<lca_protocol::CommandEffect>) -> Vec<Effect> {
    use lca_protocol::CommandEffect;
    effects
        .into_iter()
        .filter_map(|effect| match effect {
            CommandEffect::InsertText(text) => Some(Effect::InsertText(text)),
            CommandEffect::SubmitPrompt(text) => Some(Effect::SubmitPrompt(text)),
            CommandEffect::SendMessage(text) => Some(Effect::SendMessage(text)),
            CommandEffect::SwitchSession(id) => Some(Effect::SwitchSession(id)),
            CommandEffect::SetModel(id) => Some(Effect::SetModel(id)),
            CommandEffect::ShowWidget(text) => Some(Effect::ShowWidget(text)),
            CommandEffect::Confirm(prompt) => Some(Effect::Confirm(prompt)),
            CommandEffect::None => Some(Effect::None),
            CommandEffect::AttachImage { .. } => None,
        })
        .collect()
}

pub struct LlamaCommand;

impl SpecGuest for LlamaCommand {
    fn get_spec() -> Spec {
        let leaf = crate::command_spec();
        Spec {
            name: leaf.name,
            hint: leaf.hint,
            completion: wit_completion(leaf.completion),
            extras: Vec::new(),
        }
    }
}

impl InvokeGuest for LlamaCommand {
    fn run(_argument: String) -> Vec<Effect> {
        // The sandboxed guest's decline is its own text: the native helper takes a
        // capability handle it cannot have here (no `net` import), so the plan is one
        // notice rather than a call to the native path.
        vec![Effect::ShowWidget(
            "/llama needs the native delivery: the sandboxed command world cannot reach the local server"
                .to_string(),
        )]
    }
}

export_command!(LlamaCommand);
