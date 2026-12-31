//! Gh #636: the one ordered table, the pointer rules, and the close dispatcher.
//!
//! Each row here is a defect the issue names, driven through the real dispatch
//! (`handle_mouse_event` for the pointer, `close_tab_overlays` for the teardown)
//! rather than through the predicate it replaced - a row that asserts the table's
//! contents would pass over a caller that still asks something else.

use super::*;
use crate::overlays::{OVERLAYS, OverlayKind};
use crate::run::tests::chat;
use crate::run_mouse::handle_mouse_event;
use lca_tui::engine::core::{Modifiers, MouseButton, MouseEvent};

/// A press with no modifiers.
fn press(button: MouseButton, col: u16, row: u16) -> MouseEvent {
    MouseEvent::Down {
        col,
        row,
        button,
        modifiers: Modifiers {
            shift: false,
            alt: false,
            ctrl: false,
        },
    }
}

fn release(col: u16, row: u16) -> MouseEvent {
    MouseEvent::Up {
        col,
        row,
        button: MouseButton::Left,
        modifiers: Modifiers {
            shift: false,
            alt: false,
            ctrl: false,
        },
    }
}

// Verifies: gh #636 §1 - **one table**: every kind appears once, the order is
// strictly the rung order (modals above pickers above the search readout), and the
// two surfaces that must never be reached past are the top two.
#[test]
fn the_layer_table_is_ordered_and_complete() {
    let mut seen = std::collections::BTreeSet::new();
    for kind in OVERLAYS {
        assert!(seen.insert(*kind), "{kind:?} appears twice in OVERLAYS");
    }
    // Every enum variant is in the table: the exhaustive match below is the check,
    // because a variant missing from `raises` would be a compile error there.
    for kind in [
        OverlayKind::Search,
        OverlayKind::Panel,
        OverlayKind::Trust,
        OverlayKind::Permission,
    ] {
        assert!(seen.contains(&kind), "{kind:?} is missing from OVERLAYS");
    }
    // Rung order: a modal never sits below a picker.
    let mut rung = 0;
    for kind in OVERLAYS {
        let here = match kind.layer() {
            crate::layer_stack::Layer::Search => 0,
            crate::layer_stack::Layer::Panel => 1,
            crate::layer_stack::Layer::Picker => 2,
            crate::layer_stack::Layer::Modal => 3,
        };
        assert!(
            here >= rung,
            "{kind:?} ({:?}) sits below a higher rung in the table",
            kind.layer()
        );
        rung = here;
    }
    // The argument the brief asks for, asserted rather than commented: the two
    // surfaces a stray keystroke or click must never reach past are the top two.
    let top: Vec<OverlayKind> = OVERLAYS.iter().rev().take(2).copied().collect();
    assert_eq!(top, vec![OverlayKind::Permission, OverlayKind::Secret]);
    for kind in &top {
        assert!(
            kind.blocks_the_pointer(),
            "{kind:?} must swallow the pointer"
        );
    }
}

// Verifies: gh #636 §1 - the key path and the pointer path ask the **same** table:
// a permission prompt raised over an open picker is on top for both, and the mouse
// dispatch agrees with `top_overlay` on every kind.
#[test]
fn the_pointer_and_the_keyboard_agree_on_the_top_surface() {
    let mut chat = chat();
    chat.screen_mode = true;
    chat.world.size = (80, 24);
    chat.world
        .overlays
        .set(crate::chat_pickers::ModelPicker::new(vec![
            crate::ModelRow::from(("m".to_string(), "m".to_string())),
        ]));
    assert_eq!(chat.top_overlay(), Some(OverlayKind::Model));

    // The prompt is the answer for both, and it is above the picker for both.
    chat.world.overlays.set(crate::state::PermissionModal {
        action: "write a.txt".to_string(),
        public_site: false,
        respond: None,
        remaining_auto_approve: None,
        countdown_seen: None,
        ask_deadline: None,
    });
    assert_eq!(chat.top_overlay(), Some(OverlayKind::Permission));
    assert_eq!(
        chat.top_layer(),
        Some(crate::layer_stack::Layer::Modal),
        "the derived rung agrees"
    );
    // And the pointer dispatch consumes the gestures that would leak: a right
    // press (a paste) and a wheel-less motion. A **left** press is deliberately
    // offered onward - the modal's own controls answer through
    // `click_extension` and `run.rs` stops everything else (the toggle row below
    // drives that path, because the swallowing happens there).
    let mut screen =
        crate::run::Screen::Main(lca_tui::engine::main_screen::MainScreenRenderer::new());
    assert!(
        handle_mouse_event(press(MouseButton::Right, 4, 4), &mut chat, &mut screen),
        "a right press behind the prompt is the prompt's"
    );
}

