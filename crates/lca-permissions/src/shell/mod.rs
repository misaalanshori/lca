//! The shell command analyzer: decide whether a command provably stays inside
//! the workspace, so a trusted folder can auto-approve it.
//!
//! Strict by design (permission-UX plan §3.3, ADR-0039): a command that is
//! not positively workspace-scoped is sent to the user for review. A false
//! "review" costs one prompt; a false "allow" costs the trust boundary, so
//! the analyzer refuses anything it cannot reason about — command
//! substitution, `cd`, shell indirection, privilege and disk tools, egress
//! clients, and any path or redirection that leaves the workspace.
//!
//! Trusting a folder means trusting the code in it: build tools may run
//! build scripts and proc macros. The analyzer polices the *filesystem
//! boundary* and a small high-risk set, not "can this run code".
//!
//! The module is partitioned by *what a reviewer needs to see together*:
//!
//! - `tokens.rs` - the lexical layer: split on unquoted separators, then into
//!   quote-aware tokens. No path context, no policy.
//! - `paths.rs` - **every containment decision** in one file: what counts as a
//!   path, the redirection target, and `path_ok`'s lexical-plus-canonical
//!   answer. That is the security-review argument for this split, not the
//!   line count.
//! - `grammar.rs` - per-tool grammar (program text in a positional or a flag's
//!   value, wrapper indirection) and the reviewable-alternative advice.
//! - here - the decision: [`workspace_scoped`] and its per-segment
//!   classification, with the deny tables they consult.
//!
//! Split for gate 11 (the 1,200-line ceiling). Every public path resolves as
//! it did before (`lca_permissions::shell::workspace_scoped`,
//! `…::reviewable_alternative`); a probe compiles those names against the
//! rlib. Nothing here widened: the helpers a sibling now calls are `pub(super)`,
//! which is exactly the reach they had as private items in one file.

use std::path::{Path, PathBuf};

mod grammar;
mod paths;
mod tokens;
mod wrap;

pub use tokens::Reading;

use grammar::{positional_program_text, program_valued_flag, sed_script_executes};
use paths::{
    canonical, looks_like_path_on, names_link_in_cwd, path_candidates, path_ok, redirection_target,
};
use tokens::{Simple, lex};
use wrap::{program_word, real_command};

/// The reviewable form of an invocation refused for carrying a program in a
/// flag's value (gh #458), or `None` when it is not one of those refusals.
///
/// Re-exported here so it is reachable as `lca_permissions::shell::…` - the
/// refusal copy lives in the interface crates, and ADR-0039's rule is that the
/// copy tells the user what to DO. A row asserts the advice is not itself a
/// bypass.
pub use grammar::reviewable_alternative;

/// Executable extensions stripped from a program name before matching
/// (gh #347 fix-up). Windows spellings carry one; a file genuinely named
/// `x.bat` in the workspace is reached through `path_ok`, not this table.
const EXECUTABLE_SUFFIXES: &[&str] = &[".exe", ".cmd", ".bat", ".com", ".ps1"];

/// Programs that are never auto-approved under folder trust. They either
/// escalate privilege, can destroy the machine without a path argument, or
/// hide an arbitrary command behind themselves.
const DENY_PROGRAMS: &[&str] = &[
    // privilege
    "sudo",
    "su",
    "doas",
    "pkexec", // shells and indirection (the command is
    // hidden from this analyzer)
    "sh",
    "bash",
    "zsh",
    "dash",
    "ash",
    "ksh",
    "csh",
    "tcsh",
    "fish",
    "env",
    "xargs",
    "eval",
    "exec",
    "nohup",
    "setsid",
    "command",
    "builtin",
    "source",
    ".",
    "jobs",
    "compgen",
    "chdir",
    "sl",
    "set-location",
    "push-location",
    "pop-location", // system / disk
    "dd",
    "mkfs",
    "mkfs.ext4",
    "mkfs.xfs",
    "mkfs.btrfs",
    "mount",
    "umount",
    "chown",
    "chgrp",
    "chmod",
    "chattr",
    "shutdown",
    "reboot",
    "halt",
    "poweroff",
    "systemctl",
    "service",
    "init",
    "kill",
    "killall",
    "pkill",
    "iptables",
    "ip6tables",
    "nft",
    "ufw",
    "insmod",
    "rmmod",
    "modprobe",
    "sysctl", // network / egress
    "curl",
    "wget",
    "ssh",
    "scp",
    "sftp",
    "rsync",
    "nc",
    "ncat",
    "netcat",
    "socat",
    "telnet",
    "ftp",
    "tftp", // Windows (gh #630): the same hazard reached through the platform's
    // own names. `cmd` and `wsl` hide an arbitrary command behind themselves;
    // `rundll32`, `mshta` and `regsvr32` run code out of a file or a URL;
    // `certutil` and `bitsadmin` fetch and decode one. They are denied on every
    // platform, not only on Windows: the names cost nothing where the program
    // does not exist (or is a different tool), and a command that names one is
    // exactly the command a reviewer should see.
    "cmd",
    "wsl",
    "rundll32",
    "mshta",
    "regsvr32",
    "certutil",
    "bitsadmin",
    // run their argument (gh #756)
    "chrt",
    "chroot",
    "flock",
    "ltrace",
    "nsenter",
    "parallel",
    "script",
    "strace",
    "systemd-run",
    "taskset",
    "unshare",
    "watch",
    // change what a later word runs (gh #756)
    "alias",
    "bind",
    "complete",
    "declare",
    "enable",
    "hash",
    "mapfile",
    "readarray",
    "readonly",
    "trap",
    "typeset",
    // run something later (gh #756)
    "at",
    "crontab",
    // fetch and run a package (gh #756)
    "bunx",
    "npx",
    "pipx",
    "pnpx",
    "uvx",
    // PowerShell's names for the same (gh #756)
    "icm",
    "ii",
    "iex",
    "invoke-command",
    "invoke-expression",
    "invoke-item",
    "invoke-restmethod",
    "invoke-webrequest",
    "irm",
    "iwr",
    "nal",
    "new-alias",
    "sal",
    "saps",
    "set-alias",
    "start-bitstransfer",
    "start-process",
];

