//! CLI invocation helpers (phase 4A): piped stdin, `@file` expansion,
//! tool/session/resource flag resolution. Pure shapes live here so the
//! route and guard tests pin them without a terminal; `run` does the
//! I/O (stdin reads, file expansion) before routing.

use std::path::{Path, PathBuf};

#[cfg(test)]
#[path = "invoke_tests.rs"]
mod tests;

/// The run's tool selection (gh #67, pi's `-t`/`-xt`/`-nbt`/`-nt`): an
/// allowlist replaces the default, `+`/`-` deltas modify it, excludes
/// and `--no-builtin-tools` subtract after everything else.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct ToolSelection {
    /// Names for `set_active_tools` (the registry ignores unknowns,
    /// reported separately for the warning).
    pub extension: Vec<String>,
    /// The built-in allowlist (`None` is every built-in).
    pub builtin: Option<std::collections::HashSet<String>>,
    /// Whether the `tool_search` offer shows (gh #67): pinned on when
    /// the flag names it, off when any selection flag does not.
    pub tool_search: Option<bool>,
    /// Whether any selection flag was given (untouched runs skip the
    /// registry writes, so the turn records no spurious change).
    pub touched: bool,
}

/// Match one tool entry (gh #67, pi's shape): `*` patterns glob,
/// anything else matches the exact name.
fn tool_entry_matches(entry: &str, name: &str) -> bool {
    let entry = entry.trim();
    if entry.contains('*') {
        lca_permissions::wildcard_match(entry, name)
    } else {
        entry == name
    }
}

/// The built-in names as strings, the canonical set the selection rule
/// partitions (gh #67).
fn builtin_names() -> Vec<String> {
    lca_core::BUILTIN_TOOLS
        .iter()
        .map(|name| (*name).to_string())
        .collect()
}

/// The single selection rule (gh #67, gh #662): split the chosen names into
/// the extension active-tool list and the built-in set, sort, and pin
/// `tool_search`. Startup flags and `/persona` both end here.
fn selection_from_names(
    selected: Vec<String>,
    builtin: &[String],
    tool_search: Option<bool>,
) -> ToolSelection {
    let builtin_set: std::collections::HashSet<String> = selected
        .iter()
        .filter(|name| builtin.contains(name))
        .cloned()
        .collect();
    let mut extension: Vec<String> = selected
        .into_iter()
        .filter(|name| name != "tool_search")
        .collect();
    extension.sort();
    ToolSelection {
        extension,
        builtin: Some(builtin_set),
        tool_search,
        touched: true,
    }
}

/// Resolve allowlist entries against the registered extension tools and the
/// built-ins (gh #67, gh #662). Exact names and globs match; pi-name aliases
/// (`find`/`ls`/`bash`) resolve to their canonical built-in; `tool_search` is
/// selectable by name. Returns the chosen names and unknown entries.
fn select_allowlist_entries(
    registered: &[String],
    builtin: &[String],
    entries: &[&str],
) -> (Vec<String>, Vec<String>) {
    let mut selected = Vec::new();
    let mut unknown = Vec::new();
    for raw in entries {
        let entry = raw.trim();
        if entry.is_empty() {
            continue;
        }
        if entry == "tool_search" {
            if !selected.iter().any(|name| name == "tool_search") {
                selected.push("tool_search".to_string());
            }
            continue;
        }
        let canonical = lca_core::canonical_builtin(entry).unwrap_or(entry);
        let mut hit = false;
        for name in registered.iter().chain(builtin.iter()) {
            if tool_entry_matches(canonical, name) && !selected.contains(name) {
                selected.push(name.clone());
                hit = true;
            }
        }
        if !hit {
            unknown.push(entry.to_string());
        }
    }
    (selected, unknown)
}

