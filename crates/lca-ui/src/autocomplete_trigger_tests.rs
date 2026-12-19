//! Extension-provided autocomplete triggers at the interface seam (gh #408):
//! registering an extension trigger over the built-in provider, the one popup
//! with origin tags/window cap/columns, and the standard accept verdict.

use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use lca_tui::engine::keybindings::KeybindingsManager;
use lca_tui::engine::text::visible_width;
use lca_tui::widgets::autocomplete::trigger::{
    AbortSignal, QueryHandle, QueryResult, RegisteredTrigger, TriggerChain, TriggerQuery,
};
use lca_tui::widgets::autocomplete::{
    AutocompleteItem, CombinedAutocompleteProvider, Origin, Suggestions,
};
use lca_tui::widgets::editor::Editor;

use crate::chat::Chat;
use crate::state::UiOptions;

/// An immediate async query: returns the same rows for every token and records
/// the tokens it was asked for.
struct Rows {
    items: Vec<AutocompleteItem>,
    asked: Mutex<Vec<String>>,
    queries: AtomicU64,
}

impl Rows {
    fn new(items: Vec<AutocompleteItem>) -> Arc<Self> {
        Arc::new(Self {
            items,
            asked: Mutex::new(Vec::new()),
            queries: AtomicU64::new(0),
        })
    }

    fn asked(&self) -> Vec<String> {
        self.asked.lock().expect("lock").clone()
    }
}

impl TriggerQuery for Rows {
    fn start(&self, token: &str, _signal: AbortSignal) -> QueryHandle {
        self.queries.fetch_add(1, Ordering::SeqCst);
        self.asked.lock().expect("lock").push(token.to_string());
        let (tx, rx) = std::sync::mpsc::channel();
        let _ = tx.send(QueryResult::Rows(self.items.clone()));
        QueryHandle { rx }
    }
}

fn row(value: &str, description: &str) -> AutocompleteItem {
    AutocompleteItem {
        value: value.to_string(),
        label: value.to_string(),
        description: Some(description.to_string()),
        origin: Origin::Builtin,
        dim: false,
    }
}

fn options_with(triggers: Vec<RegisteredTrigger>) -> UiOptions {
    let mut opts = crate::chat::tests_support::options();
    opts.hooks.autocomplete_triggers = triggers;
    opts
}

// Verifies: gh #408 - an extension trigger offers async rows inline in the one
// popup, each carrying its typed origin tag (`[extension: <name>]`), with the
// window cap and column truncation respected, and the host never calls the
// built-in command/path providers for a token the trigger owns.
#[test]
fn an_extension_trigger_offers_async_rows_inline_with_origin_tags() {
    let query = Rows::new(
        (0..7)
            .map(|i| row(&format!("#{i}"), &format!("issue {i}")))
            .collect(),
    );
    let mut opts = options_with(vec![RegisteredTrigger {
        prefix: "#".to_string(),
        origin: "tracker".to_string(),
        query: query.clone(),
    }]);
    opts.workspace = PathBuf::from(".");
    let mut chat = Chat::new(opts, Arc::new(KeybindingsManager::new()));

    chat.handle_key("#");
    let suggestions = chat.editor.suggestions().expect("the popup is open");
    assert_eq!(suggestions.items.len(), 7, "all rows from the query");
    assert_eq!(
        suggestions.items[0].origin,
        Origin::Extension("tracker".to_string()),
        "rows carry the extension origin as a typed field"
    );
    assert_eq!(query.asked(), vec!["".to_string()], "the query ran for #");

    // The popup windows at most five rows and hints at the remainder.
    let (start, end) = chat.editor.popup_window().expect("windowed");
    assert_eq!((start, end), (0, 5), "the window cap is respected");
    assert!(
        chat.editor
            .popup_hint()
            .is_some_and(|hint| hint.contains("2 more")),
        "the popup says how many rows overflow"
    );

    // A wide pane draws the two-column row with the origin tag; a narrow one
    // truncates within the width without wrapping or losing the cap.
    let wide = chat.editor.render_popup(80);
    assert_eq!(wide.len(), 5, "only the visible window is painted");
    assert!(
        wide[0].contains("issue 0") && wide[0].contains("[extension: tracker]"),
        "the description column and origin tag are drawn: {:?}",
        wide[0]
    );
    for line in chat.editor.render_popup(30) {
        assert!(
            visible_width(&line) <= 30,
            "a narrow popup row truncates to width: {line:?} ({} cells)",
            visible_width(&line)
        );
    }

    // Typing deeper re-queries with the token after the prefix, and the frame
    // itself paints the popup inline (no second popup, no modal).
    chat.handle_key("1");
    assert_eq!(
        query.asked(),
        vec!["".to_string(), "1".to_string()],
        "the token after the prefix reaches the query"
    );
    let frame = chat
        .viewport(80, 30, 0)
        .iter()
        .map(|line| lca_tui::engine::text::strip_terminal_sequences(line))
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        frame.contains("issue 0") && frame.contains("[extension: tracker]"),
        "the popup renders inline in the frame:\n{frame}"
    );
}