/// Subcommands that stay in the folder and run nothing that the command line names.
const GIT_LOCAL: &[&str] = &[
    "add",
    "am",
    "annotate",
    "apply",
    "archive",
    "bisect",
    "blame",
    "branch",
    "cat-file",
    "check-attr",
    "check-ignore",
    "checkout",
    "cherry",
    "cherry-pick",
    "clean",
    "commit",
    "count-objects",
    "describe",
    "diff",
    "diff-files",
    "diff-index",
    "diff-tree",
    "for-each-ref",
    "format-patch",
    "fsck",
    "gc",
    "grep",
    "hash-object",
    "init",
    "log",
    "ls-files",
    "ls-tree",
    "merge",
    "merge-base",
    "merge-file",
    "merge-tree",
    "mv",
    "name-rev",
    "notes",
    "prune",
    "range-diff",
    "rebase",
    "reflog",
    "reset",
    "restore",
    "rev-list",
    "rev-parse",
    "revert",
    "rm",
    "shortlog",
    "show",
    "show-branch",
    "show-ref",
    "stash",
    "status",
    "switch",
    "symbolic-ref",
    "tag",
    "update-index",
    "update-ref",
    "version",
    "whatchanged",
    "worktree",
    "write-tree",
];

/// Variables a command may set for itself. Each picks a mode; none names a program or a path.
pub(super) const ALLOWED_VARS: &[&str] = &[
    "CARGO_INCREMENTAL",
    "CGO_ENABLED",
    "CI",
    "DEBUG",
    "FORCE_COLOR",
    "GOARCH",
    "GOOS",
    "LANG",
    "NODE_ENV",
    "NO_COLOR",
    "PYTHONDONTWRITEBYTECODE",
    "PYTHONUNBUFFERED",
    "RUST_BACKTRACE",
    "RUST_LOG",
    "RUST_TEST_THREADS",
    "TERM",
    "TZ",
];
/// Variable-name prefixes a command may set for itself.
pub(super) const ALLOWED_VAR_PREFIXES: &[&str] = &["CARGO_TERM_", "LC_"];

/// Inline-evaluation/module flags on language runtimes (gh #347). The code
/// they carry is not in the workspace, so nothing about it can be reasoned
/// about; a match sends the whole segment to review. Script-file
/// invocations (`python3 scripts/run.py`) stay scoped - the folder's own
/// code is trusted by the folder-trust contract.
const INTERPRETER_EVAL_FLAGS: &[(&str, &[&str])] = &[
    ("python", &["-c", "-m"]),
    ("python3", &["-c", "-m"]),
    ("pypy", &["-c", "-m"]),
    ("pypy3", &["-c", "-m"]),
    ("node", &["-e", "--eval", "-p", "--print"]),
    ("nodejs", &["-e", "--eval", "-p", "--print"]),
    ("bun", &["-e", "--eval", "-p", "--print"]),
    ("deno", &["-e", "--eval", "-p", "--print"]),
    ("perl", &["-e", "-E"]),
    ("ruby", &["-e"]),
    ("php", &["-r"]),
    ("lua", &["-e"]),
    ("pwsh", &["-c", "-command", "-encodedcommand"]),
    ("powershell", &["-c", "-command", "-encodedcommand"]),
];

/// Whether `command`, run with `cwd`, provably stays inside `workspace`.
pub fn workspace_scoped(command: &str, cwd: &Path, workspace: &Path) -> bool {
    workspace_scoped_on(command, cwd, workspace, cfg!(windows))
}

