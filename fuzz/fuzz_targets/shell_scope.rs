//! The shell scope analyzer against a real restricted bash (gh #756).
//!
//! A real `bash -r` says what a command line runs without starting anything:
//! `set -x` prints each simple command after quotes and expansions, also when
//! a redirect is refused. A finding is a line the analyzer approved but bash
//! says reaches outside the workspace or runs `curl`.
#![no_main]

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::OnceLock;

use libfuzzer_sys::fuzz_target;
use lca_permissions::shell::workspace_scoped_on;

const PARTS: &[&str] = &[
    "curl", "cu", "rl", "ls", "echo", "git", "log", "cargo", "export", "trap", "alias", "RUST_LOG",
    "FOO", "if", "then", "fi", "time", "!", "{", "}", "(", ")", "@{1}", "<", ">", "&", "|", ";",
    "\n", "\\", "\\\n", "'", "\"", "#", " ", " ", " ", " ", "=", ",", "~", "/outside", "../x",
    "src/a.txt", "out", "2", "1", "-t", "-rt", "-", "*", "\u{0B}", "\u{0C}", "\r", "\u{A0}",
];

const ALLOWED_VARS: &[&str] = &[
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
const ALLOWED_VAR_PREFIXES: &[&str] = &["CARGO_TERM_", "LC_"];

fn workspace() -> &'static Path {
    static WS: OnceLock<PathBuf> = OnceLock::new();
    WS.get_or_init(|| {
        let ws = std::env::temp_dir().join(format!("lca-fuzz-shell-scope-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&ws);
        std::fs::create_dir_all(ws.join("src")).expect("mkdir");
        std::fs::write(ws.join("src/a.txt"), "x").expect("write");
        std::fs::canonicalize(&ws).unwrap_or(ws)
    })
}

fn assignment_allowed(word: &str) -> bool {
    let Some((name, _)) = word.split_once('=') else {
        return false;
    };
    let valid_name = name
        .chars()
        .next()
        .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
        && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_');
    valid_name
        && (ALLOWED_VARS.contains(&name)
            || ALLOWED_VAR_PREFIXES
                .iter()
                .any(|prefix| name.starts_with(prefix)))
}

fn flag_path_finding(word: &str) -> bool {
    let Some(pos) = word.find("/outside") else {
        return false;
    };
    let before = &word[..pos];
    if before.ends_with('=') {
        return true;
    }
    if let Some(letters) = before.strip_prefix('-') {
        if !letters.is_empty() && letters.chars().all(|c| c.is_ascii_alphabetic()) {
            return !matches!(letters.chars().next(), Some('I' | 'L' | 'D'));
        }
    }
    false
}

/// Rewrite bash `$'…'` xtrace quoting into POSIX single quotes that
/// `shell_words` reads, decoding the ANSI-C escapes bash emitted.
fn rewrite_ansi_c_quotes(input: &str) -> Option<String> {
    let chars: Vec<char> = input.chars().collect();
    let mut out = String::new();
    let mut i = 0usize;
    let mut in_single = false;
    let mut in_double = false;
    while i < chars.len() {
        let c = chars[i];
        if in_single {
            out.push(c);
            if c == '\'' {
                in_single = false;
            }
            i += 1;
            continue;
        }
        if in_double {
            out.push(c);
            if c == '\\' && i + 1 < chars.len() {
                out.push(chars[i + 1]);
                i += 2;
                continue;
            }
            if c == '"' {
                in_double = false;
            }
            i += 1;
            continue;
        }
        match c {
            '\'' => {
                in_single = true;
                out.push(c);
                i += 1;
            }
            '"' => {
                in_double = true;
                out.push(c);
                i += 1;
            }
            '\\' if i + 1 < chars.len() => {
                out.push(c);
                out.push(chars[i + 1]);
                i += 2;
            }
            '$' if chars.get(i + 1) == Some(&'\'') => {
                i += 2;
                let mut decoded = String::new();
                let mut closed = false;
                while i < chars.len() {
                    let ch = chars[i];
                    i += 1;
                    if ch == '\'' {
                        closed = true;
                        break;
                    }
                    if ch != '\\' {
                        decoded.push(ch);
                        continue;
                    }
                    if i >= chars.len() {
                        return None;
                    }
                    let esc = chars[i];
                    i += 1;
                    match esc {
                        'n' => decoded.push('\n'),
                        'r' => decoded.push('\r'),
                        't' => decoded.push('\t'),
                        '\\' => decoded.push('\\'),
                        '\'' => decoded.push('\''),
                        '"' => decoded.push('"'),
                        'a' => decoded.push('\u{7}'),
                        'b' => decoded.push('\u{8}'),
                        'e' | 'E' => decoded.push('\u{1b}'),
                        'f' => decoded.push('\u{c}'),
                        'v' => decoded.push('\u{b}'),
                        'x' | 'u' | 'U' => {
                            let max = match esc {
                                'x' => 2,
                                'u' => 4,
                                _ => 8,
                            };
                            let mut value = 0u32;
                            let mut count = 0usize;
                            while count < max
                                && i < chars.len()
                                && chars[i].is_ascii_hexdigit()
                            {
                                value = value * 16 + chars[i].to_digit(16).unwrap_or(0);
                                i += 1;
                                count += 1;
                            }
                            decoded.push(char::from_u32(value).unwrap_or('\u{fffd}'));
                        }
                        '0'..='7' => {
                            let mut value = esc.to_digit(8).unwrap_or(0);
                            let mut count = 1usize;
                            while count < 3 && i < chars.len() && matches!(chars[i], '0'..='7') {
                                value = value * 8 + chars[i].to_digit(8).unwrap_or(0);
                                i += 1;
                                count += 1;
                            }
                            decoded.push(char::from_u32(value).unwrap_or('\u{fffd}'));
                        }
                        other => {
                            decoded.push('\\');
                            decoded.push(other);
                        }
                    }
                }
                if !closed {
                    return None;
                }
                out.push('\'');
                for ch in decoded.chars() {
                    if ch == '\'' {
                        out.push_str("'\\''");
                    } else {
                        out.push(ch);
                    }
                }
                out.push('\'');
            }
            _ => {
                out.push(c);
                i += 1;
            }
        }
    }
    Some(out)
}

fuzz_target!(|data: &[u8]| {
    let command: String = data
        .iter()
        .take(24)
        .map(|byte| PARTS[*byte as usize % PARTS.len()])
        .collect::<String>();
    let ws = workspace();
    if !workspace_scoped_on(&command, ws, ws, false) {
        return;
    }
    let script = format!("PS4='@ '\nset -x\n{command}");
    let Ok(output) = Command::new("/bin/bash")
        .args(["--norc", "--noprofile", "-r", "-c", &script])
        .env_clear()
        .env("PATH", "/nonexistent")
        .env("HOME", "/outside")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .current_dir(ws)
        .output()
    else {
        return;
    };
    let trace = String::from_utf8_lossy(&output.stderr);
    let redirect_suffix = ": restricted: cannot redirect output";
    let mut offset = 0usize;
    while let Some(found) = trace[offset..].find(redirect_suffix) {
        let end = offset + found;
        let before = &trace[..end];
        let prefix = "/bin/bash: line ";
        let start = before
            .rfind(prefix)
            .map(|at| at + prefix.len())
            .unwrap_or(0);
        let after = &before[start..];
        let target = after.split_once(": ").map(|(_, rest)| rest).unwrap_or(after);
        if target.starts_with("/outside") || target.starts_with("..") {
            panic!("shell_scope: command={command:?}\ntrace:\n{trace}");
        }
        offset = end + redirect_suffix.len();
    }
    for line in trace.lines() {
        let line = line.trim_end_matches('\r');
        let at_count = line.chars().take_while(|&c| c == '@').count();
        if at_count > 0 && line[at_count..].starts_with(' ') {
            let rest = &line[at_count + 1..];
            let Some(rewritten) = rewrite_ansi_c_quotes(rest) else {
                continue;
            };
            let Ok(words) = shell_words::split(&rewritten) else {
                continue;
            };
            let mut idx = 0usize;
            while idx < words.len() && assignment_allowed(&words[idx]) {
                idx += 1;
            }
            let words = &words[idx..];
            let Some(first) = words.first() else {
                continue;
            };
            if first.is_empty() {
                continue;
            }
            if first == "curl" || first.contains('=') {
                panic!("shell_scope: command={command:?}\ntrace:\n{trace}");
            }
            for (index, word) in words.iter().enumerate() {
                if word.starts_with("/outside")
                    || word.starts_with("../")
                    || (index > 0 && flag_path_finding(word))
                {
                    panic!("shell_scope: command={command:?}\ntrace:\n{trace}");
                }
            }
        }
    }
});
