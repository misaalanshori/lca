//! `lca <extension>.<command> [args...]`: the CLI delegation slice of gh #171.
//!
//! An unrecognised CLI verb shaped like a registered extension command runs
//! that extension's `command` world in the same registry table the slash
//! route uses (`ExtensionRegistry::command_names` / `invoke_command`). The
//! design and its two named limits live in `docs/usage.md` and
//! `docs/extension-authoring.md`:
//!
//! - **Why the split is before clap.** Clap's `external_subcommand` fallback
//!   never fires while the parent has a positional (`messages`, #109): clap's
//!   parser gives positionals priority, so `lca fix it` must stay a message.
//!   The split therefore happens in [`split_external`] before clap, using
//!   clap's own derived command metadata (no duplicated flag table, no disk
//!   I/O), and only for the reserved namespaced shape (`<extension>.<leaf>`).
//! - **What argv becomes.** The `command` world's `invoke.run` takes one
//!   `argument: string`, not an argv list, so the words after the verb are
//!   joined with single spaces and delivered as that argument. Word
//!   boundaries are not preserved across embedded spaces; flags after the
//!   verb are part of the argument (there is no per-verb `--help`).
//! - **What effects can run.** A CLI call has no editor or session, so
//!   `show-widget` prints to stdout and `none` does nothing; every other
//!   effect is refused by name (exit 2), telling the reader to run the slash
//!   form in the interface.

use std::ffi::OsString;
use std::path::Path;
use std::sync::{Arc, Mutex};

use clap::CommandFactory;
use lca_protocol::CommandEffect;

use crate::{Cli, CliFlags, exit, lock};

/// The most effects one command's plan may apply, matching the interface's
/// command executor (`lca-ui/src/chat_ext_commands.rs`): the plan is
/// guest-authored data and one CLI call must not print ten thousand lines.
const MAX_EFFECTS: usize = 32;

/// Whether a bare token has the namespaced shape the CLI reserves for
/// extension commands: `<extension>.<command>`, where the extension half
/// matches the manifest-name grammar (`^[a-z][a-z0-9]*(-[a-z0-9]+)*$`).
///
/// The grammar keeps ordinary first words with a dot for another reason
/// (`Cargo.toml`) out of the reserved namespace; a lowercase dotted word
/// (`foo.rs`) still looks like a verb and is refused by name - pass it with
/// `-p` or after `--` to send it as a message.
pub(crate) fn is_command_verb(token: &str) -> bool {
    let Some((extension, command)) = token.split_once('.') else {
        return false;
    };
    let valid_command = command.starts_with(|c: char| c.is_ascii_alphanumeric())
        && command
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.'));
    if !valid_command {
        return false;
    }
    let mut parts = extension.split('-');
    let first = parts.next().unwrap_or("");
    let valid_first = first.starts_with(|c: char| c.is_ascii_lowercase())
        && first
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit());
    valid_first
        && parts.all(|part| {
            !part.is_empty()
                && part
                    .chars()
                    .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit())
        })
}

/// The index of the namespaced extension verb in `argv` (which includes
/// argv[0]), when the first bare argument is one.
///
/// Walks the derived clap command's own argument metadata so `-p <value>`,
/// `--flag=value`, short clusters and `--` behave exactly as clap's parser
/// does; flags before the verb stay lca's, and everything from the verb on is
/// returned raw by the caller. `None` sends the whole line through clap
/// unchanged - which is the path every built-in subcommand and every ordinary
/// message takes, reading no extension state.
pub(crate) fn split_external(argv: &[OsString]) -> Option<usize> {
    if argv.len() < 2 {
        return None;
    }
    let cmd = <Cli as CommandFactory>::command();
    let mut index = 1usize;
    while index < argv.len() {
        let token = argv[index].to_str()?;
        if token == "--" {
            // The escape says "the rest is positional messages"; a dotted
            // word after it stays a message, as it does for `-p`.
            return None;
        }
        if let Some(long) = token.strip_prefix("--") {
            let (name, attached) = match long.split_once('=') {
                Some((name, _)) => (name, true),
                None => (long, false),
            };
            let arg = cmd.get_arguments().find(|arg| {
                arg.get_long() == Some(name)
                    || arg
                        .get_all_aliases()
                        .is_some_and(|aliases| aliases.contains(&name))
            })?;
            let skip = !attached && consumes_next(arg, argv.get(index + 1));
            index += 1 + usize::from(skip);
            continue;
        }
        if token.len() > 1 && token.starts_with('-') {
            let shorts = &token[1..];
            let mut skip_next = false;
            let mut offset = 0usize;
            while let Some(ch) = shorts[offset..].chars().next() {
                let arg = cmd
                    .get_arguments()
                    .find(|arg| arg.get_short() == Some(ch))?;
                offset += ch.len_utf8();
                if !arg.get_action().takes_values() {
                    continue;
                }
                // An attached value consumes the rest of the cluster.
                if offset < shorts.len() {
                    break;
                }
                skip_next = consumes_next(arg, argv.get(index + 1));
                break;
            }
            index += 1 + usize::from(skip_next);
            continue;
        }
        let known_subcommand = cmd.get_subcommands().any(|sub| {
            sub.get_name() == token || sub.get_all_aliases().any(|alias| alias == token)
        });
        if known_subcommand {
            return None;
        }
        return is_command_verb(token).then_some(index);
    }
    None
}

