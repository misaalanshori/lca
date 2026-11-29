//! Gh #123's structural guard: **no in-tree guest writes a string into
//! `completion`, and every command implementor carries the plan's arms.**
//!
//! The behavioural rows are elsewhere (`lca-ui`'s `command_plan_tests` and
//! `autocomplete_command_tests`, `lca-ext-host`'s conformance diff). This file
//! guards the two things a behaviour row cannot see because it measures the
//! *current* code:
//!
//! 1. **the stringly shape is gone** - `completion: "...".to_string()` may not come
//!    back in any extension, because a typo in it was silently "no completion" and a
//!    valid-looking `"list"` had nowhere to keep its items;
//! 2. **the arms are exhaustive where the compiler cannot check a guest** - the
//!    WIT-side bridges are `#[cfg(target_arch = "wasm32")]`, so a host-side
//!    `cargo check` never compiles them. The walk below reads every bridge and
//!    requires each new case to appear, which is the only mechanical guard a
//!    wasm-only match can have here.
//!
//! Verifies: FR-EXT-1, gh #123.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code: a panic here is a failed assertion.

use std::path::{Path, PathBuf};

fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

/// Every `.rs` file under the workspace's extension crates.
fn extension_sources() -> Vec<(PathBuf, String)> {
    fn walk(dir: &Path, out: &mut Vec<(PathBuf, String)>) {
        let Ok(entries) = std::fs::read_dir(dir) else {
            return;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                if path.file_name().is_some_and(|name| name == "target") {
                    continue;
                }
                walk(&path, out);
            } else if path.extension().is_some_and(|ext| ext == "rs") {
                let text = std::fs::read_to_string(&path).unwrap_or_default();
                out.push((path, text));
            }
        }
    }
    let mut out = Vec::new();
    walk(&root().join("extensions"), &mut out);
    assert!(!out.is_empty(), "the extension tree is where it was");
    out
}

/// Code lines only: a comment naming the removed shape is documentation, not a
/// return of it.
fn code_only(text: &str) -> String {
    text.lines()
        .filter(|line| !line.trim_start().starts_with("//"))
        .collect::<Vec<_>>()
        .join("\n")
}

/// Verifies: gh #123 - **no guest declares a stringly completion.**
///
/// The field's type is `lca_protocol::Completion` now, so the compiler already
/// rejects most attempts; this catches the one the compiler cannot see, a *test* or
/// a fixture string built to look like the old field, and it names the file so the
/// failure is actionable.
#[test]
fn no_guest_declares_a_string_completion() {
    let mut offenders = Vec::new();
    for (path, text) in extension_sources() {
        for (index, line) in code_only(&text).lines().enumerate() {
            // `completion::Error` is the *capability* of that name, not the command
            // spec's field: the colon after `completion` is doubled there, which is
            // exactly the difference this guard turns on.
            if line.contains("completion:")
                && !line.contains("completion::")
                && (line.contains('"') || line.contains("String::new()"))
            {
                offenders.push(format!("{}:{}", path.display(), index + 1));
            }
        }
    }
    assert!(
        offenders.is_empty(),
        "a command spec still declares its completion as a string (gh #123's typed \
         variant replaced that): {offenders:?}"
    );
}

/// Verifies: gh #123 - **every WIT-side command bridge carries the new cases.**
///
/// These bridges are `wasm32`-only, so no host build compiles them; the exhaustive
/// `match` inside is real, but it only runs in the wasm job. Reading the sources here
/// makes a missing arm a red row on every platform, and the *shared* helper
/// (`wit_effects`) is what the walk looks for: a bridge that hand-rolls its own
/// mapping instead of using the helper fails this row by name.
#[test]
fn every_command_bridge_maps_the_whole_plan() {
    // The crates that export the `command` world: their bridge file, and the guest
    // the bridge drives.
    let bridges = [
        "extensions/conformance/src/command_world.rs",
        "extensions/formatter/src/lib.rs",
        "extensions/handoff/src/lib.rs",
        "extensions/llama/src/wasm_command.rs",
    ];
    for bridge in bridges {
        let path = root().join(bridge);
        let text = std::fs::read_to_string(&path)
            .unwrap_or_else(|err| panic!("read {}: {err}", path.display()));
        let code = code_only(&text);
        assert!(
            code.contains("fn wit_effects"),
            "{bridge} carries the one plan mapping (gh #123)"
        );
        assert!(
            code.contains("fn wit_completion"),
            "{bridge} carries the typed completion mapping"
        );
        for case in [
            "SendMessage",
            "SwitchSession",
            "SetModel",
            "Confirm(prompt)",
        ] {
            assert!(
                code.contains(case),
                "{bridge} maps `{case}` - a guest whose match misses a case the host \
                 can send is a plan the boundary silently drops"
            );
        }
        // And the export itself answers with a plan.
        assert!(
            code.contains("-> Vec<Effect>"),
            "{bridge}'s `run` returns the ordered plan, not one effect"
        );
    }
}

/// Verifies: gh #123 - **the guest's plan is what the host runs**, so the one
/// mapping between the WIT shape and the protocol shape lives in the host and
/// names every case.
#[test]
fn the_host_translates_every_case_in_one_place() {
    let path = root().join("crates/lca-ext-host/src/tool_hooks.rs");
    let text = std::fs::read_to_string(&path).expect("the host's command mapping");
    let code = code_only(&text);
    let start = code
        .find("fn to_effect")
        .expect("the one translation from the WIT effect to the protocol's");
    let body = &code[start..];
    let end = body.find("\n}").unwrap_or(body.len());
    let body = &body[..end];
    for case in [
        "InsertText",
        "SubmitPrompt",
        "SendMessage",
        "SwitchSession",
        "SetModel",
        "ShowWidget",
        "Confirm",
        "None",
    ] {
        assert!(
            body.contains(case),
            "the host's translation drops `{case}`:\n{body}"
        );
    }
    // The spec's completion goes through its own single mapping.
    assert!(
        code.contains("fn to_completion"),
        "the completion mapping is one function, not an inline match per caller"
    );
}
