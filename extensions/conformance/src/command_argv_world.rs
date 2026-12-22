//! The optional `command-argv` half of the conformance guest (gh #171
//! slice 6): same shared command logic as the `command` world, driven by the
//! raw argv words instead of one joined string.

wit_bindgen::generate!({
    path: "../../wit",
    world: "command-argv-verb",
    export_macro_name: "export_conformance_command_argv",
});

use exports::lca::ext::command_argv::{Effect, Guest as ArgvGuest};

/// One command plan in this companion world's generated effect copy.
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

struct CommandArgvComponent;

impl ArgvGuest for CommandArgvComponent {
    fn invoke_argv(args: Vec<String>) -> Vec<Effect> {
        wit_effects(crate::invoke_command_argv(&args))
    }
}

export_conformance_command_argv!(CommandArgvComponent);
