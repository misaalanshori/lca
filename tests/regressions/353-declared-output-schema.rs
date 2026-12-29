//! Gh #353's structural guard: **the declaration is typed, both crossings check
//! it, and no guest still ships it in extras.**
//!
//! The behavioural rows are elsewhere (`lca-ext-host`'s
//! `output_schema_353` for the two ABI crossings, its `output_schema_tests` unit
//! rows for the compat read and the malformed refusal, and the conformance diff's
//! `structured-ok`/`structured-bad` scenarios for mode agreement). This file
//! guards the three things a behaviour row cannot see, because it measures one
//! state of the code rather than the property the change was built on:
//!
//! 1. **no in-tree guest declares `output-schema` in extras** - the typed field
//!    is the path, and the extras key survives only as the *host's* compat read
//!    for a guest built before this line. A guest that goes back to the key has
//!    quietly opted out of the guarantee the typed field carries (the compiler
//!    cannot tell, since the key is just a string).
//! 2. **both crossings call the validator** - the single-tool world's result path
//!    and the catalog world's `run-tool`. One of the two going missing is a hole
//!    no single row notices when the other still answers.
//! 3. **both WIT records declare the field** - a guest can only reach what the
//!    record offers, and the failure would be a link error in a build nothing
//!    here runs.
//!
//! Verifies: FR-EXT-1, gh #353, ADR-0053.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code: a panic here is a failed assertion.

use std::path::{Path, PathBuf};

fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

fn sources_under(dir: &Path) -> Vec<(PathBuf, String)> {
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
    walk(dir, &mut out);
    assert!(!out.is_empty(), "{} is where it was", dir.display());
    out
}

/// Code lines only: a comment naming the retired key is documentation, not a
/// use of it.
fn code_only(text: &str) -> String {
    text.lines()
        .filter(|line| {
            let trimmed = line.trim_start();
            !trimmed.starts_with("//") && !trimmed.starts_with("///")
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// Verifies: gh #353 row 8 - **no guest declares the schema in extras any more.**
/// The typed field is the declaration; the extras key is the host's compat read
/// for a guest built before this line, and it goes away once no in-tree guest can
/// need it (the same removal condition gh #581 and gh #352 carry). A guest that
/// writes the key today would validate through the fallback - which works, and is
/// exactly why nothing would ever move it.
#[test]
fn no_guest_declares_the_output_schema_in_extras() {
    let mut offenders = Vec::new();
    for (path, text) in sources_under(&root().join("extensions")) {
        for (index, line) in code_only(&text).lines().enumerate() {
            // The constant is the *host's* name for the key, so a guest naming
            // it would also be a use; both spellings are checked.
            if line.contains("\"output-schema\"")
                || line.contains("OUTPUT_SCHEMA_KEY")
                || line.contains("insert(\"output-schema\"")
            {
                offenders.push(format!("{}:{}", path.display(), index + 1));
            }
        }
    }
    assert!(
        offenders.is_empty(),
        "declare the schema in the typed `output-schema` field, not in extras (gh #353):\n{}",
        offenders.join("\n")
    );
}

/// Verifies: gh #353 row 3 - **both crossings validate**, and they validate with
/// one helper: the single-tool world's `execute_work` and the catalog world's
/// `execute_catalog_work` each call `validate_structured_result`, which is the
/// only place the check lives. A second implementation would be a second copy of
/// the refusal sentence.
#[test]
fn both_result_crossings_call_the_one_validator() {
    let hooks = std::fs::read_to_string(root().join("crates/lca-ext-host/src/tool_hooks.rs"))
        .expect("the tool hooks");
    let catalog = std::fs::read_to_string(root().join("crates/lca-ext-host/src/catalog.rs"))
        .expect("the catalog hooks (gh #769 split)");
    let calls = hooks.matches("validate_structured_result(").count()
        + catalog.matches("validate_structured_result(").count();
    assert!(
        calls >= 4,
        "the helper, the public wrapper and both crossings = at least four mentions, found {calls}"
    );
    // One call in `execute_work` (right after the guest returns) and one in
    // `execute_catalog_work` (after `map_guest_result`): the two ABI crossings
    // the issue names.
    let body = hooks
        .split("pub(super) fn execute_work")
        .nth(1)
        .expect("execute_work exists");
    let execute_work = body
        .split("pub(super) fn command_specs_work")
        .next()
        .unwrap();
    assert!(
        execute_work.contains("validate_structured_result("),
        "the single-tool crossing validates"
    );
    let body = catalog
        .split("pub(super) fn execute_catalog_work")
        .nth(1)
        .expect("execute_catalog_work exists");
    let catalog_crossing = body.split("fn map_guest_result").next().unwrap();
    assert!(
        catalog_crossing.contains("validate_structured_result("),
        "the catalog crossing validates"
    );
}

/// Verifies: gh #353 - **both WIT records declare the field.** The single-tool
/// world's `schema` and the catalog world's `tool-spec` are the two declarations
/// a guest can make; leaving one out would leave that world on the stringly path.
#[test]
fn both_wit_tool_records_declare_the_output_schema() {
    let wit =
        std::fs::read_to_string(root().join("wit/world-tool.wit")).expect("the tool world's WIT");
    assert_eq!(
        wit.matches("output-schema: option<string>").count(),
        2,
        "the single-tool `schema` and the catalog `tool-spec` both declare it:\n{wit}"
    );
}

/// Verifies: gh #353 - the declaration the host validated against is the one the
/// model was shown. The host records its specs at `tool_specs()` and the result
/// crossings read that table, so re-planning (which the registry does on every
/// refresh) cannot leave a stale declaration behind a live one.
#[test]
fn the_declaration_table_is_written_where_the_specs_are_answered() {
    let dispatch =
        std::fs::read_to_string(root().join("crates/lca-ext-host/src/dispatch_hooks.rs"))
            .expect("the dispatch");
    assert!(
        dispatch.contains("self.inner.declare_specs(&specs)"),
        "the one place that answers `tool_specs()` also records them"
    );
}