/// Resolve the tool flags against the registered and built-in names
/// (gh #67). Returns the selection plus unknown entries for the
/// warning (a typo warns, it does not fail the run).
#[allow(clippy::too_many_arguments)]
pub fn select_tools(
    registered: &[String],
    default_active: &[String],
    builtin: &[String],
    tools: Option<&str>,
    exclude: Option<&str>,
    no_builtin: bool,
    no_tools: bool,
) -> (ToolSelection, Vec<String>) {
    let untouched = ToolSelection {
        extension: Vec::new(),
        builtin: None,
        tool_search: None,
        touched: false,
    };
    if tools.is_none() && exclude.is_none() && !no_builtin && !no_tools {
        return (untouched, Vec::new());
    }
    let mut unknown = Vec::new();
    let mut selected: Vec<String> = if no_tools {
        Vec::new()
    } else if let Some(list) = tools {
        let entries: Vec<&str> = list
            .split(',')
            .map(str::trim)
            .filter(|e| !e.is_empty())
            .collect();
        if entries
            .iter()
            .all(|e| e.starts_with('+') || e.starts_with('-'))
        {
            // Deltas modify the default (pi's shape): exact names only.
            let mut selected = default_active.to_vec();
            for entry in entries {
                if let Some(add) = entry.strip_prefix('+') {
                    let add = lca_core::canonical_builtin(add).unwrap_or(add);
                    if registered.iter().any(|name| name == add)
                        || builtin.iter().any(|name| name == add)
                        || add == "tool_search"
                    {
                        if !selected.iter().any(|name| name == add) {
                            selected.push(add.to_string());
                        }
                    } else {
                        unknown.push(add.to_string());
                    }
                } else if let Some(remove) = entry.strip_prefix('-') {
                    let remove = lca_core::canonical_builtin(remove).unwrap_or(remove);
                    selected.retain(|name| name != remove);
                }
            }
            selected
        } else {
            // An allowlist replaces the default; patterns glob, aliases
            // canonicalize (gh #662).
            let (selected, unknown_entries) =
                select_allowlist_entries(registered, builtin, &entries);
            unknown.extend(unknown_entries);
            selected
        }
    } else {
        default_active.to_vec()
    };
    if no_builtin {
        selected.retain(|name| !builtin.contains(name));
    }
    if let Some(list) = exclude {
        let entries: Vec<&str> = list
            .split(',')
            .map(str::trim)
            .filter(|e| !e.is_empty())
            .collect();
        selected.retain(|name| !entries.iter().any(|entry| tool_entry_matches(entry, name)));
    }
    let tool_search = if no_tools {
        Some(false)
    } else if tools.is_some_and(|list| {
        list.split(',').any(|entry| {
            let entry = entry.trim().trim_start_matches('+');
            entry == "tool_search"
        })
    }) {
        Some(true)
    } else if tools.is_some() || exclude.is_some() || no_builtin {
        Some(false)
    } else {
        None
    };
    unknown.sort();
    unknown.dedup();
    let selection = selection_from_names(selected, builtin, tool_search);
    (selection, unknown)
}

/// Select an exact tool allowlist from the live registry (gh #662): the
/// `/persona` path and `--tools` share one rule. Aliases resolve to canonical
/// built-ins, globs match, `tool_search` is selectable by name.
pub(crate) fn select_tool_allowlist(
    registry: &lca_core::ExtensionRegistry,
    tools: &[String],
) -> (ToolSelection, Vec<String>) {
    let registered: Vec<String> = registry
        .tool_specs()
        .into_iter()
        .map(|spec| spec.name)
        .collect();
    let builtin = builtin_names();
    let entries: Vec<&str> = tools.iter().map(String::as_str).collect();
    let (selected, unknown) = select_allowlist_entries(&registered, &builtin, &entries);
    let tool_search = Some(selected.iter().any(|name| name == "tool_search"));
    let selection = selection_from_names(selected, &builtin, tool_search);
    (selection, unknown)
}

/// Apply a computed selection to a registry (gh #67, gh #662): one writer for
/// startup flags, `/reload` and `/persona`. Never touches extension enablement
/// or non-tool worlds.
pub(crate) fn apply_tool_selection_to_registry(
    registry: &lca_core::ExtensionRegistry,
    selection: &ToolSelection,
) {
    if !selection.touched {
        return;
    }
    let _ = registry.set_active_tools(&selection.extension);
    registry.set_builtin_active(selection.builtin.clone());
    registry.set_tool_search(selection.tool_search);
}

/// Read stdin, split `@path` tokens, and expand them (gh #71): the
/// I/O half of invocation prep. Returns the routing struct plus the
/// `@file` images for attach staging; a missing `@path` is a usage
/// error. Never called in RPC mode (which owns stdin).
/// Probe the route with piping bools only (gh #71 follow-up): stdin
/// belongs to turn routes, so a probe decides before anything reads.
/// Returns whether a text/json turn or the interface consumes input.
pub fn turn_route_probe(cli: &crate::Cli) -> (bool, super::session_cmds::Invocation) {
    use std::io::IsTerminal as _;
    let piping = super::session_cmds::Invocation {
        stdin_piped: !std::io::stdin().is_terminal(),
        stdout_piped: !std::io::stdout().is_terminal(),
        ..Default::default()
    };
    let probe = super::session_cmds::route_with(cli, &piping);
    let turn = matches!(
        probe,
        super::session_cmds::Route::Headless {
            mode: crate::session_cmds::OutputMode::Text | crate::session_cmds::OutputMode::Json,
            ..
        } | super::session_cmds::Route::Interactive { .. }
    );
    (turn, piping)
}

