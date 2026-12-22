//! The autocomplete chain's construction, split from `chat_commands.rs` (the
//! 1,200-line ceiling, gh #408).
//!
//! One place builds the provider the prompt editor uses: the built-in provider
//! (command names, their arguments, file paths) with the first-party trigger wrapped
//! over it. Keeping it here rather than beside the command language makes the
//! decorator's shape legible — the thing that owns `/` and `@` is constructed, then
//! a trigger is registered over it.

use std::sync::Arc;

use lca_tui::widgets::autocomplete::trigger::TriggerChain;
use lca_tui::widgets::autocomplete::{
    ArgumentCompletions, AutocompleteItem, CombinedAutocompleteProvider, Origin, OriginScope,
    SlashCommand,
};

use crate::state::UiOptions;

/// Build the autocomplete chain: the built-in provider (commands, arguments, paths)
/// with the first-party `#`-issue trigger wrapped over it (gh #408).
///
/// The trigger is registered *outside* the built-in provider, so the inner provider
/// keeps owning `/`, `@`, and paths by construction — a decorator cannot shadow a
/// token it never sees first.
pub(crate) fn provider_for(options: &UiOptions) -> TriggerChain {
    let inner = Arc::new(inner_provider_for(options));
    let mut chain = TriggerChain::new(inner, std::time::Duration::from_secs(3));
    // Gh #408: the failure to register would be a programming error, not a user
    // condition — `#` is a legal trigger by construction. Recording it as a notice
    // would be noise, so the `Result` is consumed and the chain stays valid either
    // way (an unregistered trigger simply delegates).
    let _ = chain.register(
        "#",
        "issues",
        Arc::new(crate::autocomplete_issues::IssueQuery::new(
            options.workspace.clone(),
        )),
    );
    // Gh #408: enabled extensions that declared `autocomplete-trigger`. They
    // register after the built-in provider, so an extension that claims `#`
    // replaces the in-process issue trigger by the chain's documented
    // duplicate-prefix rule; every prefix was validated by the host adapter.
    for trigger in &options.hooks.autocomplete_triggers {
        let _ = chain.register(
            &trigger.prefix,
            trigger.origin.clone(),
            Arc::clone(&trigger.query),
        );
    }
    chain
}

/// Where a host-supplied command name came from (gh #386 gap 1b).
///
/// `UiOptions::slash_commands` is a `Vec<String>` (a host-facing list), so the
/// provenance has to be recovered from the *name*, and this is the one place
/// that does it. The vocabulary is the name shapes the host already produces:
///
/// - `/skill:<name>` - a skill's own row (`lca-cli`'s `slash_commands`).
/// - `<ext>.login` / `<ext>.logout` / `<ext>.usage` - a provider extension's
///   identity command (`lca-core`'s auto-namespacing, ADR-0012). The suffix is
///   the `Origin::Extension` name.
/// - everything else - a built-in command.
///
/// Recovering it here rather than widening `UiOptions` keeps the change out of
/// `lca-cli` (this cycle's file boundary) and keeps the *spelling* in
/// `Origin::tag`, where the renderer already asks for it.
#[must_use]
pub fn origin_for_command(name: &str) -> Origin {
    if name.starts_with("skill:") {
        return Origin::Skill;
    }
    for suffix in [".login", ".logout", ".usage"] {
        if let Some(extension) = name.strip_suffix(suffix)
            && !extension.is_empty()
            && !extension.contains(':')
        {
            return Origin::Extension(extension.to_string());
        }
    }
    Origin::Builtin
}

/// The documented one-line description for a built-in slash command (the same
/// `/help` table the help screen reads), so the `/` popup carries descriptions
/// like pi instead of bare names. Dynamic extension commands have no entry and
/// stay description-less unless their own spec supplies one.
fn builtin_popup_description(name: &str) -> Option<String> {
    if name.starts_with("skill:") {
        return Some("load this skill".to_string());
    }
    let help = crate::command_help_table::command_help(&format!("/{name}"));
    (!help.is_empty()).then(|| help.to_string())
}

/// The argument hint for the handful of built-ins that document one (`<id>`,
/// `<level>`, `<provider>`), matching the hint column pi's popup shows.
fn builtin_argument_hint(name: &str) -> Option<String> {
    match name {
        "model" => Some("<id>".to_string()),
        "thinking" => Some("<level>".to_string()),
        "login" => Some("<provider>".to_string()),
        _ => None,
    }
}

