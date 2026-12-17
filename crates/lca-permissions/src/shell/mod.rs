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

use std::path::Path;

mod grammar;
mod paths;
mod tokens;

use grammar::{
    denied_program_behind_indirection, multi_call_applet, positional_program_text,
    program_valued_flag, sed_script_executes,
};
use paths::{canonical, looks_like_path_on, path_ok, redirection_target};
use tokens::{segments, tokens};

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
    "source", // system / disk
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
];

/// A `git` subcommand that reaches the network or moves history off-machine.
const GIT_EGRESS: &[&str] = &[
    "push",
    "fetch",
    "pull",
    "clone",
    "remote",
    "submodule",
    "svn",
    "request-pull",
    "send-email",
];

/// Environment variables that change what a later program loads or executes.
const SENSITIVE_VARS: &[&str] = &[
    "PATH",
    "LD_PRELOAD",
    "LD_LIBRARY_PATH",
    "LD_AUDIT",
    "DYLD_INSERT_LIBRARIES",
    "PYTHONPATH",
    "PYTHONSTARTUP",
    "NODE_OPTIONS",
    "PERL5LIB",
    "RUBYLIB",
    "RUSTC_WRAPPER",
    "RUSTC",
    "BASH_ENV",
    "ENV",
    "SHELL",
    "IFS",
];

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
    let parts = segments(command, windows);
    if parts.len() != 1 {
        return false;
    }
    let toks = tokens(&parts[0], windows);
    if toks.first().map(String::as_str) != Some("git") {
        return false;
    }
    // A redirection is a write, even inside the workspace.
    for (index, token) in toks.iter().enumerate() {
        if redirection_target(token, toks.get(index + 1)).is_some() {
            return false;
        }
    }
    let args = &toks[1..];
    let Some(sub) = git_subcommand(args) else {
        return false;
    };
    if !READ_ONLY_GIT_SUBCOMMANDS.contains(&sub) {
        return false;
    }
    for token in args {
        let flag = token.split_once('=').map(|(head, _)| head).unwrap_or(token);
        if READ_ONLY_GIT_REFUSED.contains(&flag) {
            return false;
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
    let mut any = false;
    for segment in segments(command, windows) {
        if segment.trim().is_empty() {
            continue;
        }
        any = true;
        if !segment_ok(&segment, &cwd, &workspace, windows) {
            return false;
        }
    }
    any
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

/// One segment (a list/pipeline element) is workspace-scoped.
fn segment_ok(segment: &str, cwd: &Path, workspace: &Path, windows: bool) -> bool {
    let toks = tokens(segment, windows);
    if toks.is_empty() {
        return true;
    }
    // Skip leading `VAR=value` assignments; refuse a loader/env variable.
    let mut i = 0;
    while i < toks.len() {
        if !is_assignment(&toks[i]) {
            break;
        }
        let name = toks[i].split_once('=').map(|(name, _)| name).unwrap_or("");
        if SENSITIVE_VARS.iter().any(|v| v.eq_ignore_ascii_case(name)) {
            return false;
        }
        i += 1;
    }
    let Some(program) = toks.get(i) else {
        return false; // assignments only: nothing proven
    };
    if program.contains('/') && !path_ok(program, cwd, workspace) {
        return false;
    }
    let name = basename(program);
    if DENY_PROGRAMS.contains(&name.as_str()) {
        return false;
    }
    // Everything after the program: the slice every classifier below reads, so
    // "the program is token `i` and its arguments start at `i + 1`" is stated
    // once instead of at each call site.
    let args = &toks[i + 1..];
    if interpreter_inline_eval(&name, args) {
        return false;
    }
    if denied_program_behind_indirection(&name, args) {
        return false;
    }
    if let Some(applet_args) = multi_call_applet(&name, args)
        && positional_program_text(&applet_args.0, &applet_args.1)
    {
        return false;
    }
    if positional_program_text(&name, args) {
        return false;
    }
    if name == "sed" && sed_script_executes(args) {
        return false;
    }
    // GH #458: a flag whose *value* is a program (or a shell string) is the
    // gh #347 class reached another way - `vim -c ':!id'`, `tar
    // --to-command=id`, and four sibling tar flags the enumeration found.
    if program_valued_flag(&name, args) {
        return false;
    }
    if name == "git" {
        // GH #345: the subcommand can sit behind any number of global flags
        // (`git -C . push`, `git --no-pager push`). Classify past them; an
        // invocation we cannot classify is refused, never assumed benign.
        match git_subcommand(args) {
            Some(sub) if GIT_EGRESS.contains(&sub) || sub == "config" => return false,
            None => return false,
            Some(_) => {}
        }
    }
    if name == "find"
        && toks
            .iter()
            .any(|t| matches!(t.as_str(), "-exec" | "-execdir" | "-ok" | "-delete"))
    {
        return false;
    }
    if name == "cd" {
        // The `cd <project> && …` idiom is everywhere, so allow a `cd` whose
        // target resolves inside the workspace. Later relative paths resolve
        // against the original cwd, which is conservative: it can over-review,
        // never over-allow (a path that would be inside only relative to the
        // new, deeper cwd is refused).
        return match toks.get(i + 1) {
            Some(target) if !target.starts_with('-') => path_ok(target, cwd, workspace),
            _ => false,
        };
    }
    if name == "pushd" || name == "popd" {
        return false;
    }
    if name == "rm" && toks.iter().any(|t| t == "--no-preserve-root") {
        return false;
    }
    if is_package_mutation(&name, args) {
        return false;
    }
    // Every redirection target and path-like token must stay inside. The walk
    // is over `args`, so "the program itself is not a path to check here" is
    // structural rather than an index the loop has to remember.
    let mut j = 0;
    while j < args.len() {
        let token = &args[j];
        if redirection_target(token, args.get(j + 1)).is_some() {
            let target = redirection_target(token, args.get(j + 1)).unwrap_or("");
            if !path_ok(target, cwd, workspace) {
                return false;
            }
            // An attached target (`>file`) consumes one token; a bare operator
            // (`>`, `>>`, `<`, and their fd forms `2>`) consumes two. `<<`
            // never reaches here: a heredoc's target is refused above.
            let op = token.trim_start_matches(|c: char| c.is_ascii_digit());
            if matches!(op, ">" | ">>" | "<") {
                j += 2;
            } else {
                j += 1;
            }
            continue;
        }
        // `--flag=/outside/path` carries its path after `=`.
        let candidate = token.rsplit_once('=').map(|(_, v)| v).unwrap_or(token);
        if looks_like_path_on(candidate, windows) && !path_ok(candidate, cwd, workspace) {
            return false;
        }
        j += 1;
    }
    true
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

/// A package tool doing a publish or a global install (network/global state).
fn is_package_mutation(program: &str, args: &[String]) -> bool {
    let sub = args
        .iter()
        .find(|a| !a.starts_with('-'))
        .map(String::as_str)
        .unwrap_or("");
    let joined: Vec<&str> = args.iter().map(String::as_str).collect();
    match program {
        "cargo" => matches!(sub, "install" | "publish" | "login"),
        // `global` is the npm family's own verb for the global store
        // (`yarn global add x`, `pnpm global list`), so it is the same hazard
        // as the `-g`/`--global` flags - found by gh #415: the flag spelling
        // was covered and the verb spelling was not, so `yarn global add`
        // auto-approved.
        "npm" | "pnpm" | "yarn" | "bun" => {
            matches!(
                sub,
                "install" | "i" | "add" | "publish" | "exec" | "dlx" | "global"
            ) || joined.contains(&"-g")
                || joined.contains(&"--global")
        }
        "pip" | "pip3" => sub == "install",
        "go" => matches!(sub, "install" | "get"),
        "apt" | "apt-get" | "dnf" | "yum" | "pacman" | "zypper" | "apk" | "brew" | "snap"
        | "nix" => true,
        _ => false,
    }
}

/// Whether `token` is a shell assignment (`NAME=value`).
///
/// The shell's rule, no wider: a name starts with a letter or `_` and holds
/// only letters, digits and `_`. `next()` answers the empty name too, so the
/// emptiness test is not spelled twice.
fn is_assignment(token: &str) -> bool {
    let Some((name, _)) = token.split_once('=') else {
        return false;
    };
    name.chars()
        .next()
        .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
        && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
}

fn basename(program: &str) -> String {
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
