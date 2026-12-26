//! The session subcommands: `config`, `resume`, `fork`, `rename`,
//! `export`, and `session gc` (S3's ceiling split).
//!
//! **Gh #543 made this a directory without changing its path.** It was
//! `src/session_cmds.rs`; the routing vocabulary (`Route`, `Invocation`,
//! `SessionSelector`, `OutputMode`, `route`, `route_with`,
//! `check_flag_contradictions`, `resolve_session`) is still reached at
//! `lca_cli::session_cmds::<name>` because a `x.rs`/`x/mod.rs` file is the same
//! module. `export.rs` holds the export artifact and `session_maint.rs` (a
//! sibling module, unchanged) holds `gc`/`import`/`migrate`.

use super::*;
use lca_session::SessionStore;
use std::path::{Path, PathBuf};

/// Which session a headless run appends to (#111: `-c` continues the
/// project's most recent session, `-r <id>` resumes that session).
#[derive(Debug, PartialEq, Eq, Clone)]
pub enum SessionSelector {
    /// A fresh session.
    New,
    /// The project's most recent session.
    Continue,
    /// A named session.
    Resume(String),
    /// Fork a session at its tip and run the fork (gh #69):
    /// `--session-id` alongside chooses the fork's id.
    Fork {
        /// The parent session to fork.
        parent: String,
        /// The fork's id, when `--session-id` chose it.
        new_id: Option<String>,
    },
    /// An exact session id, created when absent (gh #69).
    Exact(String),
}

/// The headless output protocol (gh #56, pi's `--mode`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OutputMode {
    /// Today's plain output.
    Text,
    /// Today's `--json` envelope.
    Json,
    /// The stdin/stdout JSONL command loop.
    Rpc,
}

/// Resolve the output protocol: `--mode` wins, `--json` is its deprecated
/// alias (flags are stable within a major - it keeps working), and the
/// two contradicting is a usage error.
pub fn output_mode(cli: &Cli) -> Result<OutputMode, String> {
    match (cli.mode.as_deref(), cli.json) {
        (Some("rpc"), true) | (Some("text"), true) => Err(format!(
            "--json contradicts --mode {}; drop one (or use --mode json)",
            cli.mode.as_deref().unwrap_or("")
        )),
        (Some("rpc"), false) => Ok(OutputMode::Rpc),
        (Some("json"), _) | (None, true) => Ok(OutputMode::Json),
        (Some("text"), false) | (None, false) => Ok(OutputMode::Text),
        (Some(other), _) => Err(format!("unknown --mode {other:?}; use text, json, or rpc")),
    }
}

/// A run's attachments: `--attach` first, then the images `@path` tokens in the
/// message expanded to. Staged before the turn begins, and **every** turn path -
/// the interface and headless - takes this type.
///
/// Gh #626: these used to be two `Vec<PathBuf>` lists in flight (the `@`-token
/// images, and the merged attach list), and the interactive path staged the
/// first one - so every `--attach` image was dropped with no message in the
/// mode a user is most likely to attach one. They are one value now, built
/// where the expansion happens: there is no second list to pass by mistake.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Attachments(Vec<std::path::PathBuf>);

impl Attachments {
    /// The paths, in staging order.
    #[must_use]
    pub fn new(paths: Vec<std::path::PathBuf>) -> Attachments {
        Attachments(paths)
    }

    /// The paths, in staging order.
    #[must_use]
    pub fn as_slice(&self) -> &[std::path::PathBuf] {
        &self.0
    }
}

/// What `run` assembled before routing (gh #71): piped stdin already
/// read, `@file` text already expanded, `@file` images returned
/// separately for attach staging, and which streams are redirected
/// (pi's print-mode rule).
#[derive(Debug, Clone, Default)]
#[non_exhaustive]
pub struct Invocation {
    /// Trimmed piped stdin (`None` on a terminal, when empty, or in RPC
    /// mode, which owns stdin).
    pub stdin_text: Option<String>,
    /// Expanded `@file` text, pi's `<file name>` shape (`""` when none).
    pub file_text: String,
    /// Standard input is not a terminal.
    pub stdin_piped: bool,
    /// Standard output is not a terminal.
    pub stdout_piped: bool,
}

