//! `lca __complete ...`: the hidden runtime completion query (gh #171 slice 4).
//!
//! The shell passes the words already typed after `lca`; the **last** word is
//! the current partial token and the earlier words are the resolved context.
//! A trailing empty word (`lca __complete cli-probe.probe ""`) means "start
//! the next argument", and no words at all means the same as a single empty
//! first word. Output is one candidate per line on stdout, sorted and
//! deduplicated; exit 0 even when there are none. Diagnostics go to stderr
//! only.
//!
//! **The split.** For a partial first word this answers **extension verbs**
//! from the registry's command table (command-world verbs, `cli`-only verbs
//! from `cli-spec`, and provider identity exports; native bare built-in-slot
//! names are excluded because bare words are messages). Built-in subcommand
//! names are static clap data and are not emitted here: the shell's static
//! completion (or the user typing them) covers the fixed surface, and this
//! slice deliberately leaves built-in flags/options out. For a known verb the
//! second word onwards completes from that verb's `command-spec.completion`:
//! `candidates(list)` filters by prefix, `file` prints nothing (the shell
//! falls back to filenames), and `none`, a `cli`-only verb, an unknown verb,
//! or a non-verb context all print nothing.
//!
//! **Never runs a guest's command.** Completion metadata is read from the
//! registry table the planner filled at registration (`command_completions`
//! and `command_names`); `invoke_command` / `run_cli` are never called. The
//! registry is assembled only on this path (`assemble_for_cli`, shared with
//! the external-verb route), so built-in subcommands keep zero registry cost.

use std::collections::BTreeMap;
use std::path::Path;

use lca_protocol::Completion;

use crate::{CliFlags, exit};

/// Completion candidates for the words typed after `lca`.
///
/// Pure over the registry snapshots so every branch is unit-testable and a
/// test can prove no guest call happens: this function receives only names
/// and the completion map, never a handle.
#[must_use]
pub(crate) fn candidates(
    words: &[String],
    registered: &[String],
    completions: &BTreeMap<String, Completion>,
) -> Vec<String> {
    match words {
        // No word yet and one partial first word are both verb completion.
        [] => verb_candidates(registered, ""),
        [only] => verb_candidates(registered, only),
        // The first word is the resolved verb; the last word is the partial
        // argument token (an empty last word asks for all candidates).
        [verb, rest @ ..] => {
            let partial = rest.last().map(String::as_str).unwrap_or("");
            argument_candidates(completions.get(verb), partial)
        }
    }
}

/// Extension verbs that start with `prefix`, sorted and deduplicated.
fn verb_candidates(registered: &[String], prefix: &str) -> Vec<String> {
    let mut out: Vec<String> = registered
        .iter()
        .filter(|name| crate::ext_cli::is_command_verb(name) && name.starts_with(prefix))
        .map(|name| lca_ui::sanitize_text(name))
        .filter(|name| !name.is_empty())
        .collect();
    out.sort();
    out.dedup();
    out
}

/// Argument candidates for a known verb from its declared completion.
fn argument_candidates(completion: Option<&Completion>, prefix: &str) -> Vec<String> {
    let Some(Completion::List(items)) = completion else {
        // `file` prints nothing (the shell falls back to filenames), `none`
        // and absent both print nothing, and a `cli`-only verb has no entry.
        return Vec::new();
    };
    let mut out: Vec<String> = items
        .iter()
        .filter(|item| item.starts_with(prefix))
        .map(|item| lca_ui::sanitize_text(item))
        .filter(|item| !item.is_empty())
        .collect();
    out.sort();
    out.dedup();
    out
}

/// Run the completion query and print the candidates, one per line. Returns
/// the process exit code (0 for every query outcome; setup errors keep their
/// own non-zero code).
pub(crate) fn run(
    words: &[String],
    cwd: &Path,
    flags: &CliFlags,
    yolo: bool,
    allow_host: &[String],
) -> i32 {
    let assembled = match crate::ext_cli::assemble_for_cli(cwd, flags, yolo, allow_host) {
        Ok(assembled) => assembled,
        Err(code) => return code,
    };
    // Drop banners and load warnings: a shell completion call must not print
    // anything on stdout and should stay quiet on stderr unless it failed.
    let registry = assembled.registry;
    let lines = candidates(
        words,
        &registry.command_names(),
        &registry.command_completions(),
    );
    for line in lines {
        println!("{line}");
    }
    exit::OK
}

#[cfg(test)]
mod tests {
    use super::*;

    fn strings(items: &[&str]) -> Vec<String> {
        items.iter().map(|item| (*item).to_string()).collect()
    }

    // Verifies: gh #171 slice 4 - verb completion is prefix-filtered, sorted
    // and excludes bare built-in-slot names that are not CLI verbs.
    #[test]
    fn verb_candidates_filter_sort_and_skip_bare_builtin_slots() {
        let registered = strings(&["zeta.probe", "stats", "alpha.run", "cli-only.probe"]);
        assert_eq!(
            candidates(&[], &registered, &BTreeMap::new()),
            strings(&["alpha.run", "cli-only.probe", "zeta.probe"]),
            "all dotted extension verbs, sorted; bare `stats` is not a CLI verb"
        );
        assert_eq!(
            candidates(&strings(&["cli"]), &registered, &BTreeMap::new()),
            strings(&["cli-only.probe"]),
            "prefix filter"
        );
        assert!(
            candidates(&strings(&["zzz"]), &registered, &BTreeMap::new()).is_empty(),
            "a non-matching prefix is empty"
        );
    }

    // Verifies: gh #171 slice 4 - argument candidates come only from
    // `candidates(list)` and filter by the last word; `file`, `none` and an
    // unknown verb print nothing.
    #[test]
    fn argument_candidates_come_from_the_declared_completion_only() {
        let mut completions = BTreeMap::new();
        completions.insert(
            "ext.tool".to_string(),
            Completion::List(strings(&["deploy", "chain", "submit"])),
        );
        completions.insert("ext.file".to_string(), Completion::File);
        let registered = strings(&["ext.tool", "ext.file", "ext.none"]);
        assert_eq!(
            candidates(&strings(&["ext.tool", "c"]), &registered, &completions),
            strings(&["chain"]),
            "prefix-filtered candidates"
        );
        assert_eq!(
            candidates(&strings(&["ext.tool", ""]), &registered, &completions),
            strings(&["chain", "deploy", "submit"]),
            "a trailing empty word asks for all candidates"
        );
        assert!(
            candidates(&strings(&["ext.file", "x"]), &registered, &completions).is_empty(),
            "file prints nothing (shell fallback)"
        );
        assert!(
            candidates(&strings(&["ext.none", "x"]), &registered, &completions).is_empty(),
            "none prints nothing"
        );
        assert!(
            candidates(&strings(&["nobody.here", "x"]), &registered, &completions).is_empty(),
            "unknown verb prints nothing"
        );
    }
}
