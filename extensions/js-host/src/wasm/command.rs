//! The `command` world: one `/js` leaf that lists the registered dynamic JS
//! commands and invokes `/js <file>.<command> [args]` (gh #192 P3). Declares the
//! `dialogs` extra so the interface runs it off the loop thread and `ctx.ui`
//! can ask the host's dialogs.

#![allow(unsafe_code)] // generated wit-bindgen export shims.

wit_bindgen::generate!({
    path: "../../wit",
    world: "command",
    export_macro_name: "export_js_host_command",
    with: {
        "lca:host/ui-dialogs@0.7.0": generate,
        "lca:host/log@0.7.0": generate,
        "lca:host/trust@0.7.0": generate,
        "lca:host/session-turns@0.7.0": generate,
        "lca:host/completion@0.7.0": generate,
        "lca:host/fs@0.7.0": generate,
        "lca:host/state@0.7.0": generate,
        "lca:host/session-control@0.7.0": generate,
        "lca:host/net@0.7.0": generate,
        "lca:host/credentials@0.7.0": generate,
        "lca:host/types@0.7.0": generate,
    },
});

use exports::lca::ext::command_spec::{Completion, Guest as SpecGuest, Spec};
use exports::lca::ext::invoke::{Effect, Guest as InvokeGuest};
use lca::ext::types::ExtraPair;

use super::loader;

struct JsCommand;

impl SpecGuest for JsCommand {
    fn get_spec() -> Spec {
        let mut candidates = vec!["list".to_string()];
        for command in loader::commands() {
            if !candidates.contains(&command.key) {
                candidates.push(command.key);
            }
        }
        Spec {
            name: crate::factory::COMMAND_NAME.to_string(),
            hint: "list | <file>.<command> [args]".to_string(),
            completion: Completion::Candidates(candidates),
            extras: vec![ExtraPair {
                key: "dialogs".to_string(),
                value: "true".to_string(),
            }],
        }
    }
}

fn list_text() -> String {
    let commands = loader::commands();
    if commands.is_empty() {
        return "no JS commands registered; add a `.js` file under `.lca/extensions/js-host/` (trusted) or `~/.lca/private/js-host/`".to_string();
    }
    let mut lines = vec!["JS commands:".to_string()];
    for command in commands {
        if command.description.is_empty() {
            lines.push(format!("  /js {}", command.key));
        } else {
            lines.push(format!("  /js {} — {}", command.key, command.description));
        }
    }
    lines.join("\n")
}

impl InvokeGuest for JsCommand {
    fn run(argument: String) -> Vec<Effect> {
        let trimmed = argument.trim();
        if trimmed.is_empty() || trimmed == "list" || trimmed == "help" {
            return vec![Effect::ShowWidget(list_text())];
        }
        let (key, rest) = trimmed
            .split_once(char::is_whitespace)
            .map_or((trimmed, ""), |(key, rest)| (key, rest.trim()));
        match loader::invoke_command(key, rest) {
            Ok(text) if text.is_empty() => vec![Effect::None],
            Ok(text) => vec![Effect::ShowWidget(text)],
            Err(reason) => vec![Effect::ShowWidget(format!("js-host: {reason}"))],
        }
    }
}

export_js_host_command!(JsCommand);