/// What a parsed command line asks for. Split out so the dispatch rule
/// itself is testable without a terminal.
#[derive(Debug, PartialEq, Eq)]
pub enum Route {
    /// Headless turns, in order, in one session (FR-CORE-3).
    Headless {
        /// The prompts to run, in order (#109: `-p` value, `--prompt`,
        /// then positionals, concatenated in that order).
        messages: Vec<String>,
        /// Model override if provided (#111).
        model: Option<String>,
        /// Which session the turns append to (#111).
        session: SessionSelector,
        /// The output protocol (gh #56).
        mode: OutputMode,
    },
    /// The Agent Client Protocol stdio server (gh #1).
    Acp,
    /// The interactive interface in the working directory (FR-CORE-2).
    Interactive {
        /// The session to resume, when the subcommand names one.
        resume: Option<String>,
        /// Open the session picker instead of a fresh session (gh #110:
        /// bare `-r`).
        resume_picker: bool,
        /// Model override if provided.
        model: Option<String>,
        /// Positional messages: the first is submitted on open (#109).
        initial: Vec<String>,
        /// Fork this session at its tip and open the fork (gh #69).
        fork: Option<String>,
        /// Open the exact session id, creating it when absent (gh #69).
        /// Volatile sessions (`--no-session`) ride the flags: the store
        /// root switches under the same session plumbing.
        session_id: Option<String>,
    },
    /// The merged-configuration printout (FR-CFG-2). Carries the
    /// trust flags: what the dump shows depends on whether the
    /// project file loads (gh #80).
    Config {
        /// Trust this project for the dump (gh #80).
        approve: bool,
        /// Treat this project as untrusted for the dump (gh #80).
        no_approve: bool,
    },
    /// The MCP management verbs (gh #418 Phase F, gh #73).
    Mcp {
        /// Which verb (boxed: the arg bag is far larger than any other
        /// variant, and `Route` stays cheap to compare and pass around).
        cmd: Box<crate::cli_args::McpCmd>,
        /// Trust this project for the run (`--approve`).
        approve: bool,
        /// Treat this project as untrusted (`--no-approve`).
        no_approve: bool,
    },
    /// The diagnostics dump (gh #81).
    Doctor,
    /// The local diagnostic bundle (gh #57).
    Bug {
        /// Session to include; latest here when absent.
        session: Option<String>,
        /// Destination directory override.
        output: Option<std::path::PathBuf>,
    },
    /// JSONL session import (gh #57).
    Import {
        /// The file to import.
        file: std::path::PathBuf,
    },
    /// In-app updates (gh #50, pi's `pi update`).
    Update {
        /// Report only: no install, no writes, no refetch.
        check: bool,
        /// Installed extensions.
        extensions: bool,
        /// Catalog documents.
        models: bool,
        /// The binary plus both catalog jobs.
        all: bool,
        /// Reinstall even when current.
        force: bool,
        /// Print the condensed release notes.
        changelog: bool,
    },
    /// An extension-management subcommand (FR-DIST-*).
    Ext(ext::ExtCmd),
    /// The permission-rule listing and removal verbs (gh #751).
    Permissions(crate::cli_args::PermissionsCmd),
    /// A credential subcommand (gh #72, pi's `auth`).
    Auth(AuthCmd),
    /// The session listing (FR-SESS-2).
    ResumeList,
    /// Fork at a message (FR-SESS-3).
    Fork {
        /// Parent session id.
        session: String,
        /// Record id to fork at.
        message: String,
    },
    /// Clone a session at its tip (gh #205).
    Clone {
        /// Parent session id.
        session: String,
        /// Title for the clone (defaults to `Clone of <parent-title>`).
        title: Option<String>,
    },
    /// Trash a session (gh #75).
    Delete {
        /// Session id.
        session: String,
    },
    /// Rename a session.
    Rename {
        /// Session id.
        session: String,
        /// New title.
        title: String,
    },
    /// Export a session (FR-SESS-7).
    Export {
        /// Session id.
        session: String,
        /// Keep audit records.
        audit: bool,
        /// Also write the HTML transcript.
        html: bool,
        /// Destination path override.
        output: Option<std::path::PathBuf>,
    },
    /// Delete a session's unreferenced attachments (D5).
    Gc {
        /// Session id.
        session: String,
        /// Show what would be deleted, and delete nothing.
        dry_run: bool,
    },
    /// Forward-migrate a session log (gh #98).
    Migrate {
        /// Session id.
        session: String,
    },
    /// The hidden `lca __complete` shell-completion query (gh #171 slice 4):
    /// the words typed after `lca`, last one the current partial token.
    Complete {
        /// The words after `lca`; empty means the bare first-word slot.
        words: Vec<String>,
    },
    /// An unknown CLI verb shaped like an extension command (gh #171): run the
    /// declared command through the registry's `command` table, the same
    /// lookup the slash route uses.
    External {
        /// The registered command name (`<extension>.<command>`).
        verb: String,
        /// Everything after the verb, raw and in order.
        argv: Vec<String>,
    },
}