/// The built-in provider: command names, their arguments, and file paths.
fn inner_provider_for(options: &UiOptions) -> CombinedAutocompleteProvider {
    let models = options.models.clone();
    let providers: Vec<String> = options
        .slash_commands
        .iter()
        .filter_map(|c| c.strip_prefix('/'))
        .filter_map(|c| c.strip_suffix(".login"))
        .map(str::to_string)
        .collect();
    // A command is offered once (gh #408): the host's list legitimately repeats a
    // name - it inserts the interface commands explicitly and also derives them from
    // its dispatch table - and two identical popup rows is a defect a reader sees.
    // First occurrence wins, because the host's order is deliberate (interface
    // commands lead).
    let mut seen = std::collections::HashSet::new();
    // Gh #123: a command's own spec decides how its argument completes. The map is
    // the host's snapshot of the registry's table, so it costs a lookup per command
    // rather than a guest call per keystroke.
    let spec_completions = options.command_completions.clone();
    let workspace = options.workspace.clone();
    let mut commands: Vec<SlashCommand> = options
        .slash_commands
        .iter()
        .filter(|command| {
            let name = command.strip_prefix('/').unwrap_or(command);
            seen.insert(name.to_string())
        })
        .map(|command| {
            let name = command.strip_prefix('/').unwrap_or(command).to_string();
            let argument_completions: Option<ArgumentCompletions> = match name.as_str() {
                "model" => {
                    let models = models.clone();
                    Some(Arc::new(move |prefix: &str| {
                        models
                            .iter()
                            .filter(|entry| entry.id.starts_with(prefix))
                            .map(|entry| AutocompleteItem {
                                // The insert is the raw id; only the menu
                                // row shows the label (G2).
                                value: entry.id.clone(),
                                label: entry.label.clone(),
                                description: None,
                                // A model id the active provider offers: the
                                // agent's own vocabulary, not an extension's row.
                                origin: Origin::Builtin,
                                dim: false,
                            })
                            .collect()
                    }))
                }
                "login" => {
                    let providers = providers.clone();
                    Some(Arc::new(move |prefix: &str| {
                        providers
                            .iter()
                            .filter(|p| p.starts_with(prefix))
                            .map(|p| AutocompleteItem {
                                value: p.clone(),
                                label: p.clone(),
                                description: None,
                                // A provider name from the host's own list.
                                origin: Origin::Builtin,
                                dim: false,
                            })
                            .collect()
                    }))
                }
                // The command's own typed completion (gh #123), when it declared
                // one. Nothing here for a command that declared `none`, which is
                // also what the editor did before the field existed.
                _ => match spec_completions.get(&name) {
                    Some(lca_protocol::Completion::File) => {
                        let base = workspace.clone();
                        Some(Arc::new(move |prefix: &str| {
                            lca_tui::widgets::autocomplete::file_completions(prefix, &base)
                        }))
                    }
                    Some(lca_protocol::Completion::List(items)) => {
                        let items = items.clone();
                        let owner = name.split('.').next().unwrap_or(&name).to_string();
                        Some(Arc::new(move |prefix: &str| {
                            items
                                .iter()
                                .filter(|candidate| candidate.starts_with(prefix))
                                .map(|candidate| AutocompleteItem {
                                    // The insert is the candidate itself; the row
                                    // shows the same text, because an extension's
                                    // candidate is its own vocabulary.
                                    value: candidate.clone(),
                                    label: candidate.clone(),
                                    description: None,
                                    origin: Origin::Extension(owner.clone()),
                                    dim: false,
                                })
                                .collect()
                        }))
                    }
                    // `none`, or a command the table no longer holds.
                    _ => None,
                },
            };
            let description = builtin_popup_description(&name);
            let argument_hint = builtin_argument_hint(&name);
            SlashCommand {
                origin: origin_for_command(&name),
                name,
                description,
                argument_hint,
                argument_completions,
            }
        })
        .collect();
    // Gh #58: templates complete with their description and hint.
    if let Some(templates) = options.hooks.prompt_templates.as_ref() {
        for template in templates() {
            if !commands.iter().any(|c| c.name == template.name) {
                commands.push(SlashCommand {
                    // A prompt template is its own kind, and the host does not
                    // say which scope supplied it through this list - so the
                    // user scope is the honest report (a project template is
                    // not distinguishable by name) and the report names it.
                    origin: Origin::PromptTemplate {
                        scope: OriginScope::User,
                    },
                    name: template.name,
                    description: (!template.description.is_empty()).then_some(template.description),
                    argument_hint: (!template.argument_hint.is_empty())
                        .then_some(template.argument_hint),
                    argument_completions: None,
                });
            }
        }
    }
    CombinedAutocompleteProvider::new(commands, options.workspace.clone())
}