/// Probe the route and read turn input only when consumed (gh #71
/// follow-up): subcommands and RPC keep their stdin (consent answers,
/// login callbacks, command loops); turns read piped stdin and `@file`s.
/// Returns the routing struct plus the merged attach list.
pub fn prepare_turn_input(
    cli: &crate::Cli,
    cwd: &Path,
) -> Result<
    (
        super::session_cmds::Invocation,
        super::session_cmds::Attachments,
    ),
    i32,
> {
    let (turn_route, piped) = turn_route_probe(cli);
    if turn_route {
        prepare_invocation(cli, cwd)
    } else {
        // No `@` expansion ran, so the run's attachments are `--attach` alone.
        Ok((
            piped,
            super::session_cmds::Attachments::new(cli.attach.clone()),
        ))
    }
}

pub fn prepare_invocation(
    cli: &crate::Cli,
    cwd: &Path,
) -> Result<
    (
        super::session_cmds::Invocation,
        super::session_cmds::Attachments,
    ),
    i32,
> {
    use std::io::IsTerminal as _;
    let rpc_mode = cli.mode.as_deref() == Some("rpc");
    let stdin_piped = !std::io::stdin().is_terminal();
    let stdout_piped = !std::io::stdout().is_terminal();
    let stdin_text = read_piped_stdin(rpc_mode);
    // `@path` tokens split here for expansion; routing re-plans with
    // the expanded text, so the field below is read, not repeated.
    let at_files = plan_messages(
        cli.prompt.as_deref(),
        cli.print.as_deref(),
        &cli.messages,
        stdin_text.as_deref(),
        "",
    )
    .files;
    let (file_text, file_images) = match expand_at_files(&at_files, cwd) {
        Ok(expanded) => expanded,
        Err(err) => {
            eprintln!("{err}");
            return Err(crate::exit::USAGE);
        }
    };
    // Gh #626: one list, built here - `--attach` first, then the `@`-token
    // images. The interface used to be handed the `@` images alone and dropped
    // every `--attach`; with one type there is nothing to hand it by mistake.
    let mut attachments = cli.attach.clone();
    attachments.extend(file_images);
    let attachments = super::session_cmds::Attachments::new(attachments);
    Ok((
        super::session_cmds::Invocation {
            stdin_text,
            file_text,
            stdin_piped,
            stdout_piped,
        },
        attachments,
    ))
}

/// Piped stdin and `@file` text cap (gh #71): the read tool's own file
/// bound, so one pasted diff cannot eat the context window whole.
const INPUT_MAX_BYTES: u64 = lca_tools::RESOURCE_FILE_MAX_BYTES;

/// The marker a truncated input carries (gh #71).
const TRUNCATED_MARKER: &str = "… (input truncated at 1 MiB)";

/// A planned first message (gh #71, pi's `buildInitialMessage`): stdin,
/// then `@file` text, then the first CLI message joined with no
/// separator, with the remaining messages riding behind.
#[non_exhaustive]
pub struct PlannedMessages {
    /// `@path` arguments in order (the `@` stripped).
    pub files: Vec<String>,
    /// The composed first message, if any part exists.
    pub first: Option<String>,
    /// The messages after the first, in order.
    pub rest: Vec<String>,
}

/// Split `@path` tokens from positionals and compose the first message
/// (gh #71): any token starting with `@` is a path (pi's shape, even a
/// lone `@` - the expander refuses it out loud). Only positionals
/// split; `-p`/`--prompt` values stay literal, like pi's.
/// Split `@path` tokens out of positionals (gh #71): any token
/// starting with `@` is a path with the `@` stripped.
pub fn split_at_files(positionals: &[String]) -> (Vec<String>, Vec<String>) {
    let mut files = Vec::new();
    let mut prompts = Vec::new();
    for positional in positionals {
        if let Some(path) = positional.strip_prefix('@') {
            files.push(path.to_string());
        } else {
            prompts.push(positional.clone());
        }
    }
    (files, prompts)
}

