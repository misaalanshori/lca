//! Where a shell token points, and whether that is inside the workspace.
//!
//! This file holds **every containment decision** the analyzer makes - the one
//! question a security reviewer asks of `lca-permissions`: "given a token, can
//! this say it stays inside the folder?". The lexical answer
//! ([`looks_like_path_on`], the redirection target) and the filesystem answer
//! ([`path_ok`], gh #346's symlink check) sit together on purpose, next to the
//! one table that is safe to name anywhere ([`DEV_SAFE`]).
//!
//! Split from the analyzer file for gate 11 (the 1,200-line ceiling); the code,
//! its comments and its guards are unchanged.

use std::path::{Path, PathBuf};

use super::tokens::{Reading, Redirect};

/// Paths that are safe redirection/read targets anywhere.
const DEV_SAFE: &[&str] = &["/dev/null", "/dev/stdin", "/dev/stdout", "/dev/stderr"];

/// The path a redirection needs checked. `None` means a descriptor
/// redirection that names no path: `>&`/`<&` with `-` or digits (and an
/// optional trailing `-`).
pub(super) fn redirection_target(redirect: &Redirect) -> Option<&str> {
    if matches!(redirect.op, ">&" | "<&") {
        let target = redirect.target.as_str();
        if target == "-" {
            return None;
        }
        let core = target.strip_suffix('-').unwrap_or(target);
        if !core.is_empty() && core.chars().all(|c| c.is_ascii_digit()) {
            return None;
        }
    }
    Some(redirect.target.as_str())
}

/// Whether `token` names a symbolic link directly in `cwd` (a bare name that
/// is not path-shaped but still resolves through a link, gh #756).
pub(super) fn names_link_in_cwd(token: &str, cwd: &Path) -> bool {
    if token.is_empty() {
        return false;
    }
    let raw = Path::new(token);
    let path = if raw.is_absolute() {
        raw.to_path_buf()
    } else {
        cwd.join(raw)
    };
    std::fs::symlink_metadata(path)
        .map(|meta| meta.file_type().is_symlink())
        .unwrap_or(false)
}

/// Every string in `word` that could be a path (gh #756, gh #789).
pub(super) fn path_candidates(program: &str, word: &str, reading: Reading) -> Vec<String> {
    let mut parts: Vec<&str> = Vec::new();
    match reading {
        Reading::PowerShell => {
            for piece in word.split(',') {
                if piece.starts_with('-')
                    && let Some((head, rest)) = piece.split_once(':')
                {
                    parts.push(head);
                    parts.push(rest);
                } else {
                    parts.push(piece);
                }
            }
        }
        Reading::Cmd => {
            for piece in word.split([',', '=']) {
                parts.push(piece);
            }
        }
        Reading::Posix => parts.push(word),
    }
    let mut out = Vec::new();
    for part in parts {
        if !part.is_empty() {
            out.push(part.to_string());
        }
        for (idx, _) in part.match_indices('=') {
            let rest = &part[idx + 1..];
            if !rest.is_empty() {
                out.push(rest.to_string());
            }
        }
        // `cut -d/`, `paste -d/`, `sort -t:`, `join -t:`, `column -s,`: the glued
        // option's one-character value is data, not a path.
        if skip_option_path(program, part) {
            continue;
        }
        if part.starts_with('-') && !part.starts_with("--") {
            let mut chars = part.chars();
            chars.next();
            if let Some(first) = chars.next() {
                let rest = &part[1 + first.len_utf8()..];
                if !rest.is_empty() {
                    out.push(rest.to_string());
                }
            }
            if let Some(suffix) = option_path_suffix(part)
                && !out.iter().any(|candidate| candidate == suffix)
            {
                out.push(suffix.to_string());
            }
        }
    }
    out
}

/// Rule 4 of `path_candidates`: `-abc/rest` where only ASCII letters stand
/// before the first `/`, `\`, `~` or `..`; skipped for `-I`, `-L`, `-D`,
/// whose value is the whole rest.
fn option_path_suffix(word: &str) -> Option<&str> {
    if !word.starts_with('-') || word.starts_with("--") {
        return None;
    }
    let after = &word[1..];
    if matches!(after.chars().next(), Some('I' | 'L' | 'D')) {
        return None;
    }
    let mut marker = None;
    for (idx, ch) in after.char_indices() {
        if matches!(ch, '/' | '\\' | '~') || after[idx..].starts_with("..") {
            marker = Some(idx);
            break;
        }
    }
    let idx = marker?;
    after[..idx]
        .chars()
        .all(|c| c.is_ascii_alphabetic())
        .then_some(&after[idx..])
}