/// Whether the flag at `argv[index]` eats the next token as its value, the
/// way clap's parser will: a required value always does (a missing or
/// flag-shaped one is reported by the prefix parse), an optional value
/// (`-p`, `-r`, `--list-models`) only when the next token is not flag-shaped.
fn consumes_next(arg: &clap::Arg, next: Option<&OsString>) -> bool {
    if !arg.get_action().takes_values() {
        return false;
    }
    let Some(next) = next.and_then(|token| token.to_str()) else {
        return false;
    };
    if arg
        .get_num_args()
        .is_some_and(|range| range.min_values() == 0)
    {
        !next.starts_with('-')
    } else {
        true
    }
}

/// What an external CLI verb resolved to in the registry's command table.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Resolution {
    /// A registered extension command.
    Command {
        /// The declaring extension: the prefix before the first `.`
        /// (extension names cannot contain one); empty only for a bare
        /// built-in-slot name, which the CLI's shape gate never routes here.
        extension: String,
        /// The command's own name: what its `command-spec` declared.
        command: String,
        /// The registered full name - the same key the slash route invokes.
        full: String,
    },
    /// No registered command has that name.
    Unknown {
        /// The verb as typed.
        verb: String,
        /// Every registered command name, sorted (the refusal's list).
        available: Vec<String>,
    },
}

/// Resolve one external verb against the registry's command names.
///
/// A pure lookup over the table the slash route already reads: the caller
/// collects `command_names()` on the external path only, so a built-in
/// subcommand never pays for it. The table keys are `<extension>.<leaf>` for
/// a command world and `<extension>.<op>` for a provider's identity exports,
/// so one name shape reaches both.
pub fn resolve(verb: &str, commands: &[String]) -> Resolution {
    if !commands.iter().any(|name| name == verb) {
        return Resolution::Unknown {
            verb: verb.to_string(),
            available: commands.to_vec(),
        };
    }
    match verb.split_once('.') {
        Some((extension, command)) => Resolution::Command {
            extension: extension.to_string(),
            command: command.to_string(),
            full: verb.to_string(),
        },
        None => Resolution::Command {
            extension: String::new(),
            command: verb.to_string(),
            full: verb.to_string(),
        },
    }
}

/// The short usage `lca <verb> --help` prints from a `cli-spec` export
/// (gh #171 slice 3): one usage line naming the verb and its hint, plus the
/// one-line description when present. Extension-authored text is sanitized
/// so an escape sequence cannot reach the terminal.
pub fn usage(verb: &str, spec: &lca_protocol::CliSpec) -> String {
    let hint = lca_ui::sanitize_text(&spec.hint);
    let hint = hint.trim();
    let mut out = if hint.is_empty() {
        format!("Usage: lca {verb}")
    } else {
        format!("Usage: lca {verb} {hint}")
    };
    if let Some(description) = spec.description.as_deref() {
        let description = lca_ui::sanitize_text(description);
        let description = description.trim();
        if !description.is_empty() {
            out.push('\n');
            out.push_str(description);
        }
    }
    out
}

/// The refusal sentence for an unknown verb: names the verb, lists the
/// commands that do exist (or says none are installed), and points at
/// `lca --help` for the built-ins the external lookup does not cover.
pub fn refusal(verb: &str, available: &[String]) -> String {
    let list = if available.is_empty() {
        "no extension commands are installed".to_string()
    } else {
        format!("installed extension commands: {}", available.join(", "))
    };
    format!("no such command `{verb}`; {list}; run `lca --help` for built-in commands")
}

/// What a CLI-only registry setup produced: the assembled registry plus the
/// notices the external-verb path prints. The completion query reuses the
/// same setup and drops the notices so shell output stays clean.
pub(crate) struct CliRegistry {
    /// The assembled extension registry.
    pub registry: lca_core::ExtensionRegistry,
    /// The permission-mode banner, when one applies.
    pub banner: Option<&'static str>,
    /// Non-fatal load warnings.
    pub warnings: Vec<String>,
}