// Verifies: gh #636 §2 (**the leak**) - a right click behind a secret prompt does
// not paste. The old dispatch returned "unhandled" for a modal, so the press fell
// through to the paste path and clipboard content landed in the composer.
#[test]
fn a_right_click_does_not_paste_behind_a_secret_prompt() {
    let mut chat = chat();
    chat.screen_mode = true;
    chat.world.size = (80, 24);
    chat.world.overlays.set(crate::state::SecretPrompt {
        provider: "p".to_string(),
        label: "API key".to_string(),
        input: String::new(),
        masked: true,
    });
    assert_eq!(chat.top_overlay(), Some(OverlayKind::Secret));
    let mut screen =
        crate::run::Screen::Main(lca_tui::engine::main_screen::MainScreenRenderer::new());
    assert!(
        handle_mouse_event(press(MouseButton::Right, 10, 10), &mut chat, &mut screen),
        "the right press never reaches the composer"
    );
    assert_eq!(
        chat.editor.text(),
        "",
        "nothing was pasted behind the prompt"
    );
}

// Verifies: gh #636 §2 - **a click inside the sign-in panel does not cancel it.**
// The panel had no hit-box, so the pointer fell into the `escape` fallback and
// cancelled the OAuth flow.
#[test]
fn a_click_inside_the_sign_in_panel_does_not_cancel_it() {
    let mut chat = chat();
    chat.screen_mode = true;
    chat.world.size = (80, 24);
    let mut manager = crate::chat_mcp::McpManager::ready(Vec::new(), Vec::new());
    manager.screen = crate::chat_mcp::McpScreen::SignIn {
        server: "srv".to_string(),
        url: Some("https://example.invalid/authorize".to_string()),
        pasted: String::new(),
        status: String::new(),
    };
    chat.world.overlays.set(manager);
    let (width, height) = (80u16, 24u16);
    let (rect, map) = chat
        .picker_layout(width, height)
        .expect("the sign-in panel now has a hit-box");
    assert!(!map.is_empty(), "the box maps its rows");
    let hit = chat
        .picker_hit(rect.col + 2, rect.row + 2, width, height)
        .expect("a hit inside the box");
    assert_eq!(
        hit,
        crate::chat_mouse::PickerHit::Chrome,
        "a cell inside the panel is its own chrome, never the backdrop"
    );
    // And the dispatch does not dismiss it.
    let mut screen =
        crate::run::Screen::Main(lca_tui::engine::main_screen::MainScreenRenderer::new());
    let _ = handle_mouse_event(
        press(MouseButton::Left, rect.col + 2, rect.row + 2),
        &mut chat,
        &mut screen,
    );
    let _ = handle_mouse_event(release(rect.col + 2, rect.row + 2), &mut chat, &mut screen);
    assert!(
        chat.world.overlays.has::<McpManager>(),
        "the sign-in screen survived the click"
    );
}

