//! Model-catalog and picker rows, split from `chat_command_tests.rs` at gate
//! 11's ceiling (gh #636 slice 3 pushed that file over by expanding the overlay
//! accesses; the seam is the subject the rows already had - the model catalog,
//! its discovery, and the wiring that reads it).
//!
//! Shares the `chat_tests` helpers.

use super::*;
use crate::chat_pickers::ForkPicker;

// Verifies: gh #232 + #233 - a cached catalog opens with rows and no
// refresh thread: the snapshot IS the instant path.
#[test]
fn cached_catalog_opens_with_rows_and_no_refresh_thread() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    let calls = Arc::new(AtomicUsize::new(0));
    let counted = calls.clone();
    let mut opts = options();
    opts.models = Vec::new();
    opts.hooks.models = Some(Arc::new(move || {
        counted.fetch_add(1, Ordering::SeqCst);
        vec![crate::ModelRow::from(("m".to_string(), "M".to_string()))]
    }));
    let mut chat = Chat::new(opts, Arc::new(KeybindingsManager::new()));
    for c in "/model".chars() {
        chat.handle_key(&c.to_string());
    }
    chat.handle_key("\r");
    chat.drain_model_refresh();
    chat.handle_key("\x1b");
    assert_eq!(calls.load(Ordering::SeqCst), 1, "one enumeration");
    for c in "/model".chars() {
        chat.handle_key(&c.to_string());
    }
    chat.handle_key("\r");
    let picker = chat.world.overlays.get::<ModelPicker>().expect("opens");
    assert!(!picker.loading, "no refresh: the snapshot answers");
    assert_eq!(picker.models.len(), 1, "rows on the same frame");
    assert_eq!(calls.load(Ordering::SeqCst), 1, "still one enumeration");
}

// Verifies: gh #232 - an empty discovery closes the loading picker and
// runs the extension `model` command (the gh #31 consent path survives
// the async turn).
#[test]
fn empty_discovery_falls_through_to_consent() {
    use std::sync::Mutex;
    let invoked = Arc::new(Mutex::new(Vec::new()));
    let recorded = invoked.clone();
    let mut opts = options();
    opts.models = Vec::new();
    opts.hooks.models = Some(Arc::new(Vec::new));
    opts.invoke_command = Arc::new(move |name: &str, argument: &str| {
        recorded
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .push((name.to_string(), argument.to_string()));
        vec![lca_protocol::CommandEffect::None]
    });
    let mut chat = Chat::new(opts, Arc::new(KeybindingsManager::new()));
    for c in "/model".chars() {
        chat.handle_key(&c.to_string());
    }
    chat.handle_key("\r");
    assert!(
        chat.world.overlays.has::<ModelPicker>(),
        "loading opens first"
    );
    chat.drain_model_refresh();
    assert!(
        !chat.world.overlays.has::<ModelPicker>(),
        "empty discovery closes the loader"
    );
    assert_eq!(
        invoked
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .as_slice(),
        &[("model".to_string(), String::new())],
        "the extension command runs consent"
    );
}

// Verifies: gh #75 (pi's `/name`) - `/name` renames the live session
// like `/rename`, through the same host seam.
#[test]
fn slash_name_renames_through_the_host() {
    let mut opts = options();
    opts.hooks.current_session_id = Some(Arc::new(|| "s1".to_string()));
    opts.hooks.rename_session = Some(Arc::new(|id: &str, name: &str| {
        assert_eq!(id, "s1");
        Ok(format!("renamed to '{name}'"))
    }));
    let mut chat = Chat::new(opts, Arc::new(KeybindingsManager::new()));
    for c in "/name my title".chars() {
        chat.handle_key(&c.to_string());
    }
    chat.handle_key("\r");
    assert_eq!(
        chat.last_notice().as_deref(),
        Some("renamed to 'my title'"),
        "the host seam answers"
    );
}

// Verifies: gh #242 - a model advertising no reasoning levels gets a
// notice naming it, not an empty picker.
#[test]
fn a_model_without_reasoning_gets_a_notice_not_a_picker() {
    let mut chat = chat();
    chat.world.options.hooks.thinking_offered = Some(std::sync::Arc::new(Vec::new));
    chat.open_thinking_picker();
    assert!(
        !chat.world.overlays.has::<ThinkingPicker>(),
        "no picker opens"
    );
    let notice = chat.last_notice().unwrap_or_default();
    assert!(
        notice.contains("does not support thinking"),
        "the notice names the gap: {notice:?}"
    );
}

// Verifies: gh #254 - Enter on open forks immediately at a forkable
// message. After an `all`-mode flush (one joined record), the default
// cursor is index 0 — before the fix the phantom second entry made
// Enter fork index 1, and the host answered "no user message at
// index 1".
#[test]
fn fork_enter_on_open_forks_the_latest_record() {
    use std::sync::Mutex;
    let mut opts = options();
    let forked_at = Arc::new(Mutex::new(Vec::new()));
    let seen = forked_at.clone();
    opts.hooks.fork_at = Some(Arc::new(move |n: usize| {
        seen.lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .push(n);
        crate::state::ForkReport {
            id: Some("forked-id".to_string()),
            notice: format!("✓ Forked from turn {n} (session: forked-id)"),
        }
    }));
    opts.hooks.switch_session = Some(Arc::new(|_id: &str| Some(Vec::new())));
    let mut chat = Chat::new(opts, Arc::new(KeybindingsManager::new()));
    chat.follow_up_mode = lca_protocol::QueueMode::All;
    chat.queue_submit("first".into(), lca_protocol::SubmitMode::FollowUp);
    chat.queue_submit("second".into(), lca_protocol::SubmitMode::FollowUp);
    assert_eq!(chat.take_next_pending().as_deref(), Some("first\n\nsecond"));
    for c in "/fork".chars() {
        chat.handle_key(&c.to_string());
    }
    chat.handle_key("\r");
    let picker = chat
        .world
        .overlays
        .get::<ForkPicker>()
        .expect("picker opens");
    assert_eq!(picker.selected, 0, "the one record is the default");
    chat.handle_key("\r");
    assert_eq!(
        forked_at
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .as_slice(),
        &[0],
        "Enter on open forks index 0"
    );
    assert_eq!(chat.editor.text(), "first\n\nsecond", "the text restores");
}

// Verifies: gh #408 side-by-side - **a command is offered once.** The host's
// `slash_commands()` inserts `/settings` explicitly and also derives it from
// `HANDLED_NAMES`, so the popup showed two identical rows (pi shows one). The
// duplication is upstream in `lca-cli` and that tree is out of this cycle's
// boundary, so the dedupe lands where the list becomes suggestions - which is also
// the layer that must never offer the same thing twice.
#[test]
fn a_command_appears_in_the_popup_only_once() {
    let mut opts = options();
    opts.slash_commands = vec![
        "/help".into(),
        "/settings".into(),
        "/settings".into(),
        "/model".into(),
        "/model".into(),
        "/model".into(),
    ];
    use lca_tui::widgets::autocomplete::AutocompleteProvider;
    let provider = super::provider_for(&opts);
    let suggestions = provider.get_suggestions("/set", false).expect("offers");
    assert_eq!(
        suggestions.items.len(),
        1,
        "one row per command, however many times the host lists it: {:?}",
        suggestions
            .items
            .iter()
            .map(|i| &i.label)
            .collect::<Vec<_>>()
    );
    let model = provider.get_suggestions("/mod", false).expect("offers");
    assert_eq!(model.items.len(), 1, "and the same for a repeated name");
}