/// `cut -d/`, `paste -d/`, `sort -t:`, `join -t:`, `column -s,`: the glued
/// option's one-character value is data, not a path.
fn skip_option_path(program: &str, word: &str) -> bool {
    let flag = match program {
        "cut" | "paste" => 'd',
        "sort" | "join" => 't',
        "column" => 's',
        _ => return false,
    };
    let chars: Vec<char> = word.chars().collect();
    chars.len() == 3 && chars[0] == '-' && chars[1] == flag
}

/// Whether `token` is path-shaped on the platform the caller is analysing for.
///
/// The Windows shape (`a\\b`, `c:x`) is a path only on Windows; keeping the
/// rule behind `cfg!` inside the predicate would make every mutation of it
/// unobservable on Linux, and a Windows-only test could not reach it from the
/// job that runs the sweep. Same reason the shell ladder's WSL trap is tested
/// through a `Probe` parameter rather than only on Windows (gh #612's family,
/// `docs/testing-plan.md` section 16). The analyzer threads the flag from
/// [`super::workspace_scoped_on`] (gh #630), so the whole decision - not only
/// this predicate - can be asked about either platform.
pub(super) fn looks_like_path_on(token: &str, windows: bool) -> bool {
    if token.is_empty() {
        return false;
    }
    token.contains('/')
        || token.starts_with('~')
        || token == "."
        || token == ".."
        || token.contains("..")
        || token.eq_ignore_ascii_case(".lca")
        || (windows && (token.contains('\\') || token.as_bytes().get(1) == Some(&b':')))
}

/// Whether a path token resolves inside `workspace` (base `cwd`).
///
/// Gh #346: the resolution is canonical as far as the path exists, so a
/// symlink inside the workspace that points outside (or into `.git/`) is
/// caught here, not just by the lexical join. This is the same
/// `canonicalize_deepest` the `fs` scope uses (ADR-0005), so the two
/// boundaries agree on what "inside" means.
pub(super) fn path_ok(token: &str, cwd: &Path, workspace: &Path, windows: bool) -> bool {
    let token = token.trim_matches(['"', '\'']);
    if token.is_empty() {
        return false;
    }
    // A leftover redirection operator (an untracked heredoc body, `>&`, …).
    if token.starts_with('<') || token.starts_with('>') {
        return false;
    }
    if DEV_SAFE.contains(&token) {
        return true;
    }
    if token.contains("://") {
        return false; // a URL, not a path
    }
    if token.starts_with('~') {
        return false; // the home directory is outside the workspace
    }
    // Windows paths use `\` as the separator; on a POSIX host the Windows
    // rows still resolve with that separator so the escape is visible.
    let normalized;
    let token = if windows && token.contains('\\') {
        normalized = token.replace('\\', "/");
        normalized.as_str()
    } else {
        token
    };
    let raw = Path::new(token);
    // On a POSIX host a drive-absolute Windows token is not `is_absolute()`;
    // treat it as outside so the Windows rows mean the same on every test host.
    let workspace_drive = workspace.to_string_lossy().as_bytes().get(1) == Some(&b':');
    let drive_absolute = token.len() >= 3
        && token.as_bytes()[0].is_ascii_alphabetic()
        && token.as_bytes()[1] == b':'
        && matches!(token.as_bytes()[2], b'/' | b'\\');
    if windows && drive_absolute && !workspace_drive {
        return false;
    }
    let joined = if raw.is_absolute() {
        raw.to_path_buf()
    } else {
        cwd.join(raw)
    };
    // Containment is decided in two steps, and the canonical step may only
    // ever narrow the allow set, never widen it.
    //
    // Step 1, lexical: the same rule the analyzer used before gh #346. This
    // is the necessary condition and keeps the drive-relative and synthetic
    // cases (which the lexical tests pin) exactly as they were.
    let normalized = crate::scope::lexical_normalize(&joined);
    if normalized != workspace && !normalized.starts_with(workspace) {
        return false;
    }
    if crate::sensitive::is_project_settings_on(&normalized, workspace, windows) {
        return false;
    }
    // Step 2, canonical: only meaningful on a real filesystem. In production
    // the workspace always exists, so this always runs and closes the
    // symlink hole (gh #346): a link inside the workspace pointing outside
    // fails the prefix test here. When the workspace does not exist (the
    // synthetic-path unit tests), there is no real root to compare against,
    // so the lexical answer stands. One fs probe per path-like token, at
    // authorize time only - never on the per-turn path.
    if let Ok(real_root) = std::fs::canonicalize(workspace) {
        let resolved = crate::scope::canonicalize_deepest(&joined);
        if resolved != real_root && !resolved.starts_with(&real_root) {
            return false;
        }
        if crate::sensitive::is_project_settings_on(&resolved, &real_root, windows) {
            return false;
        }
    }
    true
}

pub(super) fn canonical(path: &Path) -> PathBuf {
    std::fs::canonicalize(path).unwrap_or_else(|_| crate::scope::lexical_normalize(path))
}