pub fn plan_messages(
    legacy: Option<&str>,
    print: Option<&str>,
    positionals: &[String],
    stdin_text: Option<&str>,
    file_text: &str,
) -> PlannedMessages {
    let (files, prompts) = split_at_files(positionals);
    let mut all = Vec::new();
    if let Some(legacy) = legacy {
        all.push(legacy.to_string());
    }
    if let Some(first) = print
        && !first.is_empty()
    {
        all.push(first.to_string());
    }
    all.extend(prompts);
    let mut head = String::new();
    if let Some(stdin) = stdin_text {
        head.push_str(stdin);
    }
    head.push_str(file_text);
    let first = all.first();
    if let Some(first) = first {
        head.push_str(first);
    }
    let composed = (!head.is_empty() || first.is_some()).then_some(head);
    PlannedMessages {
        files,
        first: composed,
        rest: all.into_iter().skip(1).collect(),
    }
}

#[allow(clippy::too_many_arguments)] // thin entry seam: every arg is used once, at one call site.
pub fn interactive(
    cwd: &Path,
    resume: Option<&str>,
    resume_picker: bool,
    yolo: bool,
    model: Option<&str>,
    initial: &[String],
    initial_attachments: &super::session_cmds::Attachments,
    fork: Option<&str>,
    session_id: Option<&str>,
    allow_host: &[String],
    flags: &crate::CliFlags,
) -> i32 {
    // Wired to `lca-tui`; kept as one seam so the headless
    // contract stays independently testable.
    match crate::tui::run(
        cwd,
        resume,
        resume_picker,
        yolo,
        model,
        initial,
        initial_attachments.as_slice(),
        fork,
        session_id,
        allow_host,
        flags,
    ) {
        Ok(code) => code,
        Err(err) => {
            eprintln!("error: {err:#}");
            crate::exit::INTERNAL
        }
    }
}

/// Apply the run's tool selection to a fresh registry (gh #67):
/// extension names through `set_active_tools`, built-ins through
/// their own set, `tool_search` pinned by explicit naming. No flags
/// means no writes (the turn records no spurious change). Returns
/// warnings for unknown entries (a typo warns, it does not fail).
pub fn apply_tool_selection(
    registry: &lca_core::ExtensionRegistry,
    flags: &crate::CliFlags,
) -> Vec<String> {
    let registered: Vec<String> = registry
        .tool_specs()
        .iter()
        .map(|spec| spec.name.clone())
        .collect();
    let default_active = registry.active_tools();
    let builtin = builtin_names();
    let (selection, unknown) = select_tools(
        &registered,
        &default_active,
        &builtin,
        flags.tools.as_deref(),
        flags.exclude_tools.as_deref(),
        flags.no_builtin_tools,
        flags.no_tools,
    );
    if !selection.touched {
        return Vec::new();
    }
    let mut warnings = Vec::new();
    for name in &unknown {
        warnings.push(format!("warning: --tools: unknown tool `{name}`"));
    }
    apply_tool_selection_to_registry(registry, &selection);
    warnings
}

/// A volatile session store (gh #69: `--no-session`): a temp dir
/// dropped on the way out, so a volatile run leaves no session files
/// behind. Grant decisions still persist (trust is not session state).
pub struct VolatileStore {
    root: std::path::PathBuf,
}

impl VolatileStore {
    /// Create the temp store root, failing loud (never a silent
    /// fallback to the real store).
    pub fn create() -> std::io::Result<Self> {
        use std::time::{SystemTime, UNIX_EPOCH};
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|elapsed| elapsed.as_nanos())
            .unwrap_or(0);
        let root = lca_protocol::temp_root().join(format!(
            "lca-no-session-{}-{nanos}",
            lca_protocol::instance_id()
        ));
        std::fs::create_dir_all(&root)?;
        Ok(VolatileStore { root })
    }

    /// The store root to build the session store on.
    pub fn root(&self) -> &std::path::Path {
        &self.root
    }
}