/// Which readings apply for the chosen shell and platform (gh #756).
fn readings(shell: Option<Reading>, windows: bool) -> &'static [Reading] {
    use Reading::{Cmd, Posix, PowerShell};
    match (shell, windows) {
        (Some(PowerShell), _) => &[PowerShell],
        (Some(Cmd), _) => &[Cmd],
        (_, false) => &[Posix],
        // An extension's process call is checked as text too, and there `\` is literal.
        (Some(Posix), true) => &[Posix, PowerShell],
        (None, true) => &[Posix, Cmd, PowerShell],
    }
}

/// Git inspection subcommands a read-only role may run through the shell
/// tool (gh #409 §4.2). Only reads refs, the index and workspace files; none
/// moves history or reaches the network.
const READ_ONLY_GIT_SUBCOMMANDS: &[&str] = &[
    "diff",
    "log",
    "show",
    "status",
    "rev-parse",
    "blame",
    "ls-files",
    "describe",
    "diff-tree",
];

/// Flags that turn a read-only-looking git inspection into a write or an
/// external program launch, or move the inspection outside the workspace.
/// Refused in addition to `git_subcommand`'s own `-c`/`--exec-path` refusal.
const READ_ONLY_GIT_REFUSED: &[&str] = &[
    "--output",
    "--ext-diff",
    "--textconv",
    "--no-index",
    "--open-files-in-pager",
    "--show-signature",
    "-C",
    "--git-dir",
    "--work-tree",
    "--namespace",
    "--config-env",
    "--exec-path",
    "--super-prefix",
];

/// Whether `command` is **one** read-only `git` inspection invocation
/// (gh #409 §4.2): no shell operators, substitutions, redirections, global
/// path redirection, or write/external-program flags.
///
/// Used by the `reviewer` delegate role's child (`LCA_READ_ONLY_SHELL`).
/// Deliberately narrower than git itself: a command git would prove harmless
/// but this table cannot classify is refused rather than assumed.
pub fn read_only_git(command: &str) -> bool {
    read_only_git_on(command, cfg!(windows))
}

/// [`read_only_git`] with the platform rule as a parameter (gh #630's test
/// shape): the Windows `%` expansion is reachable from both platform jobs.
fn read_only_git_on(command: &str, windows: bool) -> bool {
    if command.trim().is_empty() {
        return false;
    }
    if command.contains('`')
        || command.contains("<(")
        || command.contains(">(")
        || command.contains('$')
        || (windows && carries_cmd_expansion(command))
    {
        return false;
    }
    for reading in readings(None, windows) {
        let Some(commands) = lex(command, *reading) else {
            return false;
        };
        if commands.len() != 1 || !commands[0].redirects.is_empty() {
            return false;
        }
        let words = &commands[0].words;
        if words.first().map(String::as_str) != Some("git") {
            return false;
        }
        let args = &words[1..];
        let Some(sub) = git_subcommand(args) else {
            return false;
        };
        if !READ_ONLY_GIT_SUBCOMMANDS.contains(&sub) {
            return false;
        }
        for token in args {
            let base = token.split_once('=').map(|(head, _)| head).unwrap_or(token);
            if READ_ONLY_GIT_REFUSED
                .iter()
                .any(|flag| is_flag(token, flag) || base == *flag)
            {
                return false;
            }
        }
    }
    true
}

/// [`workspace_scoped`] with the platform rule as a parameter (gh #630).
///
/// On Windows a command reaches a `cmd` wrapper - the shell ladder writes a
/// `.cmd` temp script rather than passing argv - so `%VAR%` is substituted
/// before the program sees it, and a batch argument (`%1`, `%*`, `%~dp0`) is
/// replaced outright. Neither is visible to a lexical analyzer, so both are
/// refused there. The flag is a parameter for the same reason
/// `looks_like_path_on` takes one: this is a security decision, and a
/// Windows-only row could not reach it from the job that runs the sweep.
pub fn workspace_scoped_on(command: &str, cwd: &Path, workspace: &Path, windows: bool) -> bool {
    workspace_scoped_with(command, cwd, workspace, None, windows)
}

/// [`workspace_scoped`] when the shell that runs the command is known.
pub fn workspace_scoped_for(
    command: &str,
    cwd: &Path,
    workspace: &Path,
    shell: Option<Reading>,
) -> bool {
    workspace_scoped_with(command, cwd, workspace, shell, cfg!(windows))
}