// Verifies: gh #408 - accepting an extension row follows the standard
// trailing-space verdict: the trigger row's `file_completion` is false, so the
// value is inserted verbatim and the popup closes; Tab and Enter both accept,
// and Escape dismisses without changing the buffer. A file completion row in
// the same editor still appends its trailing space, so the rule is one verdict
// and not a special case for extensions.
#[test]
fn accepting_an_extension_row_follows_the_standard_trailing_space_verdict() {
    fn editor_with_trigger() -> Editor {
        let inner = Arc::new(CombinedAutocompleteProvider::new(
            Vec::new(),
            PathBuf::from("."),
        ));
        let mut chain = TriggerChain::new(inner, Duration::from_secs(2));
        chain
            .register("#", "tracker", Rows::new(vec![row("#12", "issue twelve")]))
            .expect("legal trigger");
        let mut editor = Editor::new();
        editor.set_autocomplete(Arc::new(chain));
        editor.insert_str("fix #1");
        assert!(
            editor.suggestions().is_some(),
            "the trigger opened the popup"
        );
        editor
    }

    let mut tab = editor_with_trigger();
    tab.handle_key("\t");
    assert_eq!(tab.text(), "fix #12", "Tab inserts the value verbatim");
    assert!(
        tab.suggestions().is_none(),
        "a trigger accept commits and closes the popup"
    );

    let mut enter = editor_with_trigger();
    enter.handle_key("\r");
    assert_eq!(enter.text(), "fix #12", "Enter accepts the same way");
    assert!(enter.suggestions().is_none(), "Enter closes the popup too");

    let mut escape = editor_with_trigger();
    let event = escape.handle_key("\x1b");
    assert!(
        matches!(event, lca_tui::widgets::editor::EditorEvent::Dismissed),
        "Escape is a dismissal, not an edit: {event:?}"
    );
    assert_eq!(escape.text(), "fix #1", "the buffer is untouched");
    assert!(escape.suggestions().is_none(), "and the popup is closed");

    // The standard verdict itself: a file row (file_completion = true) keeps
    // its trailing space, so the trigger row's no-space result is the rule.
    let mut file = Editor::new();
    file.insert_str("src/m");
    file.set_suggestions(Suggestions {
        items: vec![AutocompleteItem {
            value: "src/main.rs".to_string(),
            label: "src/main.rs".to_string(),
            description: None,
            origin: Origin::Builtin,
            dim: false,
        }],
        prefix: "src/m".to_string(),
        file_completion: true,
    });
    file.handle_key("\t");
    assert_eq!(
        file.text(),
        "src/main.rs ",
        "a file completion still appends its trailing space"
    );
}