impl Drop for VolatileStore {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

/// Fold `-e` directory skill packs into `--skill` and refuse bad
/// resource paths (gh #70): `-e` directories are data-only packages
/// (ADR-0030), so their skill packs join the run; a `--skill` must
/// name a directory or a `.md` file, a `--theme` a directory or a
/// `.toml` file. Anything else is a usage error, never a silent skip
/// (`-e` files refuse at load, where consent lives).
pub fn prepare_resources(
    cli: &crate::Cli,
    cwd: &std::path::Path,
    flags: &mut crate::CliFlags,
) -> Result<(), i32> {
    for path in cli.extension.iter() {
        let full = if path.is_absolute() {
            path.clone()
        } else {
            cwd.join(path)
        };
        let pack = full.join("resources").join("skills");
        if full.is_dir() && pack.is_dir() && !flags.skill.contains(&pack) {
            flags.skill.push(pack);
        }
    }
    if let Err(err) = check_resource_paths("--skill", &flags.skill, "md").and(check_resource_paths(
        "--theme",
        &flags.theme,
        "toml",
    )) {
        eprintln!("{err}");
        return Err(crate::exit::USAGE);
    }
    Ok(())
}

/// One resource flag's expectation (gh #262).
///
/// **The expectation and the message are one value on purpose.** They used to be
/// two: the flag and its extension were arguments to a shared function that
/// hardcoded `"not a skill file or directory"`, so `--theme ./my-theme.json`
/// told the user their theme was not a skill file - the wrong noun for the flag
/// they typed and the wrong extension for what they were writing. Keeping the
/// sentence next to the rule means a flag added here cannot inherit a sentence
/// written for another one; there is no "forgot to update the message" case,
/// because there is no second place to update.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ResourceKind {
    /// The flag as the user types it (`--theme`).
    pub flag: &'static str,
    /// The extension a file must carry (without the dot).
    pub extension: &'static str,
    /// What to call the thing in a sentence ("theme file").
    pub noun: &'static str,
    /// Where these normally live, when the product has a home for them.
    pub home: Option<&'static str>,
}

/// Every flag that takes a resource path, in the order errors are reported.
///
/// The one table the brief asks for: adding a fifth resource flag means adding a
/// `ResourceKind` here, and the message, the extension check and the actionable
/// hint all come from it.
pub const RESOURCE_KINDS: &[ResourceKind] = &[
    ResourceKind {
        flag: "--skill",
        extension: "md",
        noun: "skill file",
        // Skills are discovered from extension packs and project dirs rather than
        // one user directory, so there is no single home to name.
        home: None,
    },
    ResourceKind {
        flag: "--theme",
        extension: "toml",
        noun: "theme file",
        // `~/.lca/themes/` - `docs/configuration.md`'s "Theme files live under".
        home: Some("~/.lca/themes/"),
    },
];

/// The refusal for a path that exists but is the wrong kind (gh #262).
///
/// Per `AGENTS.md`, error copy says what to **do**: the extension to use, and where
/// the file belongs when the product has such a place.
///
/// A flag with no entry in [`RESOURCE_KINDS`] gets the extension-only form -
/// never a borrowed noun. That is the shape that keeps the defect from coming
/// back: an unlisted flag cannot accidentally inherit `"theme file"`.
fn wrong_kind_message(flag: &str, extension: &str, path: &std::path::Path) -> String {
    let Some(kind) = RESOURCE_KINDS.iter().find(|kind| kind.flag == flag) else {
        return format!(
            "error: {flag} {}: not a `.{extension}` file or directory",
            path.display()
        );
    };
    match kind.home {
        Some(home) => format!(
            "error: {flag} {}: not a {} (expected `.{extension}`; put it in {home})",
            path.display(),
            kind.noun
        ),
        None => format!(
            "error: {flag} {}: not a {} (expected `.{extension}`)",
            path.display(),
            kind.noun
        ),
    }
}

/// Refuse bad resource paths up front (gh #70): a `--skill` must
/// name a directory or a `.md` file, a `--theme` a directory or a
/// `.toml` file. Anything else is a usage error, never a silent skip.
///
/// Both flags accept a directory, so no message may claim otherwise.
pub fn check_resource_paths(
    flag: &str,
    paths: &[std::path::PathBuf],
    ext: &str,
) -> Result<(), String> {
    for path in paths {
        if path.is_dir() {
            continue;
        }
        if path.is_file() && path.extension().is_some_and(|found| found == ext) {
            continue;
        }
        if !path.exists() {
            return Err(format!("error: {flag} {}: no such file", path.display()));
        }
        return Err(wrong_kind_message(flag, ext, path));
    }
    Ok(())
}

