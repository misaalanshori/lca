//! The `command` world's half of the session-control probe: calls
//! `lca:host/session-control` and reports what came back as a widget line.

wit_bindgen::generate!({
    path: "../../wit",
    world: "command",
    export_macro_name: "export_session_control_probe",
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
use lca::host::session_control::{self, Error, SessionInfo};

struct CommandComponent;

fn optional(value: Option<String>) -> String {
    value.unwrap_or_else(|| "none".to_string())
}

fn info_report(info: SessionInfo) -> String {
    format!(
        "session-info: session-id={} provider={} model={} context-used={} context-limit={} turn-running={}",
        optional(info.session_id),
        optional(info.provider),
        optional(info.model),
        info.context_used
            .map_or_else(|| "none".to_string(), |value| value.to_string()),
        info.context_limit
            .map_or_else(|| "none".to_string(), |value| value.to_string()),
        info.turn_running,
    )
}

fn error_report(error: Error) -> String {
    match error {
        Error::NotGranted(detail) => format!("not-granted: {detail}"),
        Error::Invalid(detail) => format!("invalid: {detail}"),
        Error::Io(detail) => format!("io: {detail}"),
    }
}

fn result_line(label: &str, result: Result<(), Error>) -> String {
    match result {
        Ok(()) => format!("{label}: ok"),
        Err(error) => format!("{label}: {}", error_report(error)),
    }
}

fn probe(argument: &str) -> String {
    let trimmed = argument.trim();
    let (mode, rest) = trimmed
        .split_once(' ')
        .map_or((trimmed, ""), |(mode, rest)| (mode, rest.trim()));
    match mode {
        "" | "info" => info_report(session_control::get_session_info()),
        "submit" => {
            let text = if rest.is_empty() {
                "probe prompt"
            } else {
                rest
            };
            result_line("submit-prompt", session_control::submit_prompt(text))
        }
        "abort" => result_line("abort-turn", session_control::abort_turn()),
        "switch" => {
            if rest.is_empty() {
                "switch-session: invalid: a session id is required".to_string()
            } else {
                result_line("switch-session", session_control::switch_session(rest))
            }
        }
        "all" => {
            let (text, id) = rest
                .split_once(' ')
                .map_or((rest, ""), |(text, id)| (text, id.trim()));
            let text = if text.is_empty() {
                "probe prompt"
            } else {
                text
            };
            let mut lines = vec![
                info_report(session_control::get_session_info()),
                result_line("submit-prompt", session_control::submit_prompt(text)),
                result_line("abort-turn", session_control::abort_turn()),
            ];
            if id.is_empty() {
                lines.push("switch-session: skipped: no session id".to_string());
            } else {
                lines.push(result_line(
                    "switch-session",
                    session_control::switch_session(id),
                ));
            }
            lines.join("\n")
        }
        other => format!("unknown mode `{other}` (info|submit|abort|switch|all)"),
    }
}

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
        vec![Effect::ShowWidget(probe(&argument))]
    }
}

export_session_control_probe!(CommandComponent);
