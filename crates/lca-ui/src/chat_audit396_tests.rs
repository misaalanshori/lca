//! Gh #396 rows: scoped-picker query/bulk/reorder/unsaved/strikethrough,
//! `/model` scope + detail + background refresh, and the thinking cycle.

use super::tests::{options, strip};
use crate::chat::Chat;
use lca_protocol::CommandEffect;
use lca_tui::engine::keybindings::KeybindingsManager;
use std::sync::Arc;

fn row(id: &str, enabled: bool) -> crate::state::ScopedModelRow {
    crate::state::ScopedModelRow {
        id: id.to_string(),
        label: id.to_string(),
        context: 0,
        enabled,
    }
}

fn open_scoped(chat: &mut Chat) {
    for c in "/scoped-models".chars() {
        chat.handle_key(&c.to_string());
    }
    chat.handle_key("\r");
}

// Verifies: gh #396 - **type `be`, bulk toggle: only `beta` changes.**
#[test]
fn type_be_bulk_toggle_only_beta_changes() {
    let mut opts = options();
    opts.hooks.scoped_models = Some(Arc::new(|| {
        vec![row("alpha", false), row("beta", false), row("gamma", false)]
    }));
    let mut chat = Chat::new(opts, Arc::new(KeybindingsManager::new()));
    open_scoped(&mut chat);
    assert!(
        !chat
            .world
            .overlays
            .get::<crate::chat_pickers::ScopedModelsPicker>()
            .expect("open")
            .dirty
    );
    for c in "be".chars() {
        chat.handle_key(&c.to_string());
    }
    chat.handle_key("\u{1}"); // Ctrl+A
    let picker = chat
        .world
        .overlays
        .get::<crate::chat_pickers::ScopedModelsPicker>()
        .expect("open");
    assert_eq!(picker.checked, vec!["beta".to_string()]);
    assert!(picker.dirty, "the title shows (unsaved)");
    let frame = strip(&chat.viewport(100, 30, 0)).join("\n");
    assert!(frame.contains("(unsaved)"), "title names unsaved:\n{frame}");
}

// Verifies: gh #396 - **order after two moves** with the highlight riding the
// moved entry, and reordering is refused while a query is typed.
#[test]
fn the_order_after_two_moves_keeps_the_highlight_on_the_entry() {
    let mut opts = options();
    opts.hooks.scoped_models = Some(Arc::new(|| {
        vec![row("aaa", true), row("bbb", true), row("ccc", true)]
    }));
    let mut chat = Chat::new(opts, Arc::new(KeybindingsManager::new()));
    open_scoped(&mut chat);
    chat.handle_key("\x1b[1;3B"); // alt+down
    chat.handle_key("\x1b[1;3B"); // alt+down
    let picker = chat
        .world
        .overlays
        .get::<crate::chat_pickers::ScopedModelsPicker>()
        .expect("open");
    let ids: Vec<&str> = picker.rows.iter().map(|row| row.id.as_str()).collect();
    assert_eq!(ids, vec!["bbb", "ccc", "aaa"], "two moves reorder the list");
    assert_eq!(
        picker.selected_row().map(|row| row.id.as_str()),
        Some("aaa"),
        "the highlight rides the moved entry"
    );
    assert!(picker.dirty);
    // With a query, Alt+Down is not a reorder.
    chat.handle_key("b");
    let before: Vec<String> = chat
        .world
        .overlays
        .get::<crate::chat_pickers::ScopedModelsPicker>()
        .expect("open")
        .rows
        .iter()
        .map(|row| row.id.clone())
        .collect();
    chat.handle_key("\x1b[1;3B");
    let after: Vec<String> = chat
        .world
        .overlays
        .get::<crate::chat_pickers::ScopedModelsPicker>()
        .expect("open")
        .rows
        .iter()
        .map(|row| row.id.clone())
        .collect();
    assert_eq!(before, after, "no reorder while filtered");
}