/// [`workspace_scoped`] with the shell reading and platform rule as parameters.
pub fn workspace_scoped_with(
    command: &str,
    cwd: &Path,
    workspace: &Path,
    shell: Option<Reading>,
    windows: bool,
) -> bool {
    if command.trim().is_empty() {
        return false;
    }
    // Command substitution, process substitution, and variable expansion can
    // all hide a path or a program from this analyzer. The `$` clause covers
    // both `$(` and `${`, so they are not spelled separately: one guard is one
    // decision (a second spelling of it is a second thing that can rot).
    if command.contains('`')
        || command.contains("<(")
        || command.contains(">(")
        || command.contains('$')
    {
        return false;
    }
    if windows && carries_cmd_expansion(command) {
        return false;
    }
    let workspace = canonical(workspace);
    let cwd = canonical(cwd);
    for reading in readings(shell, windows) {
        let Some(commands) = lex(command, *reading) else {
            return false;
        };
        if commands.is_empty() {
            return false;
        }
        let mut folders = vec![cwd.clone()];
        for simple in &commands {
            if !segment_ok(simple, &mut folders, &workspace, *reading, windows) {
                return false;
            }
        }
    }
    true
}

/// Whether `command` carries a `cmd` expansion: `%NAME%`, `%1`/`%*`/`%~dp0`.
///
/// `cmd` substitutes these before the program runs, and the analyzer sees the
/// text, not the result - so a path or a program can arrive through one. A
/// literal `%` that cmd would not touch (`printf '%s'`, `%%`) is left alone: the
/// pair is what makes it an expansion, and `%%` is the batch escape for a
/// literal one.
fn carries_cmd_expansion(command: &str) -> bool {
    let bytes = command.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] != b'%' {
            i += 1;
            continue;
        }
        if bytes.get(i + 1) == Some(&b'%') {
            i += 2; // the escaped literal
            continue;
        }
        let rest = &command[i + 1..];
        if let Some(first) = rest.chars().next()
            && (first == '*' || first == '~' || first.is_ascii_digit())
        {
            return true;
        }
        match rest.find('%') {
            // `%NAME%`: a non-empty, whitespace-free body between two percent
            // signs. `date +%Y%m%d` matches too; one prompt for a harmless
            // format string is the price of not being able to see what a name
            // becomes, and a false review is what this analyzer prefers over a
            // false allow.
            Some(len) if len > 0 && !rest[..len].chars().any(char::is_whitespace) => return true,
            Some(_) => {}
            None => return false,
        }
        i += 1;
    }
    false
}

/// Whether `token` is `flag`, or an unambiguous shortened spelling of a long
/// flag (the part before `=` starts `--`, is longer than two characters, and
/// `flag` starts with it; gh #756).
fn is_flag(word: &str, flag: &str) -> bool {
    let base = word.split_once('=').map(|(head, _)| head).unwrap_or(word);
    base.starts_with("--") && base.len() > 2 && flag.starts_with(base)
}

/// PowerShell provider or drive paths: `FileSystem::C:\…`, `HKCU:\…`.
fn powershell_provider_path(word: &str) -> bool {
    if word.contains("::") {
        return true;
    }
    for (chars_before, (idx, ch)) in word.char_indices().enumerate() {
        if ch == ':' && chars_before >= 2 {
            let drive = &word[..idx];
            let next = word[idx + 1..].chars().next();
            if drive.chars().all(|c| c.is_ascii_alphanumeric())
                && (next.is_none() || matches!(next, Some('\\' | '/')))
            {
                return true;
            }
        }
    }
    false
}

/// Whether a POSIX word has a dot-leading component that a shell glob could
/// expand into `..` (gh #792).
fn posix_dot_pattern(word: &str) -> bool {
    word.split('/').any(|component| {
        component.starts_with('.') && component.chars().any(|c| matches!(c, '*' | '?' | '['))
    })
}

/// Whether `token` is a path-shaped word (or a link in `cwd`) that escapes.
fn path_word_ok(word: &str, cwd: &Path, workspace: &Path, windows: bool, reading: Reading) -> bool {
    if reading == Reading::Posix && posix_dot_pattern(word) {
        return false;
    }
    if looks_like_path_on(word, windows) || names_link_in_cwd(word, cwd) {
        path_ok(word, cwd, workspace, windows)
    } else {
        true
    }
}

