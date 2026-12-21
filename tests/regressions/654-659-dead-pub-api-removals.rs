//! Gh #654, #655, #657, #658, #659: dead `pub` items removed from five crates.
//!
//! The 2026-12-10 audit found definition-only public functions in lca-protocol,
//! lca-core, lca-ui, lca-tui and openai-compatible. Every item was re-verified
//! at HEAD to have zero callers before deletion; these rows keep the class out
//! by pinning the absence of each removed definition while checking that its
//! surviving siblings (the real seams) are still present.
//!
//! Verifies: gh #654, gh #655, gh #657, gh #658, gh #659.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code: a panic here is a failed assertion.

use std::path::{Path, PathBuf};

fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

fn read(relative: &str) -> String {
    std::fs::read_to_string(root().join(relative))
        .unwrap_or_else(|err| panic!("read {relative}: {err}"))
}

fn walk_rs(dir: &Path, out: &mut Vec<(PathBuf, String)>) {
    let entries =
        std::fs::read_dir(dir).unwrap_or_else(|err| panic!("read_dir {}: {err}", dir.display()));
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            walk_rs(&path, out);
        } else if path.extension().is_some_and(|ext| ext == "rs") {
            let text = std::fs::read_to_string(&path)
                .unwrap_or_else(|err| panic!("read {}: {err}", path.display()));
            out.push((path, text));
        }
    }
}

// Verifies: gh #654 - the three dead lca-protocol items (and their re-exports)
// are gone; the status constructors and surviving record builders stay.
#[test]
fn the_lca_protocol_dead_predicate_and_constructors_are_removed() {
    let mut files = Vec::new();
    walk_rs(&root().join("crates/lca-protocol/src"), &mut files);
    for (path, text) in &files {
        for removed in [
            "refused_with",
            "thinking_level_change_record",
            "custom_message_record",
        ] {
            assert!(
                !text.contains(removed),
                "{} still names removed item `{removed}`",
                path.display()
            );
        }
    }
    let stream_failure = read("crates/lca-protocol/src/stream_failure.rs");
    assert!(stream_failure.contains("pub fn answered("));
    assert!(stream_failure.contains("pub fn transport("));
    let methods = read("crates/lca-protocol/src/record/methods.rs");
    assert!(methods.contains("pub fn usage_record("));
    assert!(methods.contains("pub fn custom_record("));
}

// Verifies: gh #655 - the dead registry `interrupt_all` and provider
// `settings_cell` accessors are gone; the per-call interrupt path and
// `new_with_settings` stay.
#[test]
fn the_lca_core_dead_registry_and_provider_accessors_are_removed() {
    let mut files = Vec::new();
    walk_rs(&root().join("crates/lca-core/src"), &mut files);
    for (path, text) in &files {
        assert!(
            !text.contains("interrupt_all"),
            "{} still names removed `interrupt_all`",
            path.display()
        );
        assert!(
            !text.contains("settings_cell"),
            "{} still names removed `settings_cell`",
            path.display()
        );
    }
    let provider = read("crates/lca-core/src/ext_provider.rs");
    assert!(provider.contains("pub fn new_with_settings("));
    let registry = read("crates/lca-core/src/registry/mod.rs");
    assert!(registry.contains("pub fn tools_view("));
}

// Verifies: gh #657 - the three dead lca-ui accessors are gone; the live
// overlay accessors and the queue view stay.
#[test]
fn the_lca_ui_dead_accessors_and_predicate_are_removed() {
    let mut files = Vec::new();
    walk_rs(&root().join("crates/lca-ui/src"), &mut files);
    for (path, text) in &files {
        for removed in ["pub fn by_kind(", "pub fn pending_len(", "pub fn role_is("] {
            assert!(
                !text.contains(removed),
                "{} still defines removed `{removed}`",
                path.display()
            );
        }
    }
    let stack = read("crates/lca-ui/src/overlay_stack.rs");
    assert!(stack.contains("pub fn top_kind(") && stack.contains("pub fn take_kind("));
    let tabs = read("crates/lca-ui/src/chat_tabs.rs");
    assert!(tabs.contains("pub fn visible_pending_len("));
    let accents = read("crates/lca-ui/src/theme/accents.rs");
    assert!(accents.contains("pub fn hex("));
}

// Verifies: gh #658 - the seven dead lca-tui items are gone; their surviving
// neighbours (the real reload/keyboard/span seams) stay.
#[test]
fn the_lca_tui_seven_dead_items_are_removed() {
    let mut files = Vec::new();
    walk_rs(&root().join("crates/lca-tui/src"), &mut files);
    for (path, text) in &files {
        for removed in [
            "fn apply_line_resets(",
            "fn clear_kitty_state(",
            "fn set_user_bindings(",
            "fn has_active_codes(",
            "fn is_blank(",
            "fn is_whitespace_char(",
            "fn tab_span(",
        ] {
            assert!(
                !text.contains(removed),
                "{} still defines removed `{removed}`",
                path.display()
            );
        }
    }
    let keys = read("crates/lca-tui/src/engine/keybindings.rs");
    for surviving in [
        "pub fn set_kitty_state(",
        "pub fn has_kitty_state(",
        "pub fn user_bindings(",
    ] {
        assert!(keys.contains(surviving), "keybindings lost `{surviving}`");
    }
    let tabs = read("crates/lca-tui/src/widgets/tabs.rs");
    assert!(tabs.contains("pub fn add_span(") && tabs.contains("pub fn tab_at("));
    let ansi = read("crates/lca-tui/src/engine/text/ansi.rs");
    assert!(ansi.contains("pub fn active_codes("));
    let text = read("crates/lca-tui/src/engine/text.rs");
    assert!(text.contains("pub fn is_punctuation_char("));
}

// Verifies: gh #659 - the dead `parse_models_setting` wrapper is gone while
// the grammar owner `profiles::model_entries` still serves the callers.
#[test]
fn the_openai_compatible_dead_parse_models_setting_wrapper_is_removed() {
    let source = read("extensions/openai-compatible/src/lib.rs");
    assert!(
        !source.contains("parse_models_setting"),
        "the dead wrapper is removed from openai-compatible"
    );
    assert!(
        source.contains("profiles::model_entries("),
        "the grammar owner is still called by the live paths"
    );
}