// Verifies: gh #396 - **the title shows `(unsaved)` until Enter saves**, and an
// entry whose model is in no list is struck through.
#[test]
fn the_scoped_title_is_unsaved_until_save_and_unavailable_rows_are_struck() {
    let mut opts = options(); // options.models = alpha, beta
    opts.plain = false;
    opts.theme = "dark".to_string();
    opts.hooks.scoped_models = Some(Arc::new(|| {
        vec![row("alpha", true), row("beta", true), row("gamma", true)]
    }));
    let saved = Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
    let sink = saved.clone();
    opts.hooks.save_scoped_models = Some(Arc::new(move |ids: Vec<String>| {
        sink.lock().unwrap_or_else(|p| p.into_inner()).extend(ids);
        "saved".to_string()
    }));
    let mut chat = Chat::new(opts, Arc::new(KeybindingsManager::new()));
    open_scoped(&mut chat);
    let before = chat.viewport(100, 30, 0).join("\n");
    assert!(!before.contains("(unsaved)"), "clean title before edits");
    assert!(before.contains("[unavailable]"), "gamma is in no list");
    assert!(before.contains("\x1b[9m"), "and is struck through");
    chat.handle_key("\x1b[B"); // beta
    chat.handle_key("\x1b[B"); // gamma
    chat.handle_key(" "); // toggle gamma off -> dirty
    let dirty = strip(&chat.viewport(100, 30, 0)).join("\n");
    assert!(dirty.contains("(unsaved)"), "after a change:\n{dirty}");
    chat.handle_key("\r");
    assert!(
        !chat
            .world
            .overlays
            .has::<crate::chat_pickers::ScopedModelsPicker>()
    );
    assert_eq!(
        *saved.lock().unwrap_or_else(|p| p.into_inner()),
        vec!["alpha".to_string(), "beta".to_string()],
        "Enter saved the checked set"
    );
}

fn paint_model(chat: &mut Chat) -> String {
    strip(&chat.viewport(120, 30, 0)).join("\n")
}

// Verifies: gh #396 - **`/model` shows the scope row and the highlighted-item
// detail line**, both always present, and Tab toggles `all` to `chosen (n)`.
#[test]
fn model_picker_shows_the_scope_row_and_detail_line() {
    let mut opts = options();
    opts.models = vec![
        crate::ModelRow::from(("alpha".to_string(), "alpha".to_string())),
        crate::ModelRow::from(("beta".to_string(), "beta".to_string())),
    ];
    opts.hooks.scoped_models = Some(Arc::new(|| {
        let mut rows = vec![
            crate::state::ScopedModelRow {
                id: "alpha".to_string(),
                label: "alpha".to_string(),
                context: 0,
                enabled: true,
            },
            crate::state::ScopedModelRow {
                id: "beta".to_string(),
                label: "beta".to_string(),
                context: 0,
                enabled: false,
            },
        ];
        rows.truncate(2);
        rows
    }));
    opts.hooks.model_detail = Some(Arc::new(|id: &str| {
        Some(crate::state::ModelFacts {
            provider: "acme".to_string(),
            id: id.to_string(),
            context: 128_000,
            price: Some((1.5, 3.0)),
        })
    }));
    let mut chat = Chat::new(opts, Arc::new(KeybindingsManager::new()));
    for c in "/model".chars() {
        chat.handle_key(&c.to_string());
    }
    chat.handle_key("\r");
    let frame = paint_model(&mut chat);
    assert!(frame.contains("scope: all"), "{frame}");
    chat.handle_key("\x1b[B"); // down to beta
    let frame = paint_model(&mut chat);
    assert!(
        frame.contains("provider: acme")
            && frame.contains("id: beta")
            && frame.contains("context: 128k")
            && frame.contains("price: $1.50/$3.00 per 1M"),
        "the detail line names the highlighted model:\n{frame}"
    );
    chat.handle_key("\t"); // Tab toggles scope
    let frame = paint_model(&mut chat);
    assert!(frame.contains("scope: chosen (1)"), "{frame}");
    assert!(
        frame.contains("provider: acme"),
        "detail line stays in place"
    );
}