/// One simple command is workspace-scoped in every folder it can run in.
fn segment_ok(
    command: &Simple,
    folders: &mut Vec<PathBuf>,
    workspace: &Path,
    reading: Reading,
    windows: bool,
) -> bool {
    for folder in folders.iter() {
        for redirect in &command.redirects {
            if matches!(redirect.op, ">&" | "<&")
                && redirect.target.starts_with('-')
                && redirect.target != "-"
            {
                return false;
            }
            if let Some(target) = redirection_target(redirect)
                && ((reading == Reading::Posix && posix_dot_pattern(target))
                    || !path_ok(target, folder, workspace, windows))
            {
                return false;
            }
        }
    }
    if command.words.is_empty() {
        return true;
    }
    if reading == Reading::PowerShell
        && command
            .words
            .iter()
            .chain(command.redirects.iter().map(|redirect| &redirect.target))
            .any(|word| powershell_provider_path(word))
    {
        return false;
    }
    let program_ok = |word: &str| {
        folders
            .iter()
            .all(|folder| path_word_ok(word, folder, workspace, windows, reading))
    };
    let Some(words) = real_command(&command.words, &program_ok, reading) else {
        return false;
    };
    let Some(raw_program) = words.first() else {
        return false;
    };
    let program = program_word(raw_program, reading);
    let lower_program = program.to_ascii_lowercase();
    if lower_program.starts_with("cd")
        && lower_program
            .chars()
            .nth(2)
            .is_some_and(|c| matches!(c, '\\' | '/' | '.' | '~'))
    {
        return false;
    }
    let name = basename(program);
    if DENY_PROGRAMS.contains(&name.as_str()) {
        return false;
    }
    let args = &words[1..];
    if name == "export"
        && (args.is_empty()
            || !args.iter().all(|arg| {
                is_assignment(arg)
                    && arg
                        .split_once('=')
                        .map(|(var, _)| {
                            ALLOWED_VARS.contains(&var)
                                || ALLOWED_VAR_PREFIXES
                                    .iter()
                                    .any(|prefix| var.starts_with(prefix))
                        })
                        .unwrap_or(false)
            }))
    {
        return false;
    }
    if reading == Reading::Cmd && name == "set" && args.iter().any(|arg| arg.contains('=')) {
        return false;
    }
    if is_powershell(&name) && !powershell_file_only(args, folders, workspace, windows) {
        return false;
    }
    if interpreter_inline_eval(&name, args) || interpreter_script_missing(&name, args) {
        return false;
    }
    if positional_program_text(&name, args) {
        return false;
    }
    if name == "sed" && sed_script_executes(args) {
        return false;
    }
    if program_valued_flag(&name, args) {
        return false;
    }
    if name == "git" {
        match git_subcommand(args) {
            Some(sub) if GIT_LOCAL.contains(&sub) => {
                if git_args_refused(sub, args) {
                    return false;
                }
            }
            _ => return false,
        }
    }
    if name == "find"
        && args.iter().any(|arg| {
            matches!(
                arg.as_str(),
                "-exec" | "-execdir" | "-ok" | "-okdir" | "-delete"
            )
        })
    {
        return false;
    }
    if name == "cd" {
        // The `cd <project> && …` idiom is everywhere, so allow a `cd` whose
        // target resolves inside the workspace. Every later command is checked
        // in every folder the line can be in: the old folders stay because the
        // `cd` can fail, and each passing target adds a new possibility.
        let Some(target) = args.first() else {
            return false;
        };
        if target.starts_with('-') {
            return false;
        }
        let mut next = Vec::new();
        for folder in folders.iter() {
            if !path_ok(target, folder, workspace, windows) {
                return false;
            }
            next.push(crate::scope::canonicalize_deepest(&folder.join(target)));
        }
        for folder in next {
            if !folders.contains(&folder) {
                folders.push(folder);
            }
        }
        return folders.len() <= 8;
    }
    if name == "pushd" || name == "popd" {
        return false;
    }
    if name == "rm" && args.iter().any(|arg| arg == "--no-preserve-root") {
        return false;
    }
    if is_package_mutation(&name, args) {
        return false;
    }
    for token in args {
        for candidate in path_candidates(&name, token, reading) {
            if !folders
                .iter()
                .all(|folder| path_word_ok(&candidate, folder, workspace, windows, reading))
            {
                return false;
            }
        }
    }
    true
}

/// Refused arguments on an approved git subcommand (gh #756).
fn git_args_refused(sub: &str, args: &[String]) -> bool {
    match sub {
        "rebase" => args.iter().any(|word| {
            is_flag(word, "--exec")
                || (word.starts_with('-') && !word.starts_with("--") && word.contains('x'))
        }),
        "grep" => args.iter().any(|word| {
            is_flag(word, "--open-files-in-pager")
                || (word.starts_with('-') && !word.starts_with("--") && word.contains('O'))
        }),
        "archive" => args
            .iter()
            .any(|word| is_flag(word, "--exec") || is_flag(word, "--remote")),
        "apply" | "am" => args.iter().any(|word| is_flag(word, "--unsafe-paths")),
        "bisect" => args.iter().any(|word| word == "run"),
        _ => false,
    }
}

/// `git` global flags whose value is the NEXT token when written detached
/// (`-C <dir>`, `-c <kv>`). The `=`-attached form (`--git-dir=x`) consumes
/// only itself and is handled separately.
const GIT_FLAG_TAKES_ARG: &[&str] = &[
    "-C",
    "-c",
    "--git-dir",
    "--work-tree",
    "--namespace",
    "--config-env",
];

/// `git` global flags that make the invocation unclassifiable, so the caller
/// refuses: `-c`/`--config-env` reconfigure git (transport helpers, hooks,
/// aliases - `git -c alias.p='!cmd' p` runs `cmd`), and `--exec-path`/
/// `--super-prefix` redirect where git finds its subcommands (arbitrary
/// execution).
const GIT_FLAG_REFUSE: &[&str] = &["-c", "--config-env", "--exec-path", "--super-prefix"];