/// The theme search dirs for a run (gh #70, gh #397): explicit `--theme`
/// paths first (directories directly, files by their parent - both
/// validated up front), then the trusted project's `.lca/themes` (project
/// beats user like the other project resources), then the user's configured
/// themes dir unless `--no-themes` skipped it. An untrusted project's theme
/// dir is never included (FR-PERM-9).
pub fn theme_extra_dirs(
    flags: &crate::CliFlags,
    cwd: &std::path::Path,
    data_dir: &std::path::Path,
    trusted: bool,
) -> Vec<std::path::PathBuf> {
    let mut dirs = Vec::new();
    for path in &flags.theme {
        if path.is_dir() {
            dirs.push(path.clone());
            continue;
        }
        let parent = path
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty());
        dirs.push(
            parent
                .map(std::path::Path::to_path_buf)
                .unwrap_or_else(|| cwd.to_path_buf()),
        );
    }
    if !flags.no_themes {
        if trusted {
            dirs.push(cwd.join(".lca").join("themes"));
        }
        dirs.push(lca_ui::theme::themes_dir(data_dir));
    }
    dirs
}

/// Read piped stdin (gh #71, pi's `readPipedStdin`): `None` on a
/// terminal, on empty input, or when `skip` (RPC mode owns stdin).
/// Overlong input truncates at the bound with the marker.
pub fn read_piped_stdin(skip: bool) -> Option<String> {
    use std::io::{IsTerminal as _, Read as _};
    if skip || std::io::stdin().is_terminal() {
        return None;
    }
    let mut bytes = Vec::new();
    let limit = INPUT_MAX_BYTES.saturating_add(1);
    if std::io::stdin()
        .take(limit)
        .read_to_end(&mut bytes)
        .is_err()
    {
        return None;
    }
    let truncated = (bytes.len() as u64) > INPUT_MAX_BYTES;
    if truncated {
        bytes.truncate(INPUT_MAX_BYTES as usize);
    }
    let mut text = String::from_utf8_lossy(&bytes).into_owned();
    // pi trims piped input; an empty pipe contributes nothing.
    text = text.trim().to_string();
    if text.is_empty() {
        return None;
    }
    if truncated {
        text.push('\n');
        text.push_str(TRUNCATED_MARKER);
    }
    Some(text)
}

/// Whether `LCA_OFFLINE` switches offline mode (gh #71, pi's
/// `isTruthyEnvFlag`): `1`, `true`, or `yes` in any case.
pub fn offline_env() -> bool {
    match std::env::var("LCA_OFFLINE") {
        Ok(value) => {
            let normalized = value.trim().to_lowercase();
            normalized == "1" || normalized == "true" || normalized == "yes"
        }
        Err(_) => false,
    }
}

/// Expand `@path` arguments (gh #71, pi's `processFileArguments`):
/// text inlines as `<file name="ABS">…</file>`, images return their
/// paths for `--attach` staging, empty files skip. Missing paths,
/// directories, and unreadable bytes refuse out loud.
pub fn expand_at_files(file_args: &[String], cwd: &Path) -> Result<(String, Vec<PathBuf>), String> {
    let mut text = String::new();
    let mut images = Vec::new();
    for arg in file_args {
        let path = cwd.join(arg);
        let absolute = if path.is_absolute() {
            path
        } else {
            cwd.join(path)
        };
        let Ok(meta) = std::fs::metadata(&absolute) else {
            return Err(format!("error: @{}: no such file", arg));
        };
        if !meta.is_file() {
            return Err(format!("error: @{}: not a file", arg));
        }
        if meta.len() == 0 {
            continue;
        }
        let bytes = std::fs::read(&absolute)
            .map_err(|err| format!("error: @{}: cannot read: {err}", arg))?;
        if lca_protocol::sniff_image_media_type(&bytes).is_some() {
            images.push(absolute.clone());
            text.push_str(&format!("<file name=\"{}\"></file>\n", absolute.display()));
            continue;
        }
        let mut content =
            String::from_utf8(bytes).map_err(|_| format!("error: @{}: not UTF-8 text", arg))?;
        // Strip a BOM like pi's reader does.
        if let Some(stripped) = content.strip_prefix('\u{feff}') {
            content = stripped.to_string();
        }
        if (content.len() as u64) > INPUT_MAX_BYTES {
            // gh #263: `String::truncate` panics when the index is not a
            // char boundary, and a 1 MiB cut into CJK/emoji/accented text
            // lands inside a multi-byte sequence. `floor_char_boundary`
            // walks back to the nearest boundary (stable since 1.80; the
            // pinned toolchain is 1.98.1) and clamps an out-of-range index
            // to the length, so this is total.
            content.truncate(content.floor_char_boundary(INPUT_MAX_BYTES as usize));
            content.push('\n');
            content.push_str(TRUNCATED_MARKER);
        }
        text.push_str(&format!(
            "<file name=\"{}\">\n{content}\n</file>\n",
            absolute.display()
        ));
    }
    Ok((text, images))
}
