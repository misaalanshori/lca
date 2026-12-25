wit_bindgen::generate!({
    path: "../../wit",
    world: "command",
    export_macro_name: "export_command",
    with: {
        "lca:host/ui-dialogs@0.7.0": generate,
        // Gh #354: the world's three new imports, generated so the fixture can
        // call the feed from inside the sandbox.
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
use lca::host::session_turns;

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
pub(crate) fn wit_effects(effects: Vec<lca_protocol::CommandEffect>) -> Vec<Effect> {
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

pub struct CommandComponent;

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
    fn run(argument: String) -> Vec<Effect> {
        // Gh #354: the feed through the import; the native handle asks the same
        // engine directly, and the cross-mode row compares the two answers.
        let turns: Vec<(String, String)> = session_turns::get_recent_turns(u32::MAX)
            .into_iter()
            .map(|message| {
                let role = match message.role {
                    lca::host::types::MessageRole::System => "system",
                    lca::host::types::MessageRole::User => "user",
                    lca::host::types::MessageRole::Assistant => "assistant",
                    lca::host::types::MessageRole::Tool => "tool",
                };
                (role.to_string(), message.content)
            })
            .collect();
        // The plan is the fixture's own (gh #123): the same vocabulary the native
        // handle answers with, translated by the one helper below, so the two
        // delivery modes cannot drift.
        wit_effects(crate::invoke_command(&argument, &turns))
    }
}

export_command!(CommandComponent);