/// Flag combinations that contradict each other (#109, #111). `Some`
/// carries the usage error; `run` prints it and exits 2. Kept beside
/// `route` so the rule is unit-testable without a terminal.
pub fn check_flag_contradictions(cli: &Cli) -> Option<String> {
    // gh #80: trusting and distrusting one process is nonsense.
    if cli.approve && cli.no_approve {
        return Some("-a/--approve and --no-approve contradict; pass exactly one".to_string());
    }
    if cli.r#continue && cli.resume_id.is_some() {
        return Some(
            "-c/--continue and -r/--resume select different sessions; pass exactly one".to_string(),
        );
    }
    if cli.r#continue && cli.session.is_some() {
        return Some(
            "-c/--continue and --session select different sessions; pass exactly one".to_string(),
        );
    }
    if cli.resume_id.is_some() && cli.session.is_some() {
        return Some(
            "-r/--resume and --session select different sessions; pass exactly one".to_string(),
        );
    }
    // gh #69 (pi's exclusivity): `--fork` stands alone except for
    // `--session-id` (the fork's id) and `--name`; `--session-id`
    // combines with nothing but those two; `--no-session` with nothing
    // that names a session.
    if cli.fork.is_some() {
        if cli.session.is_some() {
            return Some(
                "--fork and --session select different sessions; pass exactly one".to_string(),
            );
        }
        if cli.r#continue {
            return Some(
                "--fork and -c/--continue select different sessions; pass exactly one".to_string(),
            );
        }
        if cli.resume_id.is_some() {
            return Some(
                "--fork and -r/--resume select different sessions; pass exactly one".to_string(),
            );
        }
        if cli.no_session {
            return Some(
                "--fork and --no-session contradict; fork persists the new session".to_string(),
            );
        }
    }
    if let Some(id) = cli.session_id.as_deref() {
        if !lca_session::valid_session_id(id) {
            return Some(format!(
                "--session-id `{id}` is invalid: use letters, numbers, `.`, `_`, `-`"
            ));
        }
        if cli.session.is_some() {
            return Some(
                "--session-id and --session select different sessions; pass exactly one"
                    .to_string(),
            );
        }
        if cli.r#continue {
            return Some(
                "--session-id and -c/--continue select different sessions; pass exactly one"
                    .to_string(),
            );
        }
        if cli.resume_id.is_some() {
            return Some(
                "--session-id and -r/--resume select different sessions; pass exactly one"
                    .to_string(),
            );
        }
    }
    if cli.no_session
        && (cli.session.is_some()
            || cli.r#continue
            || cli.resume_id.is_some()
            || cli.session_id.is_some())
    {
        return Some("--no-session persists nothing; drop the session selector".to_string());
    }
    // gh #69: the new session flags take no subcommand (like `--session`
    // before them); `--name` neither (subcommands name their own things).
    if cli.command.is_some()
        && (cli.fork.is_some() || cli.session_id.is_some() || cli.no_session || cli.name.is_some())
    {
        return Some(
            "a subcommand takes its own arguments; pass the session flags without one".to_string(),
        );
    }
    // Gh #110: the picker needs the interface; next to a prompt it has
    // nowhere to render, so say so instead of starting fresh silently.
    if cli.resume_id == Some(None)
        && (cli.print.is_some() || cli.prompt.is_some() || !cli.messages.is_empty())
    {
        return Some(
            "bare -r opens the session picker, which needs the interface; drop the prompt or name a session".to_string(),
        );
    }
    // Gh #110: the picker/session flags route before subcommands, so
    // naming both is refused up front instead of hijacking the command.
    if cli.command.is_some() && (cli.resume_id == Some(None) || cli.session.is_some()) {
        return Some(
            "a subcommand takes its own arguments; pass -r/--session without one".to_string(),
        );
    }
    if cli.command.is_some()
        && (cli.print.is_some() || cli.prompt.is_some() || !cli.messages.is_empty())
    {
        return Some(
            "a subcommand takes its own arguments; pass -p/--prompt and messages without one"
                .to_string(),
        );
    }
    // gh #71 (pi's shape): RPC mode owns stdin for commands, so `@file`
    // arguments have nowhere to expand.
    if cli.mode.as_deref() == Some("rpc")
        && cli.messages.iter().any(|message| message.starts_with('@'))
    {
        return Some(
            "--mode rpc takes no @file arguments; send prompt commands on stdin".to_string(),
        );
    }
    // gh #1: `lca acp` owns both stdio streams for the ACP transport; a
    // mode/json flag or a headless continue selector would be silently
    // ignored, so refuse them by name.
    if matches!(cli.command, Some(Command::Acp)) {
        if cli.mode.is_some() || cli.json {
            return Some(
                "lca acp speaks ACP on stdio; drop --mode/--json (use `lca -p --mode json` or `--mode rpc` for the LCA protocols)"
                    .to_string(),
            );
        }
        if cli.r#continue {
            return Some(
                "lca acp opens sessions from ACP commands; drop -c/--continue".to_string(),
            );
        }
    }
    // gh #56: `--mode rpc` is a command loop, not a turn runner.
    if cli.mode.as_deref() == Some("rpc") {
        if cli.command.is_some() {
            return Some(
                "--mode rpc takes no subcommand; drive the session from stdin".to_string(),
            );
        }
        if cli.print.is_some() || cli.prompt.is_some() || !cli.messages.is_empty() {
            return Some(
                "--mode rpc takes no prompt arguments; send prompt commands on stdin".to_string(),
            );
        }
    }
    if let Err(err) = output_mode(cli) {
        return Some(err);
    }
    None
}

