//! Rows for a command's **typed argument completion** (gh #123): `none`, `file`,
//! and `list(items)` from the spec the guest declared, plus the legal empty list.
//!
//! The provider is built from `UiOptions`, so these drive the real chain rather than
//! a stand-in: the same object the composer asks on every keystroke.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;

use lca_protocol::Completion;
use lca_tui::engine::keybindings::KeybindingsManager;
use lca_tui::widgets::autocomplete::{AutocompleteProvider, Origin};

use crate::chat::Chat;
use crate::chat::tests_support::options;

/// A chat whose host declares `completions` for extension commands.
fn chat_with(completions: BTreeMap<String, Completion>, workspace: PathBuf) -> Chat {
    let mut opts = options();
    opts.command_completions = completions;
    opts.workspace = workspace;
    opts.slash_commands = vec!["/probe".into()];
    Chat::new(opts, Arc::new(KeybindingsManager::new()))
}

fn listed(items: &[&str]) -> BTreeMap<String, Completion> {
    let mut map = BTreeMap::new();
    map.insert(
        "probe".to_string(),
        Completion::List(items.iter().map(|item| (*item).to_string()).collect()),
    );
    map
}

/// The suggestions the composer shows for `text`, as `(value, origin)` pairs.
fn suggestions(chat: &Chat, text: &str) -> Option<Vec<(String, Origin)>> {
    let provider = crate::autocomplete_provider::provider_for(&chat.world.options);
    provider.get_suggestions(text, false).map(|suggestions| {
        suggestions
            .items
            .into_iter()
            .map(|item| (item.value, item.origin))
            .collect()
    })
}

// Verifies: gh #123 - **`list(items)` completes from the candidates the spec
// carried**, filtered by the typed prefix, and the row names the extension it came
// from (a candidate's vocabulary is the extension's own).
#[test]
fn a_list_completion_fills_from_its_candidates() {
    let chat = chat_with(listed(&["submit", "insert:", "chain"]), PathBuf::from("."));
    let all = suggestions(&chat, "/probe ").expect("the argument completes");
    assert_eq!(
        all.iter()
            .map(|(value, _)| value.as_str())
            .collect::<Vec<_>>(),
        ["submit", "insert:", "chain"],
        "every candidate, in the order the spec gave them"
    );
    assert_eq!(all[0].1, Origin::Extension("probe".to_string()));

    let filtered = suggestions(&chat, "/probe ch").expect("a prefix still completes");
    assert_eq!(
        filtered
            .iter()
            .map(|(value, _)| value.as_str())
            .collect::<Vec<_>>(),
        ["chain"],
        "only the candidates matching the prefix"
    );
}

// Verifies: gh #123 - **`none` completes nothing**, which is what the editor did
// before the field existed; the argument stays free text.
#[test]
fn a_none_completion_offers_nothing() {
    let mut map = BTreeMap::new();
    map.insert("probe".to_string(), Completion::None);
    let chat = chat_with(map, PathBuf::from("."));
    assert_eq!(suggestions(&chat, "/probe sub"), None);
}

// Verifies: gh #123 - **`file` completes the workspace's paths**, through the same
// walk the `@` trigger uses (one file walk, not a second written for commands).
#[test]
fn a_file_completion_walks_the_workspace() {
    let dir = lca_testkit::scratch_path("123-file-completion");
    std::fs::create_dir_all(dir.join("src")).expect("mkdir");
    std::fs::write(dir.join("src/main.rs"), "fn main() {}").expect("write");

    let mut map = BTreeMap::new();
    map.insert("probe".to_string(), Completion::File);
    let chat = chat_with(map, dir.clone());
    let found = suggestions(&chat, "/probe src/").expect("the path completes");
    assert!(
        // The value carries the trigger prefix the same walk inserts (`@src/…`),
        // which is what the `@` trigger expects when it hands the item back.
        found
            .iter()
            .any(|(value, _)| value.ends_with("src/main.rs")),
        "the workspace's file is offered: {found:?}"
    );
}

// Verifies: gh #123 - **an empty candidate list is legal and completes nothing.**
// It is a command saying "I have no suggestions right now", not a broken spec, and
// the editor must not fall back to file completion (pi's rule).
#[test]
fn an_empty_candidate_list_is_legal_and_completes_nothing() {
    let chat = chat_with(listed(&[]), PathBuf::from("."));
    assert_eq!(suggestions(&chat, "/probe "), None);
    assert_eq!(suggestions(&chat, "/probe x"), None);
}

// Verifies: gh #168 manual side-by-side - built-in slash rows carry their
// documented description and argument hint (like pi's popup) instead of bare
// names, while an unknown/dynamic command stays description-less.
#[test]
fn builtin_slash_rows_carry_their_documented_description_and_hint() {
    let mut opts = options();
    opts.slash_commands = vec![
        "/model".into(),
        "/thinking".into(),
        "/settings".into(),
        "/rename".into(),
        "/quit".into(),
        "/skill:demo".into(),
        "/probe".into(),
    ];
    let chat = Chat::new(opts, Arc::new(KeybindingsManager::new()));
    let provider = crate::autocomplete_provider::provider_for(&chat.world.options);
    let items: BTreeMap<String, Option<String>> = provider
        .get_suggestions("/", false)
        .expect("the slash menu opens")
        .items
        .into_iter()
        .map(|item| (item.label, item.description))
        .collect();
    assert_eq!(
        items.get("/model").cloned().flatten().as_deref(),
        Some("<id> — list or switch the session's model")
    );
    assert_eq!(
        items.get("/thinking").cloned().flatten().as_deref(),
        Some("<level> — set the reasoning level")
    );
    assert_eq!(
        items.get("/settings").cloned().flatten().as_deref(),
        Some("show the merged configuration and where each value came from")
    );
    assert!(
        items
            .get("/rename")
            .cloned()
            .flatten()
            .is_some_and(|d| d.contains("rename this session")),
        "usage stays in the description"
    );
    assert_eq!(
        items.get("/quit").cloned().flatten().as_deref(),
        Some("leave the interface (alias for /exit)")
    );
    assert_eq!(
        items.get("/skill:demo").cloned().flatten().as_deref(),
        Some("load this skill")
    );
    assert_eq!(
        items.get("/probe").cloned().flatten(),
        None,
        "a dynamic command with no documented description stays bare"
    );
}
