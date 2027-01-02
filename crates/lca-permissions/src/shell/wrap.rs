//! The command behind variables, `!`, `time`, wrappers and applets (gh #756).
//!
//! A wrapper's job is to exec another program, so the analyzer must see that
//! real program and its arguments. Anything it cannot line up asks.

use super::{ALLOWED_VAR_PREFIXES, ALLOWED_VARS, Reading, basename, is_assignment};

/// The command behind variables, `!`, `time`, wrappers and applets. `None`: ask.
pub(super) fn real_command<'a>(
    words: &'a [String],
    program_ok: &dyn Fn(&str) -> bool,
    reading: Reading,
) -> Option<&'a [String]> {
    let mut idx = 0usize;
    let mut wrapper_removed = false;
    loop {
        let raw = words.get(idx)?;
        let w = program_word(raw, reading);
        if is_assignment(w) {
            if wrapper_removed {
                return None;
            }
            let name = w.split_once('=').map(|(name, _)| name).unwrap_or("");
            if !variable_allowed(name) {
                return None;
            }
            idx += 1;
            continue;
        }
        if w.contains('=') {
            return None;
        }
        if !program_ok(w) {
            return None;
        }
        let name = basename(w);
        if matches!(
            name.as_str(),
            "if" | "then"
                | "else"
                | "elif"
                | "fi"
                | "while"
                | "until"
                | "for"
                | "do"
                | "done"
                | "case"
                | "esac"
                | "select"
                | "function"
                | "coproc"
                | "in"
                | "[["
                | "]]"
                | "call"
                | "start"
                | "goto"
        ) {
            return None;
        }
        if w == "!" {
            idx += 1;
            wrapper_removed = true;
            continue;
        }
        if name == "time" {
            idx += 1;
            if words.get(idx).is_some_and(|next| next == "-p") {
                idx += 1;
            }
            if words.get(idx).is_some_and(|next| next.starts_with('-')) {
                return None;
            }
            wrapper_removed = true;
            continue;
        }
        if matches!(name.as_str(), "busybox" | "toybox") {
            idx += 1;
            if words.get(idx).is_some_and(|next| next.starts_with('-')) {
                return None;
            }
            wrapper_removed = true;
            continue;
        }
        if matches!(name.as_str(), "timeout" | "nice" | "ionice" | "stdbuf") {
            let consumed = wrapper_parse(&name, &words[idx + 1..])?;
            idx += 1 + consumed;
            wrapper_removed = true;
            continue;
        }
        return Some(&words[idx..]);
    }
}

fn wrapper_parse(name: &str, args: &[String]) -> Option<usize> {
    match name {
        "timeout" => parse_wrapper(
            args,
            &[
                "-f",
                "--foreground",
                "-p",
                "--preserve-status",
                "-v",
                "--verbose",
            ],
            &[("-k", "--kill-after"), ("-s", "--signal")],
            1,
        ),
        "nice" => parse_wrapper(args, &[], &[("-n", "--adjustment")], 0),
        "ionice" => parse_wrapper(
            args,
            &["-t", "--ignore"],
            &[("-c", "--class"), ("-n", "--classdata")],
            0,
        ),
        "stdbuf" => parse_wrapper(
            args,
            &[],
            &[("-i", "--input"), ("-o", "--output"), ("-e", "--error")],
            0,
        ),
        _ => None,
    }
}

/// Parse a wrapper's options and operands; returns how many words after the
/// wrapper name it consumed. `None`: malformed, ask.
fn parse_wrapper(
    args: &[String],
    no_value: &[&str],
    with_value: &[(&str, &str)],
    operands: usize,
) -> Option<usize> {
    let mut i = 0usize;
    let mut options_ended = false;
    while i < args.len() {
        let word = args[i].as_str();
        if !options_ended {
            if word == "--" {
                options_ended = true;
                i += 1;
                continue;
            }
            if word == "-" || word.starts_with('-') {
                if no_value.contains(&word) {
                    i += 1;
                    continue;
                }
                // `nice`'s old `-<digits>` spelling.
                if no_value.is_empty()
                    && word.len() > 1
                    && word.starts_with('-')
                    && word[1..].chars().all(|c| c.is_ascii_digit())
                {
                    i += 1;
                    continue;
                }
                let mut matched = false;
                for (short, long) in with_value {
                    if word == *short || word == *long {
                        let value = args.get(i + 1)?;
                        if !valid_value(value) {
                            return None;
                        }
                        i += 2;
                        matched = true;
                        break;
                    }
                    if let Some(rest) = word.strip_prefix(short)
                        && !rest.is_empty()
                        && short.starts_with('-')
                        && !short.starts_with("--")
                    {
                        if !valid_value(rest) {
                            return None;
                        }
                        i += 1;
                        matched = true;
                        break;
                    }
                    if let Some(rest) = word.strip_prefix(&format!("{long}=")) {
                        if !valid_value(rest) {
                            return None;
                        }
                        i += 1;
                        matched = true;
                        break;
                    }
                }
                if !matched {
                    return None;
                }
                continue;
            }
        }
        break;
    }
    if operands > 0 {
        if i + operands > args.len() {
            return None;
        }
        for (offset, operand) in args[i..i + operands].iter().enumerate() {
            let valid_chars = valid_value(operand);
            let shape = if offset == 0 && operands == 1 {
                operand.starts_with(|c: char| c.is_ascii_digit() || c == '.')
            } else {
                true
            };
            if !valid_chars || !shape {
                return None;
            }
        }
        i += operands;
    }
    Some(i)
}

fn valid_value(value: &str) -> bool {
    !value.is_empty()
        && value
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '+' | '-'))
}

fn variable_allowed(name: &str) -> bool {
    ALLOWED_VARS.contains(&name)
        || ALLOWED_VAR_PREFIXES
            .iter()
            .any(|prefix| name.starts_with(prefix))
}

/// The program word as the reading sees it: `cmd` ends its program at the first
/// `/` (`cmd/c`, `start/b`); other readings keep the word whole.
pub(super) fn program_word(word: &str, reading: Reading) -> &str {
    if reading == Reading::Cmd
        && let Some((head, _)) = word.split_once('/')
        && !head.is_empty()
        && head != "."
        && head != ".."
        && !head.contains(':')
    {
        return head;
    }
    word
}