pub(super) fn open_store() -> Result<(SessionStore, PathBuf), i32> {
    let data = data_dir();
    Ok((SessionStore::new(data.clone()), data))
}

/// Whether each stream is **redirected** (the names match the fields the
/// invocation carries, so no reader has to invert a `!`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Tty {
    /// Standard input is a pipe or a file, not a terminal.
    pub stdin_piped: bool,
    /// Standard output is a pipe or a file, not a terminal.
    pub stdout_piped: bool,
}

/// The surface a command line asks for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Surface {
    /// The interactive interface.
    Interactive,
    /// Headless turns in the given output protocol.
    Headless(OutputMode),
}

/// Which surface a command line runs on (gh #626): pi's `resolveAppMode` table,
/// made total so no combination can fall through to the wrong one.
///
/// | `--mode` | `-p`/`--prompt` | stdin | stdout | surface |
/// |---|---|---|---|---|
/// | `json` | either | either | either | headless, JSON events |
/// | `rpc` | either | either | either | headless, RPC loop |
/// | `text`/none | given | either | either | headless, final text |
/// | `text`/none | none | redirected | either | headless, final text |
/// | `text`/none | none | terminal | redirected | headless, final text |
/// | `text`/none | none | terminal | terminal | interactive |
///
/// Two rows are the ones that were wrong: `--mode json` with a pipe used to fall
/// through to the interactive route (which refuses without a terminal, exit 2),
/// and `--mode json` on a terminal had no stated answer at all. It is pi's: the
/// mode names the **output**, so JSON means headless JSON wherever it runs - the
/// prompt comes from `-p`, a positional, or the pipe, and with none of those it
/// is print mode's own "no prompt given" usage error.
///
/// `mode_asked` distinguishes `--mode text` from no mode at all. Both route the
/// same way today; the parameter exists so a mode that later means "headless on
/// a terminal" has a place to say so, and so the table reads as the decision
/// rather than as a by-product of `output_mode`'s default.
#[must_use]
pub fn surface_for(tty: Tty, mode: OutputMode, mode_asked: bool, prompt_asked: bool) -> Surface {
    let _ = mode_asked;
    match mode {
        OutputMode::Json => Surface::Headless(OutputMode::Json),
        OutputMode::Rpc => Surface::Headless(OutputMode::Rpc),
        OutputMode::Text => {
            if prompt_asked || tty.stdin_piped || tty.stdout_piped {
                Surface::Headless(OutputMode::Text)
            } else {
                Surface::Interactive
            }
        }
    }
}

/// Resolve a parsed command line to a route.
pub fn route(cli: &Cli) -> Route {
    route_with(cli, &Invocation::default())
}

