//! A small in-process `.gitignore` matcher for the `@` file walk.
//!
//! `lca-tui` carries no filesystem-walker dependency (ADR-0036), so this is
//! deliberately the subset of gitignore syntax a completion walk meets:
//! comments and blanks, `!` negation, a trailing `/` for directories, a
//! leading `/` or an internal `/` for a path-anchored rule, and `*`/`?`/`**`
//! globs. Rules are loaded from the workspace root and from each directory the
//! walk enters; the hardcoded `.git`/`target`/`node_modules` exclusion stays
//! as the floor even when no `.gitignore` exists.

use std::path::Path;

/// One parsed ignore rule.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Rule {
    /// Directory the rule file lived in, relative to the workspace root
    /// (`""` for the root file, `"src/"` for `src/.gitignore`).
    base: String,
    /// The pattern text, without a leading `!` or `/` or trailing `/`.
    pattern: String,
    /// A later `!` rule can un-ignore an earlier match.
    negated: bool,
    /// A trailing `/` matches directories only.
    dir_only: bool,
    /// A leading `/` or an internal `/` anchors the pattern to `base`.
    anchored: bool,
}

/// Rules collected for one walk, in file order (so last match wins).
#[derive(Debug, Default)]
pub(super) struct IgnoreRules {
    rules: Vec<Rule>,
}

impl IgnoreRules {
    /// Add the `.gitignore` in `dir`, whose workspace-relative display path is
    /// `base` (`""` for the root, otherwise with a trailing `/`).
    pub(super) fn extend_from_dir(&mut self, dir: &Path, base: &str) {
        let Ok(contents) = std::fs::read_to_string(dir.join(".gitignore")) else {
            return;
        };
        for raw in contents.lines() {
            let line = raw.trim_end_matches('\r');
            let line = line.trim_end();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let mut pattern = line;
            let negated = pattern.starts_with('!');
            if negated {
                pattern = &pattern[1..];
            }
            if pattern.is_empty() {
                continue;
            }
            let dir_only = pattern.ends_with('/');
            if dir_only {
                pattern = pattern.trim_end_matches('/');
            }
            let anchored = pattern.starts_with('/') || pattern.contains('/');
            if let Some(rest) = pattern.strip_prefix('/') {
                pattern = rest;
            }
            if pattern.is_empty() {
                continue;
            }
            self.rules.push(Rule {
                base: base.to_string(),
                pattern: pattern.to_string(),
                negated,
                dir_only,
                anchored,
            });
        }
    }

    /// Whether `display_path` (workspace-relative, `/` separators) is ignored.
    pub(super) fn is_ignored(&self, display_path: &str, name: &str, is_dir: bool) -> bool {
        let mut ignored = false;
        for rule in &self.rules {
            if rule.dir_only && !is_dir {
                continue;
            }
            let Some(under) = display_path.strip_prefix(rule.base.as_str()) else {
                continue;
            };
            if under.is_empty() {
                continue;
            }
            let hit = if rule.anchored {
                glob_match(&rule.pattern, under)
            } else if under.contains('/') {
                // A bare name pattern (`dist`, `*.log`) matches a component at
                // any depth, which is what checking each entry's own name does.
                glob_match(&rule.pattern, name)
            } else {
                glob_match(&rule.pattern, under)
            };
            if hit {
                ignored = !rule.negated;
            }
        }
        ignored
    }
}

/// Match a gitignore glob (`*` within a segment, `**` across segments, `?`).
fn glob_match(pattern: &str, text: &str) -> bool {
    let pat: Vec<char> = pattern.chars().collect();
    let txt: Vec<char> = text.chars().collect();
    glob_chars(&pat, &txt)
}

fn glob_chars(pat: &[char], text: &[char]) -> bool {
    let Some(&first) = pat.first() else {
        return text.is_empty();
    };
    match first {
        '*' => {
            let double = pat.get(1) == Some(&'*');
            let rest = if double { &pat[2..] } else { &pat[1..] };
            for index in 0..=text.len() {
                if !double && index > 0 && text[index - 1] == '/' {
                    break;
                }
                if glob_chars(rest, &text[index..]) {
                    return true;
                }
            }
            false
        }
        '?' => !text.is_empty() && text[0] != '/' && glob_chars(&pat[1..], &text[1..]),
        literal => !text.is_empty() && text[0] == literal && glob_chars(&pat[1..], &text[1..]),
    }
}