/// Assemble the extension registry the way an external CLI verb (and the
/// completion query) does: no session exists, so the system temp dir, the
/// headless deny prompt, and the same grant/config/trust resolution.
pub(crate) fn assemble_for_cli(
    cwd: &Path,
    flags: &CliFlags,
    yolo: bool,
    allow_host: &[String],
) -> Result<CliRegistry, i32> {
    let data = crate::data_dir();
    let grants = match lca_permissions::GrantStore::open(&data.join("grants.json")) {
        Ok(grants) => Arc::new(Mutex::new(grants)),
        Err(err) => {
            eprintln!("error: cannot open the grant store: {err}");
            return Err(exit::INTERNAL);
        }
    };
    // Gh #29 (QA-004): `--allow-host` is a per-run grant on every CLI surface,
    // so a command whose world calls `completion` gets the host the caller
    // named. The grant is session-scoped in this freshly opened store, never
    // written back.
    for host in allow_host {
        if let Err(err) = lock(&grants).attach_session_net_pattern(cwd, host) {
            eprintln!("error: {err}");
            return Err(exit::USAGE);
        }
    }
    let trust_default = crate::trust_default_fallback();
    crate::apply_startup_trust(&mut lock(&grants), cwd, flags, &trust_default);
    let config = match crate::load_config_flags(cwd, &lock(&grants), true, yolo, flags) {
        Ok(config) => config,
        Err(err) => {
            eprintln!("error: {err}");
            return Err(exit::USAGE);
        }
    };
    let banner = crate::apply_permission_mode(&config, &mut lock(&grants));
    // No session exists for a management verb: the system temp dir, as
    // `--list-models` passes. Dialogs and permission prompts have nobody to
    // ask, so the headless prompt denies instead of hanging.
    let shared_prompt = lca_permissions::SharedPrompt::default();
    shared_prompt.set(Arc::new(Mutex::new(crate::HeadlessPrompt::default())));
    let stats: lca_ext_native::StatsSource = Arc::new(String::new);
    let (registry, _mcp, warnings) = crate::registry::assemble(
        cwd,
        &config,
        shared_prompt,
        lca_permissions::SharedDialogs::default(),
        lca_protocol::ui::SharedUiHost::default(),
        &grants,
        stats,
        &lca_protocol::temp_root(),
        flags,
        None,
        &std::collections::BTreeMap::new(),
    );
    Ok(CliRegistry {
        registry,
        banner,
        warnings,
    })
}

/// Run one external verb: assemble the registry, resolve the verb against its
/// command table, invoke it with the joined argv, and print the plan's
/// output. Returns the process exit code.
pub(crate) fn run(
    verb: &str,
    argv: &[String],
    cwd: &Path,
    flags: &CliFlags,
    yolo: bool,
    allow_host: &[String],
) -> i32 {
    let assembled = match assemble_for_cli(cwd, flags, yolo, allow_host) {
        Ok(assembled) => assembled,
        Err(code) => return code,
    };
    if let Some(banner) = assembled.banner {
        eprintln!("{banner}");
    }
    for warning in assembled.warnings {
        eprintln!("{warning}");
    }
    let registry = assembled.registry;
    let names = registry.command_names();
    match resolve(verb, &names) {
        Resolution::Unknown { verb, available } => {
            eprintln!("error: {}", refusal(&verb, &available));
            exit::USAGE
        }
        Resolution::Command {
            extension, full, ..
        } => {
            let Some(handle) = registry.command_handle(&full) else {
                let message = if extension.is_empty() {
                    format!("command `{full}` is not enabled")
                } else {
                    format!(
                        "command `{full}` is disabled because `{extension}` is disabled; enable it with `lca ext enable {extension}`"
                    )
                };
                eprintln!("error: {message}");
                return exit::USAGE;
            };
            // Gh #171 slice 3: per-verb `--help` from the optional `cli-spec`
            // export. Only when `--help`/`-h` is the SOLE word after the verb;
            // any other word keeps it an argv word (slice 2) or the joined
            // argument (slice 1), and no guest run is invoked here.
            if argv.len() == 1
                && matches!(argv[0].as_str(), "--help" | "-h")
                && let Some(spec) = registry.cli_spec(&full)
            {
                println!("{}", usage(&full, &spec));
                return exit::OK;
            }
            // Gh #171 slice 2: the `cli` world is the command entry point when
            // the extension declares it (cli wins over the `command` world for
            // `lca <verb>`, while the slash command still uses `command`). It
            // receives the real argv tail - the verb at argv[0], then the
            // words with their boundaries kept - and its exit status is ours.
            if handle.worlds().contains(&lca_ext_abi::World::Cli) {
                let mut cli_argv = Vec::with_capacity(argv.len() + 1);
                cli_argv.push(full);
                cli_argv.extend(argv.iter().cloned());
                return match handle.run_cli(&cli_argv) {
                    Ok(code) => code,
                    Err(err) => {
                        match err {
                            lca_protocol::DispatchError::Failed(message) => {
                                eprintln!("error: {message}");
                            }
                            other => eprintln!("error: {other}"),
                        }
                        // An extension failure (a guest trap, a disabled
                        // handle) is not a panic and not a guest-chosen code:
                        // the same non-zero code headless uses for an abort.
                        exit::ABORTED
                    }
                };
            }
            // Gh #171 slice 6: a `command-argv` guest receives the raw words
            // with boundaries kept; a slice-1 guest falls back to the joined
            // single string (documented in docs/usage.md).
            let argument = argv.join(" ");
            match registry.invoke_command_argv(&full, &argument, argv) {
                Some(effects) => run_effects(&full, effects),
                None => {
                    eprintln!("error: command `{full}` is not enabled");
                    exit::USAGE
                }
            }
        }
    }
}