/// Resolve a parsed command line with its invocation (gh #71): piped
/// stdin and `@file` text prepend the first message in pi's order, and
/// a redirected stream without JSON/RPC mode means print mode.
pub fn route_with(cli: &Cli, inv: &Invocation) -> Route {
    // #109 + gh #71: every typed message becomes a positional, in one
    // stable order (the legacy `--prompt` value, then `-p`, then
    // positionals), with piped stdin and `@file` text prepended to the
    // first in pi's order. `@path` tokens split out of the positionals
    // here (a bare `-p` contributes none - see the
    // `default_missing_value` edge in `Cli`).
    let planned = crate::invoke::plan_messages(
        cli.prompt.as_deref(),
        cli.print.as_deref(),
        &cli.messages,
        inv.stdin_text.as_deref(),
        &inv.file_text,
    );
    let mut messages = Vec::new();
    messages.extend(planned.first);
    messages.extend(planned.rest);
    // Gh #626: which surface this command line asks for is a **total function**
    // of the mode, whether a prompt was asked for, and whether the streams are
    // terminals. The table lives in `surface_for`.
    let surface = surface_for(
        Tty {
            stdin_piped: inv.stdin_piped,
            stdout_piped: inv.stdout_piped,
        },
        output_mode(cli).unwrap_or(OutputMode::Text),
        cli.mode.is_some() || cli.json,
        cli.print.is_some() || cli.prompt.is_some(),
    );

    // #111: the headless session selector. A `-c`/`-r` contradiction is
    // rejected in `run` before routing (route owns no exit code). A
    // bare `-r` (the picker, gh #110) never reaches here: the
    // contradiction check refuses it next to headless flags first.
    let headless_session = if cli.r#continue {
        SessionSelector::Continue
    } else if let Some(parent) = cli.fork.clone() {
        SessionSelector::Fork {
            parent,
            new_id: cli.session_id.clone(),
        }
    } else if let Some(id) = cli.session_id.clone() {
        SessionSelector::Exact(id)
    } else if let Some(id) = cli
        .session
        .clone()
        .or_else(|| cli.resume_id.clone().flatten())
    {
        SessionSelector::Resume(id)
    } else {
        SessionSelector::New
    };

    if let Surface::Headless(mode) = surface
        && cli.command.is_none()
    {
        return Route::Headless {
            messages,
            model: cli.model.clone(),
            session: headless_session,
            mode,
        };
    }
    // Gh #110: bare `-r` opens the picker; `--session` and `-r <id>`
    // resume direct (the reference may be a path, resolved at open).
    if cli.resume_id == Some(None) {
        return Route::Interactive {
            resume: None,
            resume_picker: true,
            model: cli.model.clone(),
            initial: messages,
            fork: cli.fork.clone(),
            session_id: cli.session_id.clone(),
        };
    }
    if let Some(id) = cli
        .session
        .clone()
        .or_else(|| cli.resume_id.clone().flatten())
    {
        return Route::Interactive {
            resume: Some(id),
            resume_picker: false,
            model: cli.model.clone(),
            initial: messages,
            fork: cli.fork.clone(),
            session_id: cli.session_id.clone(),
        };
    }
    match &cli.command {
        None => {
            if cli.r#continue {
                let data = data_dir();
                let store = SessionStore::new(data.clone());
                let cwd = std::env::current_dir().unwrap_or_default();
                let latest = store
                    .list_sessions(&cwd)
                    .ok()
                    .and_then(|list| list.into_iter().next())
                    .map(|s| s.id);
                Route::Interactive {
                    resume: latest,
                    resume_picker: false,
                    model: cli.model.clone(),
                    initial: messages,
                    fork: cli.fork.clone(),
                    session_id: cli.session_id.clone(),
                }
            } else {
                Route::Interactive {
                    resume: None,
                    resume_picker: false,
                    model: cli.model.clone(),
                    initial: messages,
                    fork: cli.fork.clone(),
                    session_id: cli.session_id.clone(),
                }
            }
        }
        Some(Command::Config) => Route::Config {
            approve: cli.approve,
            no_approve: cli.no_approve,
        },
        // gh #418 Phase F (gh #73): the shell management surface needs the
        // project's trust state (FR-PERM-9 decides whether its `mcp.json`
        // participates) and nothing else.
        Some(Command::Acp) => Route::Acp,
        Some(Command::Mcp { cmd }) => Route::Mcp {
            cmd: Box::new(cmd.clone()),
            approve: cli.approve,
            no_approve: cli.no_approve,
        },
        Some(Command::Doctor) => Route::Doctor,
        Some(Command::Bug { session, output }) => Route::Bug {
            session: session.clone(),
            output: output.clone(),
        },
        Some(Command::Import { file }) => Route::Import { file: file.clone() },
        Some(Command::Update {
            check,
            extensions,
            models,
            all,
            force,
            changelog,
        }) => Route::Update {
            check: *check,
            extensions: *extensions,
            models: *models,
            all: *all,
            force: *force,
            changelog: *changelog,
        },
        Some(Command::Resume { id }) => match id {
            None => Route::ResumeList,
            Some(id) => Route::Interactive {
                resume: Some(id.clone()),
                resume_picker: false,
                model: cli.model.clone(),
                initial: messages,
                fork: cli.fork.clone(),
                session_id: cli.session_id.clone(),
            },
        },
        Some(Command::Fork { session, message }) => Route::Fork {
            session: session.clone(),
            message: message.clone(),
        },
        Some(Command::Clone { session, title }) => Route::Clone {
            session: session.clone(),
            title: title.clone(),
        },
        Some(Command::Rename { session, title }) => Route::Rename {
            session: session.clone(),
            title: title.clone(),
        },
        Some(Command::Delete { session }) => Route::Delete {
            session: session.clone(),
        },
        Some(Command::Export {
            session,
            audit,
            html,
            output,
        }) => Route::Export {
            session: session.clone(),
            audit: *audit,
            html: *html,
            output: output.clone(),
        },
        Some(Command::Session { cmd }) => match cmd {
            SessionCmd::Gc { session, dry_run } => Route::Gc {
                session: session.clone(),
                dry_run: *dry_run,
            },
        },
        Some(Command::Migrate { session }) => Route::Migrate {
            session: session.clone(),
        },
        Some(Command::Ext { cmd }) => Route::Ext(cmd.clone()),
        Some(Command::Permissions { cmd }) => Route::Permissions(cmd.clone()),
        Some(Command::Auth { cmd }) => Route::Auth(cmd.clone()),
        Some(Command::Complete { words }) => Route::Complete {
            words: words.clone(),
        },
        Some(Command::External(words)) => {
            let verb = words.first().cloned().unwrap_or_default();
            let argv = words.iter().skip(1).cloned().collect();
            Route::External { verb, argv }
        }
    }
}