/// The subcommand of a `git` invocation, skipping global flags and their
/// option-arguments. `args` is the tokens after `git`.
///
/// `None` means "cannot classify" and the caller refuses: a config override,
/// an exec-path redirect, a dangling flag-argument, or no subcommand at all.
fn git_subcommand(args: &[String]) -> Option<&str> {
    let mut i = 0;
    while i < args.len() {
        let token = args[i].as_str();
        // An `=`-attached flag consumes only itself.
        if let Some((base, _)) = token.split_once('=') {
            if GIT_FLAG_REFUSE.contains(&base) {
                return None;
            }
            i += 1;
            continue;
        }
        if token.starts_with('-') {
            if GIT_FLAG_REFUSE.contains(&token) {
                return None;
            }
            if GIT_FLAG_TAKES_ARG.contains(&token) {
                // The next token is this flag's argument; a dangling one is
                // refused (the loop's bound check returns `None`).
                i += 2;
                continue;
            }
            // `--` ends option parsing; the next token is the subcommand.
            if token == "--" {
                return args.get(i + 1).map(String::as_str);
            }
            i += 1;
            continue;
        }
        return Some(token);
    }
    None
}

/// Whether a language runtime invocation carries an inline-eval/module flag
/// (gh #347): the code is not in the workspace. `args` is the tokens after
/// the program. A flag may follow other flags, so every token is scanned;
/// `=`-attached forms (`--eval=code`) match on their base.
fn interpreter_inline_eval(program: &str, args: &[String]) -> bool {
    let Some((name, flags)) = INTERPRETER_EVAL_FLAGS
        .iter()
        .find(|(name, _)| interpreter_name_matches(program, name))
    else {
        return false;
    };
    args.iter().any(|token| {
        flags.iter().any(|flag| eval_flag_matches(token, flag))
            || interpreter_flag_group(name, token)
            // Gh #630: PowerShell binds an *unambiguous prefix* of a parameter
            // name, so the long spellings in the table are not the only ones -
            // `-enc`, `-enco`, `-encoded` all bind `-EncodedCommand`, and
            // `-co*` binds `-Command`. `-e` and `-en`-versus-`-Ex` are left to
            // the same rule: a three-character prefix of the flag is what is
            // matched, and a shorter one is either in the table (`-c`) or
            // ambiguous enough that PowerShell itself refuses it.
            || (is_powershell(name) && powershell_binds_a_prefix(token))
    })
}

/// Whether a single-dash letter group on a language runtime contains an
/// eval letter before any letter that takes a value (gh #790).
fn interpreter_flag_group(program: &str, token: &str) -> bool {
    let Some((eval, value)) = interpreter_group_spec(program) else {
        return false;
    };
    let Some(group) = token.strip_prefix('-') else {
        return false;
    };
    if group.is_empty() || group.starts_with('-') {
        return false;
    }
    for ch in group.chars() {
        if value.contains(&ch) {
            return false;
        }
        if eval.contains(&ch) {
            return true;
        }
        if !ch.is_ascii_alphabetic() {
            return false;
        }
    }
    false
}

fn interpreter_group_spec(program: &str) -> Option<(&'static [char], &'static [char])> {
    if interpreter_name_matches(program, "python") || interpreter_name_matches(program, "pypy") {
        Some((&['c'], &['W', 'X', 'm']))
    } else if interpreter_name_matches(program, "perl") {
        Some((&['e', 'E'], &['I', 'M', 'm']))
    } else if interpreter_name_matches(program, "ruby") {
        Some((&['e'], &['I', 'r']))
    } else if interpreter_name_matches(program, "php") {
        Some((&['r'], &[]))
    } else if interpreter_name_matches(program, "lua") {
        Some((&['e'], &[]))
    } else if interpreter_name_matches(program, "node") || program == "nodejs" {
        Some((&['e', 'p'], &[]))
    } else {
        None
    }
}

/// Whether an interpreter has no script operand, or reads it from stdin
/// (gh #790). `--version`, `-V`, `-v` and `--help` alone stay allowed.
fn interpreter_script_missing(program: &str, args: &[String]) -> bool {
    let Some(value_taking) = interpreter_value_taking(program) else {
        return false;
    };
    if is_version_or_help(args) {
        return false;
    }
    let mut i = 0usize;
    while i < args.len() {
        let arg = &args[i];
        if arg == "--" {
            return match args.get(i + 1) {
                None => true,
                Some(script) => is_stdin_script(script),
            };
        }
        if arg == "-" {
            return true;
        }
        if let Some(rest) = arg.strip_prefix('-') {
            if rest.starts_with('-') {
                i += 1;
                continue;
            }
            let chars: Vec<char> = rest.chars().collect();
            let mut consumes_next = false;
            for (index, ch) in chars.iter().enumerate() {
                if value_taking.contains(ch) {
                    consumes_next = index + 1 == chars.len();
                    break;
                }
            }
            i += if consumes_next { 2 } else { 1 };
            continue;
        }
        return is_stdin_script(arg);
    }
    true
}