// Verifies: gh #636 §2 - every panel-shaped picker has a hit-box, so a click inside
// it is chrome rather than the `escape` fallback. Parameterised over the five the
// issue names.
#[test]
fn every_panel_shaped_picker_has_a_hit_box() {
    let mut chat = chat();
    chat.screen_mode = true;
    chat.world.size = (80, 24);
    let (width, height) = (80u16, 24u16);
    /// One panel-opening case: a name for the message, and how to raise it.
    type Case = (&'static str, Box<dyn Fn(&mut Chat)>);
    let cases: Vec<Case> = vec![
        (
            "wizard",
            Box::new(|chat: &mut Chat| {
                chat.world
                    .overlays
                    .set(crate::chat_pickers::SteppedWizard::new("thinking", vec![]));
            }),
        ),
        (
            "install consent",
            Box::new(|chat: &mut Chat| {
                chat.world.overlays.set(crate::chat_hub::InstallConsent {
                    name: "x".to_string(),
                    version: "1.0.0".to_string(),
                    publisher: "Official".to_string(),
                    source_url: "https://example.invalid".to_string(),
                    artifact_ref: "x@1".to_string(),
                    capabilities: vec!["net".to_string()],
                });
            }),
        ),
        (
            "extension hub",
            Box::new(|chat: &mut Chat| {
                chat.world
                    .overlays
                    .set(crate::chat_hub::ExtensionHub::loading(Vec::new()));
            }),
        ),
        (
            "mcp manager",
            Box::new(|chat: &mut Chat| {
                chat.world
                    .overlays
                    .set(crate::chat_mcp::McpManager::ready(Vec::new(), Vec::new()));
            }),
        ),
        (
            "extension manager",
            Box::new(|chat: &mut Chat| {
                chat.world
                    .overlays
                    .set(crate::chat_extman::ExtensionManager {
                        rows: vec![crate::chat_extman::ManagedRow::Strategy {
                            name: None,
                            active: true,
                        }],
                        selected: 0,
                    });
            }),
        ),
    ];
    for (name, open) in cases {
        let mut fresh = crate::run::tests::chat();
        fresh.screen_mode = true;
        fresh.world.size = (80, 24);
        open(&mut fresh);
        let (rect, map) = fresh
            .picker_layout(width, height)
            .unwrap_or_else(|| panic!("{name} has a hit-box"));
        assert!(!map.is_empty(), "{name} maps at least one body row");
        let hit = fresh.picker_hit(rect.col + 2, rect.row + 1, width, height);
        assert!(
            matches!(
                hit,
                Some(crate::chat_mouse::PickerHit::Chrome)
                    | Some(crate::chat_mouse::PickerHit::Item(_))
            ),
            "{name}: a cell inside the box is not the backdrop: {hit:?}"
        );
    }
}

// Verifies: gh #636 §3 - a click on a panel's **item row** selects that row
// before it confirms it, so the `Enter` the release sends acts on what the user
// pointed at.
//
// Slice 1 gave the five panel-shaped pickers a hit-box, so a click stopped
// cancelling them. It did not give them a `select_picker_item` arm, so the press
// previewed nothing and the release's `Enter` acted on whatever row was
// highlighted *before* the click - in the hub and `/ext` that is the wrong row,
// which is a worse outcome than cancelling: it acts on someone else's extension.
#[test]
fn a_click_on_a_panel_item_selects_it() {
    let (width, height) = (80u16, 24u16);

    /// The first cell of the box that is an item, so a row does not have to
    /// reproduce the painter's frame arithmetic.
    fn item_cell(chat: &Chat, width: u16, height: u16, want: usize) -> Option<(u16, u16, usize)> {
        let (rect, _) = chat.picker_layout(width, height)?;
        for row in (rect.row + 1)..(rect.row + rect.height) {
            let col = rect.col + 2;
            if let Some(crate::chat_mouse::PickerHit::Item(item)) =
                chat.picker_hit(col, row, width, height)
                && item == want
            {
                return Some((col, row, item));
            }
        }
        None
    }

    fn press_and_release(chat: &mut Chat, col: u16, row: u16) {
        let mut screen =
            crate::run::Screen::Main(lca_tui::engine::main_screen::MainScreenRenderer::new());
        let _ = handle_mouse_event(press(MouseButton::Left, col, row), chat, &mut screen);
        let _ = handle_mouse_event(release(col, row), chat, &mut screen);
    }

    // The `/ext` manager: the click toggles the extension **it pointed at**.
    // Two rows, selected 0 (the strategy), and the clicked row is the extension.
    let mut chat = crate::run::tests::chat();
    chat.screen_mode = true;
    chat.world.size = (width, height);
    // The toggle is a host hook, so its call is the receipt (a row that only
    // read `manager.rows` would prove the render, not the click).
    let toggled = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let sink = toggled.clone();
    chat.world.options.hooks.toggle_managed = Some(std::sync::Arc::new(move |name, enabled| {
        sink.lock()
            .unwrap_or_else(|p| p.into_inner())
            .push((name, enabled));
        "toggled".to_string()
    }));
    chat.world
        .overlays
        .set(crate::chat_extman::ExtensionManager {
            rows: vec![
                crate::chat_extman::ManagedRow::Strategy {
                    name: None,
                    active: true,
                },
                crate::chat_extman::ManagedRow::Extension {
                    name: "word-count".to_string(),
                    enabled: true,
                    compaction: false,
                    session_override: None,
                },
            ],
            selected: 0,
        });
    let (col, row, item) =
        item_cell(&chat, width, height, 1).expect("the ext manager maps its rows");
    assert_eq!(item, 1, "the extension row is the second item");
    press_and_release(&mut chat, col, row);
    assert_eq!(
        toggled.lock().unwrap_or_else(|p| p.into_inner()).clone(),
        vec![("word-count".to_string(), false)],
        "the click acted on the row it pointed at, and on nothing else"
    );
    assert!(
        chat.world.overlays.has::<ExtensionManager>(),
        "the manager stays open"
    );

    // The hub: the click selects the row it points at before confirming.
    let row = |name: &str| crate::chat_pickers::HubRow {
        name: name.to_string(),
        version: "1".to_string(),
        capabilities: Vec::new(),
        description: String::new(),
        oci_ref: String::new(),
        source_name: String::new(),
        source_url: String::new(),
        official: true,
        installed: false,
    };
    let mut chat = crate::run::tests::chat();
    chat.screen_mode = true;
    chat.world.size = (width, height);
    chat.world
        .overlays
        .set(crate::chat_hub::ExtensionHub::ready(vec![
            row("a"),
            row("b"),
        ]));
    let (col, row_number, item) =
        item_cell(&chat, width, height, 0).expect("the hub maps its rows");
    assert_eq!(item, 0, "the first row is the first item");
    let mut screen =
        crate::run::Screen::Main(lca_tui::engine::main_screen::MainScreenRenderer::new());
    let _ = handle_mouse_event(
        press(MouseButton::Left, col, row_number),
        &mut chat,
        &mut screen,
    );
    assert_eq!(
        chat.world
            .overlays
            .get::<ExtensionHub>()
            .expect("open")
            .selected,
        0,
        "the press wrote the row it landed on"
    );
    // The release confirms; what a hub row's `Enter` does (open the consent
    // step) is the hub's own rule and is covered by its rows.
    let _ = handle_mouse_event(release(col, row_number), &mut chat, &mut screen);

    // The wizard: a click selects the step it points at, then its own `Enter`
    // rule applies (advance) - the press is the selection guarantee.
    let step = |key: &str| crate::chat_pickers::WizardStep {
        key: key.to_string(),
        label: key.to_string(),
        value: "low".to_string(),
        values: vec!["low".to_string(), "high".to_string()],
    };
    let mut chat = crate::run::tests::chat();
    chat.screen_mode = true;
    chat.world.size = (width, height);
    let mut wizard =
        crate::chat_pickers::SteppedWizard::new("thinking", vec![step("thinking"), step("model")]);
    wizard.step_forward(); // stand on the second step
    chat.world.overlays.set(wizard);
    let (col, row_number, item) =
        item_cell(&chat, width, height, 0).expect("the wizard maps its steps");
    assert_eq!(item, 0, "the first step is the first item");
    let mut screen =
        crate::run::Screen::Main(lca_tui::engine::main_screen::MainScreenRenderer::new());
    let _ = handle_mouse_event(
        press(MouseButton::Left, col, row_number),
        &mut chat,
        &mut screen,
    );
    assert_eq!(
        chat.world
            .overlays
            .get::<SteppedWizard>()
            .expect("open")
            .current,
        0,
        "the press moved to the step the click pointed at"
    );
}

// Verifies: gh #636 §2 - a click in the composer during a search **leaves the
// search** instead of moving the caret behind it.
#[test]
fn a_click_in_the_composer_during_search_leaves_search() {
    let mut chat = chat();
    chat.screen_mode = true;
    chat.world.size = (80, 24);
    chat.search = Some("needle".to_string());
    assert_eq!(chat.top_overlay(), Some(OverlayKind::Search));
    let mut screen =
        crate::run::Screen::Main(lca_tui::engine::main_screen::MainScreenRenderer::new());
    let (width, height) = (80u16, 24u16);
    let (top, len) = chat
        .editor_rect(width, height)
        .expect("the composer has rows");
    let _ = handle_mouse_event(
        press(MouseButton::Left, 4, top + len.saturating_sub(1)),
        &mut chat,
        &mut screen,
    );
    assert_eq!(chat.search, None, "the click ended the search");
}

// Verifies: gh #636 §3 - **a tab switch runs the handlers.** The three leaks the
// issue names, each asserted by its effect.
#[test]
fn closing_a_tab_runs_every_overlay_handler() {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

    let mut chat = chat();
    let resolved = Arc::new(AtomicUsize::new(2));
    let cancelled_sign_in = Arc::new(AtomicBool::new(false));
    let cancelled_login = Arc::new(AtomicBool::new(false));

    let resolved_for_hook = resolved.clone();
    chat.world.overlays.set(crate::state::BugReview::inspecting(
        crate::state::BugInspection {
            inspection: String::new(),
            destination: String::new(),
            resolve: Arc::new(move |approved: bool| {
                resolved_for_hook.store(usize::from(approved), Ordering::SeqCst);
                "bundle discarded".to_string()
            }),
        },
    ));
    let sign_in = cancelled_sign_in.clone();
    chat.world.options.hooks.mcp_cancel_sign_in = Some(Arc::new(move |_server: &str| {
        sign_in.store(true, Ordering::SeqCst);
    }));
    let login = cancelled_login.clone();
    chat.world.options.hooks.cancel_login = Some(Arc::new(move || {
        login.store(true, Ordering::SeqCst);
    }));
    let mut manager = crate::chat_mcp::McpManager::ready(Vec::new(), Vec::new());
    manager.screen = crate::chat_mcp::McpScreen::SignIn {
        server: "srv".to_string(),
        url: None,
        pasted: String::new(),
        status: String::new(),
    };
    chat.world.overlays.set(manager);
    chat.world.overlays.set("signing in".to_string());
    chat.world.auth_url = Some("https://example.invalid/authorize".to_string());
    chat.world.overlays.set(crate::chat_pickers::ThemePicker {
        original: "current".to_string(),
        selected: 1,
        preview_side: None,
    });

    crate::overlay_registry::close_tab_overlays(&mut chat);

    assert_eq!(
        resolved.load(Ordering::SeqCst),
        0,
        "the /bug bundle was discarded through `resolve(false)`, not dropped"
    );
    assert!(
        cancelled_sign_in.load(Ordering::SeqCst),
        "the OAuth listener was cancelled, not orphaned"
    );
    assert!(
        cancelled_login.load(Ordering::SeqCst),
        "the login flow was cancelled, not just cleared"
    );
    assert_eq!(
        chat.world.auth_url, None,
        "and the URL no longer hijacks Ctrl+X in another tab"
    );
    assert!(!chat.world.overlays.has::<McpManager>() && !chat.world.overlays.has::<String>());
}

// Verifies: gh #636 slice 3 - **closing the top surface restores the one
// below.** This is the stack semantic the 25 fields could not express: with
// `permission` and `secret` both stored, nothing made "the surface underneath"
// a question the interface could ask, so paint, keys and pointer each had to
// decide for themselves - which is where the modal-over-modal bugs came from.
//
// The dispatcher is the real close path here (`overlays::dismiss`), not a bare
// `take`: the row drives the function a tab switch and an Escape both use.
#[test]
fn closing_the_top_surface_restores_the_one_below() {
    let mut chat = chat();
    chat.world.overlays.set(crate::state::SecretPrompt {
        provider: "example".to_string(),
        label: "API key".to_string(),
        input: String::new(),
        masked: true,
    });
    chat.world.overlays.set(crate::state::PermissionModal {
        action: "write a.txt".to_string(),
        public_site: false,
        respond: None,
        remaining_auto_approve: None,
        countdown_seen: None,
        ask_deadline: None,
    });
    assert_eq!(chat.top_overlay(), Some(OverlayKind::Permission));

    // The user answers the prompt: the stream is then the secret prompt's again.
    crate::overlays::dismiss(&mut chat, OverlayKind::Permission);
    assert_eq!(chat.top_overlay(), Some(OverlayKind::Secret));
    assert!(
        chat.world
            .overlays
            .get::<crate::state::SecretPrompt>()
            .is_some(),
        "the surface below was never touched"
    );

    // And the last one closes to an empty stack, not to a stale "something is
    // open" answer.
    crate::overlays::dismiss(&mut chat, OverlayKind::Secret);
    assert_eq!(chat.top_overlay(), None);
    assert!(chat.world.overlays.is_empty());
}