// Verifies: gh #396 - **refresh with a slow and failing list**: a stale list
// opens at once with `refreshing…`, lands as `updated` keeping the highlighted
// id, and a failing refresh says `could not refresh: <provider>`.
#[test]
fn refresh_with_a_slow_and_failing_list_keeps_the_highlight_and_names_the_provider() {
    use std::sync::Barrier;
    let gate = Arc::new(Barrier::new(2));
    let held = gate.clone();
    let mut opts = options();
    opts.hooks.model_refresh = Some(Arc::new(move || {
        held.wait();
        Ok(vec![
            crate::ModelRow::from(("aaa".to_string(), "aaa".to_string())),
            crate::ModelRow::from(("alpha".to_string(), "alpha".to_string())),
            crate::ModelRow::from(("beta".to_string(), "beta".to_string())),
        ])
    }));
    let mut chat = Chat::new(opts, Arc::new(KeybindingsManager::new()));
    chat.model_rows_cache = Some(vec![
        crate::ModelRow::from(("alpha".to_string(), "alpha".to_string())),
        crate::ModelRow::from(("beta".to_string(), "beta".to_string())),
    ]);
    chat.model_rows_fetched_at =
        Some(std::time::Instant::now() - std::time::Duration::from_secs(601));
    for c in "/model".chars() {
        chat.handle_key(&c.to_string());
    }
    chat.handle_key("\r");
    let frame = paint_model(&mut chat);
    assert!(
        frame.contains("refreshing…"),
        "footer says refreshing:\n{frame}"
    );
    assert!(
        frame.contains("alpha") && frame.contains("beta"),
        "the stored list paints at once:\n{frame}"
    );
    chat.handle_key("\x1b[B"); // highlight beta by id
    gate.wait();
    chat.drain_model_refresh();
    let picker = chat
        .world
        .overlays
        .get::<crate::chat_pickers::ModelPicker>()
        .expect("open");
    assert_eq!(
        picker.selected_model(),
        Some("beta"),
        "highlight kept by id"
    );
    let frame = paint_model(&mut chat);
    assert!(frame.contains("updated"), "footer says updated:\n{frame}");

    // Failing list: cached rows remain, footer names the provider.
    let mut failing = options();
    failing.hooks.model_refresh = Some(Arc::new(|| Err("openai".to_string())));
    let mut chat = Chat::new(failing, Arc::new(KeybindingsManager::new()));
    chat.model_rows_cache = Some(vec![crate::ModelRow::from((
        "alpha".to_string(),
        "alpha".to_string(),
    ))]);
    chat.model_rows_fetched_at =
        Some(std::time::Instant::now() - std::time::Duration::from_secs(601));
    for c in "/model".chars() {
        chat.handle_key(&c.to_string());
    }
    chat.handle_key("\r");
    chat.drain_model_refresh();
    let frame = paint_model(&mut chat);
    assert!(frame.contains("could not refresh: openai"), "{frame}");
    assert!(
        frame.contains("alpha"),
        "the cached row still shows:\n{frame}"
    );
}

// Verifies: gh #396 - **the cycle over a model with three levels** steps
// through them in order, updating the footer and the border.
#[test]
fn the_cycle_over_a_model_with_three_levels_syncs_footer_and_border() {
    let mut opts = options();
    opts.plain = false;
    opts.theme = "dark".to_string();
    opts.hooks.thinking_offered = Some(Arc::new(|| {
        vec!["low".to_string(), "medium".to_string(), "high".to_string()]
    }));
    opts.hooks.persist_setting = Some(Arc::new(|_, _| Ok(())));
    let mut chat = Chat::new(opts, Arc::new(KeybindingsManager::new()));
    let cell = chat.world.options.thinking.clone();
    chat.world.options.hooks.set_thinking = Some(Arc::new(move |level: Option<&str>| {
        *cell.lock().unwrap_or_else(|p| p.into_inner()) = level.map(str::to_string);
        format!("thinking: {}", level.unwrap_or("provider default"))
    }));
    let before_frame = chat.viewport(80, 24, 0).join("\n");
    let before_border = before_frame
        .lines()
        .find(|l| l.contains('─'))
        .unwrap_or("")
        .to_string();
    chat.handle_key("\x1b[Z"); // shift+tab
    assert_eq!(chat.thinking_level().as_deref(), Some("low"));
    let frame = chat.viewport(80, 24, 0).join("\n");
    assert!(
        strip(
            &frame
                .split('\n')
                .collect::<Vec<_>>()
                .iter()
                .map(|s| s.to_string())
                .collect::<Vec<_>>()
        )
        .join("\n")
        .contains("low")
    );
    chat.handle_key("\x1b[Z");
    assert_eq!(chat.thinking_level().as_deref(), Some("medium"));
    chat.handle_key("\x1b[Z");
    assert_eq!(chat.thinking_level().as_deref(), Some("high"));
    let after_frame = chat.viewport(80, 24, 0).join("\n");
    let after_border = after_frame
        .lines()
        .find(|l| l.contains('─'))
        .unwrap_or("")
        .to_string();
    assert_ne!(before_border, after_border, "the border follows the level");
    chat.handle_key("\x1b[Z");
    assert_eq!(chat.thinking_level().as_deref(), Some("low"), "wraps");
    // Plan mode leaves the key out of the thinking cycle.
    let _ = chat.toggle_plan_mode();
    assert!(chat.world.options.hooks.plan_mode.snapshot().enabled());
    chat.handle_key("\x1b[Z");
    assert_eq!(
        chat.thinking_level().as_deref(),
        Some("low"),
        "plan mode does not cycle thinking"
    );
    let _ = CommandEffect::None;
}