fn interpreter_value_taking(program: &str) -> Option<&'static [char]> {
    if interpreter_name_matches(program, "python") || interpreter_name_matches(program, "pypy") {
        Some(&['W', 'X', 'm'])
    } else if interpreter_name_matches(program, "perl") {
        Some(&['I', 'M', 'm'])
    } else if interpreter_name_matches(program, "ruby") {
        Some(&['I', 'r'])
    } else if interpreter_name_matches(program, "php")
        || interpreter_name_matches(program, "lua")
        || interpreter_name_matches(program, "node")
        || program == "nodejs"
    {
        Some(&[])
    } else {
        None
    }
}

fn is_stdin_script(script: &str) -> bool {
    script == "-" || script == "/dev/stdin"
}

/// Whether `args` are exactly one version or help flag (gh #790).
pub(super) fn is_version_or_help(args: &[String]) -> bool {
    args.len() == 1
        && matches!(
            args[0].to_ascii_lowercase().as_str(),
            "--version" | "-v" | "--help"
        )
}

/// PowerShell only runs a workspace script file (`-File`); code flags and a
/// positional command ask, while `-Version` alone stays allowed (gh #790).
fn powershell_file_only(
    args: &[String],
    folders: &[PathBuf],
    workspace: &Path,
    windows: bool,
) -> bool {
    if args.len() == 1 && args[0].eq_ignore_ascii_case("-version") {
        return true;
    }
    let mut i = 0usize;
    let mut file = None;
    while i < args.len() {
        let arg = &args[i];
        let lower = arg.to_ascii_lowercase();
        if matches!(lower.as_str(), "-e" | "-ec") || powershell_binds_a_prefix(arg) {
            return false;
        }
        if is_powershell_file_flag(&lower) {
            let Some(path) = args.get(i + 1) else {
                return false;
            };
            file = Some(path.as_str());
            i += 2;
            continue;
        }
        i += 1;
    }
    let Some(path) = file else {
        return false;
    };
    if path.starts_with('-') {
        return false;
    }
    folders
        .iter()
        .all(|folder| path_word_ok(path, folder, workspace, windows, Reading::PowerShell))
}

fn is_powershell_file_flag(lower: &str) -> bool {
    lower.starts_with("-f") && "-file".starts_with(lower)
}

/// Whether this table entry is one of the PowerShell hosts.
fn is_powershell(name: &str) -> bool {
    name == "pwsh" || name == "powershell"
}

/// Whether `token` abbreviates a PowerShell flag that carries inline code.
///
/// The dangerous spellings are prefixes, not typos: `pwsh -enc <base64>` runs a
/// program the analyzer cannot read, while the table only matched
/// `-EncodedCommand` spelled out. A three-character minimum keeps `-c` (already
/// exact in the table) and a stray two-letter token out of it.
fn powershell_binds_a_prefix(token: &str) -> bool {
    let lower = token.to_ascii_lowercase();
    lower.len() >= 3
        && ["-command", "-encodedcommand"]
            .iter()
            .any(|flag| flag.starts_with(&lower))
}

/// Whether a program name is `name` or `name` with a version suffix
/// (gh #347 fix-up): `python3.12`, `python2.7`, `pypy3.10`, `python3.13t`
/// all match their base runtime, but `node_modules` or `python3x` do not.
/// The suffix class is tight on purpose - digits, dots, and one trailing
/// `t` (free-threaded CPython) - so a same-prefix non-interpreter can
/// never match.
fn interpreter_name_matches(program: &str, name: &str) -> bool {
    if program == name {
        return true;
    }
    let Some(rest) = program.strip_prefix(name) else {
        return false;
    };
    // A version suffix: digits and dots, optionally a trailing `t`
    // (free-threaded CPython). Anything else - `_modules`, `x`, `-config` -
    // is a different program.
    let body = rest.strip_suffix('t').unwrap_or(rest);
    !body.is_empty() && body.chars().all(|c| c.is_ascii_digit() || c == '.')
}

/// Whether a token carries `flag` (gh #347 fix-up): exact, `=`-attached
/// (`--eval=x`), or - for a single-letter flag - the glued short form the
/// real idioms use (`-c'print(1)'` tokenizes to `-cprint(1)`, `-eprint 1`).
/// A long flag is never matched by prefix, and `--`-prefixed tokens never
/// take the glued path.
fn eval_flag_matches(token: &str, flag: &str) -> bool {
    if let Some((base, _)) = token.split_once('=') {
        return base.eq_ignore_ascii_case(flag);
    }
    if token.eq_ignore_ascii_case(flag) {
        return true;
    }
    // The glued short form: a one-letter flag (`-c`) followed by its argument
    // in the same token (`-c'print(1)'` tokenizes to `-cprint(1)`).
    //
    // Three clauses, each carrying a distinct fact, because two spellings of
    // one fact are two things a later edit can leave disagreeing: the flag is a
    // single letter (`len == 2`), and the token *starts with* it. A long flag
    // (`--eval`) needs no exclusion: its first two characters are `--`, which
    // is not any two-character flag, so the comparison alone keeps it out. A
    // token of exactly the flag's length is the exact match returned above.
    flag.len() == 2
        && token
            .get(..2)
            .is_some_and(|head| head.eq_ignore_ascii_case(flag))
}