/// Resolve the session to open (gh #69): fork clones at the tip (with
/// `--session-id` choosing the fork's id), an exact id opens or is
/// created, otherwise the resumed one or a fresh one. `--name` titles
/// fresh sessions and renames opened ones (a rename failure warns and
/// the interface still opens).
pub fn resolve_session(
    store: &SessionStore,
    cwd: &Path,
    resume: Option<&str>,
    fork: Option<&str>,
    session_id: Option<&str>,
    name: Option<&str>,
) -> Result<lca_session::Session, String> {
    let title = name.unwrap_or(lca_session::DEFAULT_TITLE);
    if let Some(parent_id) = fork {
        let parent = store
            .session_ref(cwd, parent_id)
            .map_err(|err| format!("cannot fork session `{parent_id}`: {err}"))?;
        let parent_title = store
            .meta(&parent)
            .map(|meta| meta.title)
            .unwrap_or_default();
        let child_title = name
            .map(str::to_string)
            .unwrap_or_else(|| format!("Fork of {parent_title}"));
        // Gh #626: the target id is a pure predicate, checked **before** the
        // fork writes anything. The store repeats it (and owns the cleanup), but
        // this is where the refusal can name the id the user asked for.
        if let Some(new_id) = session_id {
            store
                .reid_target(&parent, new_id)
                .map_err(|err| format!("cannot identify the fork as `{new_id}`: {err}"))?;
        }
        let child = store
            .clone_session_as(&parent, Some(&child_title), session_id)
            .map_err(|err| format!("cannot fork session `{parent_id}`: {err}"))?;
        return Ok(child);
    }
    if let Some(id) = session_id {
        if let Ok(session) = store.session(cwd, id) {
            rename_quiet(store, &session, name);
            return Ok(session);
        }
        // gh #122: same laziness under an exact id.
        return store
            .new_pending_with_id(cwd, id, title)
            .map_err(|err| format!("cannot create session `{id}`: {err}"));
    }
    match resume {
        // Gh #110: the reference may be a session-directory path.
        Some(id) => {
            let session = store.session_ref(cwd, id).map_err(|err| format!("{err}"))?;
            rename_quiet(store, &session, name);
            Ok(session)
        }
        // gh #122: a fresh session is a handle plus pending intent -
        // no directory until the first record lands. The name rides
        // the spec, so no quiet rename (which would materialize just
        // to warn).
        None => Ok(store.new_pending(cwd, title)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn route_of(args: &[&str]) -> Route {
        let cli = Cli::parse_from(args);
        route(&cli)
    }

    // Verifies: issue #6 (pi's CLI surface) - `-r <id>` opens that session,
    // `resume <id>` is its long form, a bare `lca` opens fresh, `--model`
    // rides every one of them into the interface, and `-p` stays headless.
    // (#109: positionals ride `initial`; #111: headless carries the model
    // and the session selector.)
    #[test]
    fn resume_and_continue_flags_route_to_the_interface() {
        assert_eq!(
            route_of(&["lca", "-r", "abc", "--model", "m"]),
            Route::Interactive {
                resume: Some("abc".to_string()),
                resume_picker: false,
                model: Some("m".to_string()),
                initial: Vec::new(),
                fork: None,
                session_id: None,
            }
        );
        assert_eq!(
            route_of(&["lca", "resume", "abc"]),
            Route::Interactive {
                resume: Some("abc".to_string()),
                resume_picker: false,
                model: None,
                initial: Vec::new(),
                fork: None,
                session_id: None,
            }
        );
        assert_eq!(
            route_of(&["lca"]),
            Route::Interactive {
                resume: None,
                resume_picker: false,
                model: None,
                initial: Vec::new(),
                fork: None,
                session_id: None,
            }
        );
        assert_eq!(
            route_of(&["lca", "-p", "hi"]),
            Route::Headless {
                messages: vec!["hi".to_string()],
                model: None,
                session: SessionSelector::New,
                mode: OutputMode::Text,
            }
        );
    }

    // `-c` resolves this directory's latest session (whatever the machine
    // happens to hold), so the guarantee under test is the shape: it opens
    // the interface, with the model flag still attached.
    #[test]
    fn continue_opens_the_interface_with_the_model_flag() {
        match route_of(&["lca", "-c", "--model", "x"]) {
            Route::Interactive { model, .. } => {
                assert_eq!(model, Some("x".to_string()));
            }
            other => panic!("-c opens the interface, not {other:?}"),
        }
    }
}

#[cfg(test)]
mod invocation_tests {
    use super::*;

    fn invocation() -> Invocation {
        Invocation::default()
    }

    // Verifies: gh #71 - piped stdin and `@file` text prepend the first
    // message in pi's order; the rest ride behind.
    #[test]
    fn stdin_and_files_prepend_the_first_message() {
        let cli = Cli::parse_from(["lca", "-p", "review", "@a.txt", "second"]);
        let inv = Invocation {
            stdin_text: Some("DIFF".to_string()),
            file_text: "<file>\n".to_string(),
            ..invocation()
        };
        assert_eq!(
            route_with(&cli, &inv),
            Route::Headless {
                messages: vec!["DIFF<file>\nreview".to_string(), "second".to_string()],
                model: None,
                session: SessionSelector::New,
                mode: OutputMode::Text,
            }
        );
    }

    // Verifies: gh #71 - `--` stops option parsing, so a prompt can
    // begin with `-` (clap carries the rest as positionals).
    #[test]
    fn double_dash_stops_option_parsing() {
        let cli = Cli::parse_from(["lca", "--", "-p"]);
        assert_eq!(
            route_with(&cli, &invocation()),
            Route::Interactive {
                resume: None,
                resume_picker: false,
                model: None,
                initial: vec!["-p".to_string()],
                fork: None,
                session_id: None,
            }
        );
    }

    /// The routing table as data: `(args, stdin piped, stdout piped, expected)`.
    /// Every row is a cell of `surface_for`'s table, named by what a user typed
    /// and what their shell gave them.
    ///
    /// Verifies: gh #626 - the surface is a **function of (mode, prompt, tty)**,
    /// and the two cells that used to fall through the wrong way are the first
    /// two: `--mode json` with a pipe (used to be `Route::Interactive`, which
    /// refuses without a terminal and exits 2) and `--mode json` on a terminal
    /// (pi's answer: the mode names the output, so it is headless JSON there
    /// too).
    #[test]
    fn the_cli_route_is_a_function_of_mode_and_tty() {
        type Cell = (&'static [&'static str], bool, bool, OutputMode);
        let cells: Vec<(Cell, bool)> = vec![
            // (args, stdin_piped, stdout_piped, mode), and whether that is headless.
            (
                (&["lca", "--mode", "json"], true, false, OutputMode::Json),
                true,
            ),
            (
                (
                    &["lca", "--mode", "json", "-p", "hi"],
                    false,
                    false,
                    OutputMode::Json,
                ),
                true,
            ),
            (
                (&["lca", "--mode", "json"], false, false, OutputMode::Json),
                true,
            ),
            (
                (
                    &["lca", "--mode", "json", "review"],
                    false,
                    true,
                    OutputMode::Json,
                ),
                true,
            ),
            ((&["lca", "review"], false, true, OutputMode::Text), true),
            ((&["lca", "review"], true, false, OutputMode::Text), true),
            ((&["lca", "review"], false, false, OutputMode::Text), false),
            ((&["lca"], false, false, OutputMode::Text), false),
            (
                (&["lca", "--mode", "rpc"], true, false, OutputMode::Rpc),
                true,
            ),
            (
                (&["lca", "--mode", "rpc"], false, false, OutputMode::Rpc),
                true,
            ),
            ((&["lca", "-p", "hi"], false, false, OutputMode::Text), true),
        ];
        for ((args, stdin_piped, stdout_piped, mode), headless) in cells {
            let cli = Cli::parse_from(args);
            let inv = Invocation {
                stdin_piped,
                stdout_piped,
                ..invocation()
            };
            let routed = route_with(&cli, &inv);
            let label = format!("{args:?} stdin_piped={stdin_piped} stdout_piped={stdout_piped}");
            if headless {
                match routed {
                    Route::Headless { mode: got, .. } => assert_eq!(got, mode, "{label}"),
                    other => panic!("{label} must be headless, got {other:?}"),
                }
            } else {
                assert!(
                    matches!(routed, Route::Interactive { .. }),
                    "{label} must open the interface, got {routed:?}"
                );
            }
        }
        // The table's own function, for the row that names it: `surface_for`
        // is total, so no combination is "unhandled".
        for (stdin_piped, stdout_piped) in
            [(false, false), (true, false), (false, true), (true, true)]
        {
            let tty = Tty {
                stdin_piped,
                stdout_piped,
            };
            assert_eq!(
                surface_for(tty, OutputMode::Json, true, false),
                Surface::Headless(OutputMode::Json),
                "json is always headless"
            );
            assert_eq!(
                surface_for(tty, OutputMode::Text, false, true),
                Surface::Headless(OutputMode::Text),
                "a prompt is always headless"
            );
        }
    }

    // Verifies: gh #71 - a redirected stream without JSON/RPC mode means
    // print mode, even with no `-p` (pi's redirect rule).
    #[test]
    fn redirected_streams_imply_print_mode() {
        let cli = Cli::parse_from(["lca", "review"]);
        let inv = Invocation {
            stdout_piped: true,
            ..invocation()
        };
        assert_eq!(
            route_with(&cli, &inv),
            Route::Headless {
                messages: vec!["review".to_string()],
                model: None,
                session: SessionSelector::New,
                mode: OutputMode::Text,
            }
        );
        // Terminal streams keep the interface.
        assert!(matches!(
            route_with(&cli, &invocation()),
            Route::Interactive { .. }
        ));
    }

    // Verifies: gh #71 - RPC mode owns stdin for commands, so `@file`
    // arguments are refused up front (pi's shape).
    #[test]
    fn rpc_mode_refuses_at_files() {
        let cli = Cli::parse_from(["lca", "--mode", "rpc", "@a.txt"]);
        assert_eq!(
            check_flag_contradictions(&cli),
            Some("--mode rpc takes no @file arguments; send prompt commands on stdin".to_string())
        );
    }
}

#[cfg(test)]
mod session_flag_tests {
    use super::*;

    fn check(args: &[&str]) -> Option<String> {
        let cli = Cli::parse_from(args);
        check_flag_contradictions(&cli)
    }

    // Verifies: gh #69 - `--session-id` routes exact-or-create, and a
    // malformed id refuses before touching the store.
    #[test]
    fn session_id_routes_and_validates() {
        let cli = Cli::parse_from(["lca", "--session-id", "abc-123"]);
        assert_eq!(
            route(&cli),
            Route::Interactive {
                resume: None,
                resume_picker: false,
                model: None,
                initial: Vec::new(),
                fork: None,
                session_id: Some("abc-123".to_string()),
            }
        );
        let cli = Cli::parse_from(["lca", "-p", "hi", "--session-id", "abc-123"]);
        assert_eq!(
            route(&cli),
            Route::Headless {
                messages: vec!["hi".to_string()],
                model: None,
                session: SessionSelector::Exact("abc-123".to_string()),
                mode: OutputMode::Text,
            }
        );
        assert!(check(&["lca", "--session-id", "abc-123"]).is_none());
        assert!(check(&["lca", "--session-id", "../evil"]).is_some());
        assert!(check(&["lca", "--session-id", "x-"]).is_some());
    }

    // Verifies: gh #69 - pi's exclusivity: `--fork` stands alone, and
    // `--session-id` combines with nothing but `--fork` and `--name`.
    #[test]
    fn fork_and_session_id_exclusivity() {
        assert!(check(&["lca", "--fork", "abc", "--session", "def"]).is_some());
        assert!(check(&["lca", "--fork", "abc", "-c"]).is_some());
        assert!(check(&["lca", "--fork", "abc", "-r", "def"]).is_some());
        assert!(check(&["lca", "--fork", "abc", "--no-session"]).is_some());
        assert!(check(&["lca", "--fork", "abc", "--session-id", "def"]).is_none());
        assert!(check(&["lca", "--fork", "abc", "--name", "n"]).is_none());
        assert!(check(&["lca", "--session-id", "abc", "--session", "def"]).is_some());
        assert!(check(&["lca", "--session-id", "abc", "-c"]).is_some());
        assert!(check(&["lca", "--session-id", "abc", "-r", "def"]).is_some());
        assert!(check(&["lca", "--no-session", "--session", "def"]).is_some());
        assert!(check(&["lca", "--no-session", "-p", "hi"]).is_none());
    }

    // Verifies: gh #69 - `--name` leaves routing alone (it travels
    // in the flags) but refuses subcommands, which name their own
    // things.
    #[test]
    fn name_rides_runs_and_refuses_subcommands() {
        let cli = Cli::parse_from(["lca", "-p", "hi", "--name", "demo"]);
        assert_eq!(
            route(&cli),
            Route::Headless {
                messages: vec!["hi".to_string()],
                model: None,
                session: SessionSelector::New,
                mode: OutputMode::Text,
            }
        );
        assert!(check(&["lca", "-p", "hi", "--name", "demo"]).is_none());
        // (Global flags ride before the subcommand; after it clap
        // itself refuses the unknown flag.)
        assert!(check(&["lca", "--name", "demo", "config"]).is_some());
    }
}

// The export artifact (gh #543): the dispatch in `run.rs` and the router keep
// naming `session_cmds::export_command`, exactly as they did when it lived here.
mod export;
mod verbs;
pub(crate) use export::export_command;
// The per-verb bodies (gh #543); the router in `run.rs` names them through this
// module, so their paths are unchanged.
pub(crate) use verbs::{
    clone_command, config_command, delete_command, fork_command, rename_command, rename_quiet,
    resume_list,
};
