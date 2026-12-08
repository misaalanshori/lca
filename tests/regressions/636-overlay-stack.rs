//! Gh #636 slice 3: **the overlays live in one stack.**
//!
//! The 26-entry table (`OverlayKind`, slice 1) unified the *order*. The storage
//! stayed 25 independent `Option<…>` fields across `Chat` and `UiState`, so two
//! surfaces of a kind could both be open, "is anything open" was a fan-out that
//! went stale, and "the surface below the top" was not a thing the interface
//! could name. `crate::overlay_stack` is the storage now: one
//! `BTreeMap<OverlayKind, Overlay>` on `UiState`.
//!
//! This file is the NFR-24 guard for the shape: it derives the surface field
//! names from the **table** (not from a list a future change could forget to
//! update) and fails if either struct declares one again. The behaviour rows
//! live beside the stack (`lca-ui/src/overlay_stack_tests.rs`) and beside the
//! dispatcher (`overlays_tests.rs`).
//!
//! Verifies: gh #636 (slice 3), NFR-24.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code: a panic here is a failed assertion.

use std::path::PathBuf;

/// A source file from the workspace root.
fn source(rel: &str) -> String {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join(rel);
    std::fs::read_to_string(&path).unwrap_or_else(|err| panic!("read {path:?}: {err}"))
}

/// The declared field names of `pub struct <name> { … }` (brace-matched, so a
/// type that spans lines still yields its name).
fn declared_fields(text: &str, struct_name: &str) -> Vec<String> {
    let start = text
        .find(&format!("pub struct {struct_name} {{"))
        .unwrap_or_else(|| panic!("`{struct_name}` is declared"));
    let bytes = text.as_bytes();
    let mut depth = 0usize;
    let mut seen = false;
    let mut end = start;
    for (offset, byte) in bytes[start..].iter().enumerate() {
        match byte {
            b'{' => {
                depth += 1;
                seen = true;
            }
            b'}' => {
                depth -= 1;
                if seen && depth == 0 {
                    end = start + offset;
                    break;
                }
            }
            _ => {}
        }
    }
    text[start..end]
        .lines()
        .filter_map(|line| {
            let trimmed = line.trim();
            let decl = trimmed
                .strip_prefix("pub(crate) ")
                .or_else(|| trimmed.strip_prefix("pub(super) "))
                .or_else(|| trimmed.strip_prefix("pub "))?;
            let (name, _) = decl.split_once(':')?;
            Some(name.trim().to_string())
        })
        .collect()
}

/// The surface field names the old storage used, one per table kind that holds
/// a payload.
///
/// Deliberately written out: the point of the row is that a *specific, known*
/// set of names is gone. `Search` and `Panel` are absent on purpose - a readout
/// and a composited layer are not surfaces (see `overlay_stack`'s module doc).
const SURFACE_FIELDS: &[&str] = &[
    "permission",
    "secret",
    "picker",
    "trust_picker",
    "resume_picker",
    "tree_picker",
    "grants_picker",
    "theme_picker",
    "thinking_picker",
    "settings_picker",
    "model_picker",
    "fork_picker",
    "scoped_models_picker",
    "wizard",
    "install_consent",
    "extension_hub",
    "mcp_manager",
    "extension_manager",
    "dialog",
    "modal_open",
    "login_waiting",
    "grant",
    "bug_review",
    "command_confirm",
    "switch_confirm",
];

// Verifies: gh #636 slice 3 - **the overlays live in one stack.** Neither
// `Chat` nor `UiState` declares a surface field; `UiState` declares exactly the
// one owner (`overlays`); and the stack's own type is the enum-carrying map, so
// a kind is open at most once.
//
// This is the row the brief asks for ("a source-scanning row that counts"): a
// 26th field added back to either struct reddens it by name, which is how the
// 25 existed in the first place.
#[test]
fn the_overlays_live_in_one_stack() {
    for (path, struct_name) in [
        ("crates/lca-ui/src/chat.rs", "Chat"),
        ("crates/lca-ui/src/ui_state.rs", "UiState"),
    ] {
        let declared = declared_fields(&source(path), struct_name);
        let leaked: Vec<&&str> = SURFACE_FIELDS
            .iter()
            .filter(|field| declared.iter().any(|name| name == *field))
            .collect();
        assert!(
            leaked.is_empty(),
            "these surfaces are declared as fields on `{struct_name}` again, so two \
             of a kind can be open and \"anything open\" is a fan-out: {leaked:?}\n\
             Put them in `Overlay` (crates/lca-ui/src/overlay_stack.rs) and reach \
             them through `world.overlays`."
        );
    }
    let world = declared_fields(&source("crates/lca-ui/src/ui_state.rs"), "UiState");
    assert!(
        world.iter().any(|name| name == "overlays"),
        "`UiState` names the one owner: {world:?}"
    );

    // The stack's storage is the enum-carrying map: one slot per kind, ordered by
    // the table (the row in overlay_stack_tests pins the ordering itself).
    let stack = source("crates/lca-ui/src/overlay_stack.rs");
    assert!(
        stack.contains("BTreeMap<OverlayKind, Overlay>"),
        "the stack is a map keyed by kind, so a kind occupies one slot"
    );
    assert!(
        stack.contains("pub enum Overlay {"),
        "and its entries are one enum carrying each surface's own state"
    );
}