/// Whether the tool's verb is one of `verbs`. With an option first, any later
/// match counts, because the option may take a value (gh #756).
fn verb_is(args: &[String], verbs: &[&str]) -> bool {
    let args = match args.first() {
        Some(first) if first.starts_with('+') => &args[1..], // `cargo +nightly`
        _ => args,
    };
    match args.first() {
        Some(first) if !first.starts_with('-') => verbs.contains(&first.as_str()),
        _ => args.iter().any(|arg| verbs.contains(&arg.as_str())),
    }
}

/// A package tool doing a publish or a global install (network/global state).
fn is_package_mutation(program: &str, args: &[String]) -> bool {
    match program {
        "cargo" => verb_is(args, &["install", "publish", "login"]),
        // `global` is the npm family's own verb for the global store
        // (`yarn global add x`, `pnpm global list`), so it is the same hazard
        // as the `-g`/`--global` flags - found by gh #415: the flag spelling
        // was covered and the verb spelling was not, so `yarn global add`
        // auto-approved.
        "npm" | "pnpm" | "yarn" | "bun" => npm_family_mutation(args),
        _ if interpreter_name_matches(program, "pip") => verb_is(args, &["install"]),
        "go" => verb_is(args, &["install", "get"]) || args.iter().any(|arg| arg.contains('@')),
        "uv" => verb_is(args, &["tool", "pip"]),
        "apt" | "apt-get" | "dnf" | "yum" | "pacman" | "zypper" | "apk" | "brew" | "snap"
        | "nix" => true,
        _ => false,
    }
}

/// The npm-family verbs that stay scoped; everything else asks (gh #790).
const NPM_ALLOWED_VERBS: &[&str] = &[
    "run",
    "run-script",
    "test",
    "t",
    "start",
    "stop",
    "ls",
    "list",
    "outdated",
    "why",
    "view",
    "version",
];

fn npm_family_mutation(args: &[String]) -> bool {
    let joined: Vec<&str> = args.iter().map(String::as_str).collect();
    if joined.contains(&"-g") || joined.contains(&"--global") {
        return true;
    }
    let Some(first) = args.first() else {
        return true;
    };
    if args.len() == 1 && matches!(first.as_str(), "-v" | "--version") {
        return false;
    }
    if first.starts_with('-') || !NPM_ALLOWED_VERBS.contains(&first.as_str()) {
        return true;
    }
    if first == "version" && args[1..].iter().any(|arg| !arg.starts_with('-')) {
        return true;
    }
    false
}

/// Whether `token` is a shell assignment (`NAME=value`).
///
/// The shell's rule, no wider: a name starts with a letter or `_` and holds
/// only letters, digits and `_`. `next()` answers the empty name too, so the
/// emptiness test is not spelled twice.
pub(super) fn is_assignment(token: &str) -> bool {
    let Some((name, _)) = token.split_once('=') else {
        return false;
    };
    name.chars()
        .next()
        .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
        && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
}

pub(super) fn basename(program: &str) -> String {
    let name = program.rsplit(['/', '\\']).next().unwrap_or(program);
    // Strip a known executable extension before matching (gh #347 fix-up):
    // on Windows every spelling that exists there carries one (`python.exe`,
    // `bash.exe`, `node.exe`), and the pre-fix code let them miss both the
    // eval table and `DENY_PROGRAMS`. Case-insensitive, like the rest of
    // the name matching; a name with no extension is returned unchanged.
    let stem = EXECUTABLE_SUFFIXES
        .iter()
        .find_map(|suffix| {
            name.len()
                .checked_sub(suffix.len())
                .filter(|_| name.to_ascii_lowercase().ends_with(suffix))
                .map(|cut| &name[..cut])
        })
        .unwrap_or(name);
    stem.to_ascii_lowercase()
}

// Gh #339 finding 1's uniqueness row lives in its own file: `DENY_PROGRAMS` is a
// 120-line table, so a row about the table is exactly what should not add to
// this file's length.
#[cfg(test)]
mod deny_tests;

// The behaviour rows live in `tests.rs`; a plain `mod tests;` finds it because
// `mod.rs` owns this directory, so every test path stays `shell::tests::<row>`
// (gh #557: a renamed security row would be worse than a longer file).
// Re-indenting the block is the only change it took.
#[cfg(test)]
mod tests;