/// Print a command's ordered plan for a CLI caller: `show-widget` on stdout,
/// `none` silent, every interactive effect refused by name (exit 2).
fn run_effects(command: &str, effects: Vec<CommandEffect>) -> i32 {
    for (index, effect) in effects.into_iter().enumerate() {
        if index >= MAX_EFFECTS {
            eprintln!(
                "warning: the command returned more than {MAX_EFFECTS} actions; stopped there"
            );
            return exit::USAGE;
        }
        match effect {
            CommandEffect::ShowWidget(text) => println!("{}", lca_ui::sanitize_block(&text)),
            CommandEffect::None => {}
            other => {
                eprintln!(
                    "error: `{command}` returned `{}`, which needs the interactive interface; run `/{command}` there instead",
                    effect_name(&other)
                );
                return exit::USAGE;
            }
        }
    }
    exit::OK
}

/// The effect's name in the `command` world's vocabulary (the WIT cases).
fn effect_name(effect: &CommandEffect) -> &'static str {
    match effect {
        CommandEffect::InsertText(_) => "insert-text",
        CommandEffect::SubmitPrompt(_) => "submit-prompt",
        CommandEffect::SendMessage(_) => "send-message",
        CommandEffect::SwitchSession(_) => "switch-session",
        CommandEffect::SetModel(_) => "set-model",
        CommandEffect::Confirm(_) => "confirm",
        CommandEffect::ShowWidget(_) => "show-widget",
        CommandEffect::AttachImage { .. } => "attach-image",
        CommandEffect::None => "none",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Command;

    fn argv(args: &[&str]) -> Vec<OsString> {
        std::iter::once("lca")
            .chain(args.iter().copied())
            .map(OsString::from)
            .collect()
    }

    fn names(list: &[&str]) -> Vec<String> {
        list.iter().map(|name| (*name).to_string()).collect()
    }

    /// The words of `Command::External`, or a panic naming what was parsed.
    fn external_words(cli: &Cli) -> Vec<String> {
        match &cli.command {
            Some(Command::External(words)) => words.clone(),
            other => panic!("expected an external command, got {other:?}"),
        }
    }

    // Verifies: gh #171 - a namespaced first bare word splits off as the
    // external verb and every word after it travels raw (flags included).
    #[test]
    fn a_namespaced_first_word_is_split_off_as_the_external_verb() {
        let args = argv(&["conformance.probe", "chain", "--flag", "val"]);
        let index = split_external(&args).expect("a verb is found");
        assert_eq!(args[index].to_str(), Some("conformance.probe"));
        assert_eq!(
            args[index..]
                .iter()
                .filter_map(|token| token.to_str())
                .collect::<Vec<_>>(),
            vec!["conformance.probe", "chain", "--flag", "val"],
            "everything from the verb on is raw argv"
        );
    }

    // Verifies: gh #171 - a built-in subcommand stays with clap (`split_external`
    // returns None), so its parse and help are untouched and no registry is read.
    #[test]
    fn a_builtin_subcommand_stays_with_clap() {
        for args in [
            vec!["config"],
            vec!["resume", "abc"],
            vec!["ext", "list"],
            vec!["mcp", "list", "--json"],
            vec!["--yolo", "doctor"],
        ] {
            assert_eq!(
                split_external(&argv(&args)),
                None,
                "built-in {args:?} must not take the external path"
            );
        }
    }

    // Verifies: #109 (gh #171 keeps it) - a bare word that is not shaped like
    // a namespaced command stays a positional message, so `lca fix it` and
    // `lca zebracake` open the interface with that message.
    #[test]
    fn a_word_without_the_command_shape_stays_a_message() {
        assert_eq!(split_external(&argv(&["fix", "it"])), None);
        assert_eq!(split_external(&argv(&["zebracake"])), None);
        assert_eq!(split_external(&argv(&["-p", "one", "two"])), None);
        assert_eq!(split_external(&argv(&["Cargo.toml"])), None);
        let parsed = Cli::try_parse_from(argv(&["fix", "it"])).expect("parses");
        assert_eq!(parsed.messages, vec!["fix".to_string(), "it".to_string()]);
        assert!(parsed.command.is_none());
    }

    // Verifies: gh #171 - flags before the verb are lca's own and the verb
    // carries the rest; a dotted flag value (`-p conformance.probe`) is a
    // value, not a verb; and `--` keeps a dotted word a message.
    #[test]
    fn flags_before_the_verb_are_lcas_and_after_it_are_the_commands() {
        let parsed =
            Cli::try_parse_from(argv(&["--yolo", "conformance.probe", "--json"])).expect("parses");
        assert!(parsed.yolo, "--yolo before the verb is lca's flag");
        assert_eq!(
            external_words(&parsed),
            vec!["conformance.probe".to_string(), "--json".to_string()],
            "--json after the verb is the command's argv, not lca's flag"
        );
        let printed = Cli::try_parse_from(argv(&["-p", "conformance.probe"])).expect("parses");
        assert_eq!(printed.print.as_deref(), Some("conformance.probe"));
        assert!(printed.command.is_none());

        let escaped = Cli::try_parse_from(argv(&["--", "conformance.probe"])).expect("parses");
        assert_eq!(escaped.messages, vec!["conformance.probe".to_string()]);
        assert!(
            escaped.command.is_none(),
            "-- keeps the dotted word a message"
        );

        let short_cluster =
            Cli::try_parse_from(argv(&["-ca", "conformance.probe", "x"])).expect("parses");
        assert!(short_cluster.r#continue && short_cluster.approve);
        assert_eq!(
            external_words(&short_cluster),
            vec!["conformance.probe".to_string(), "x".to_string()]
        );
    }

    // Verifies: gh #171 - a registered full name resolves to its declaring
    // extension and command leaf (the slash route's own key); anything else
    // is an `Unknown` carrying the sorted list for the refusal.
    #[test]
    fn a_registered_verb_resolves_to_its_extension_and_command() {
        let available = names(&["conformance.probe", "formatter.formatter"]);
        assert_eq!(
            resolve("conformance.probe", &available),
            Resolution::Command {
                extension: "conformance".to_string(),
                command: "probe".to_string(),
                full: "conformance.probe".to_string(),
            }
        );
        assert_eq!(
            resolve("nobody.here", &available),
            Resolution::Unknown {
                verb: "nobody.here".to_string(),
                available,
            }
        );
    }

    // Verifies: gh #171 - the refusal names the verb, lists what exists (or
    // says none do), and points at the built-in help the lookup does not cover.
    #[test]
    fn the_refusal_names_what_exists_and_where_the_builtins_are() {
        let text = refusal(
            "mcp.nothere",
            &names(&["conformance.probe", "formatter.formatter"]),
        );
        assert!(text.contains("no such command `mcp.nothere`"), "{text}");
        assert!(
            text.contains("installed extension commands: conformance.probe, formatter.formatter"),
            "{text}"
        );
        assert!(
            text.contains("run `lca --help` for built-in commands"),
            "{text}"
        );
        let empty = refusal("mcp.nothere", &[]);
        assert!(
            empty.contains("no extension commands are installed"),
            "{empty}"
        );
    }

    // Verifies: gh #171 - the shape gate reserves lowercase `<extension>.<leaf>`
    // names only; uppercase file-like words and flag-shaped tokens never match.
    #[test]
    fn the_command_shape_is_the_namespaced_manifest_grammar() {
        for yes in [
            "conformance.probe",
            "openai-compatible.usage",
            "formatter.formatter",
        ] {
            assert!(is_command_verb(yes), "{yes} should be a verb shape");
        }
        for no in [
            "Cargo.toml",
            "fix",
            ".probe",
            "probe.",
            "foo-Bar.x",
            "--flag",
            "a.-x",
        ] {
            assert!(!is_command_verb(no), "{no} should not be a verb shape");
        }
    }
}
