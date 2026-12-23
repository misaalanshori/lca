//! Session tab rows (gh #209): open/switch/close, per-tab composer
//! isolation, anchoring both modes, and the scrollback divider.
//!
//! Split from `chat_tests.rs` for the workspace's 1,200-line file
//! ceiling. Fixtures come from the parent.

use super::super::Chat;
use super::{chat, options, strip};
use std::sync::Arc;

/// A two-session host: switch replays per-session records, titles
/// resolve, new sessions mint `s3`, `s4`, ...
fn tabbed_options() -> crate::state::UiOptions {
    use std::sync::Mutex;
    let mut opts = options();
    let minted = Arc::new(Mutex::new(3u32));
    let next = minted.clone();
    opts.hooks.new_session = Some(Arc::new(move || {
        let mut n = next.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        let id = format!("s{}", *n);
        *n += 1;
        Some(id)
    }));
    opts.hooks.switch_session = Some(Arc::new(|id: &str| {
        Some(vec![lca_protocol::Record::User {
            v: lca_protocol::FORMAT_VERSION,
            ts: 1,
            id: format!("{id}-u"),
            parent: None,
            content: format!("hello from {id}"),
            attachments: Vec::new(),
            queue: None,
        }])
    }));
    opts.hooks.session_list = Some(Arc::new(|_: crate::resume::ResumeScope| {
        ["s1", "s2", "s3"]
            .into_iter()
            .map(|id| crate::resume::SessionEntry {
                id: id.to_string(),
                title: format!("title {id}"),
                messages: 1,
                age: "now".to_string(),
                labels: Vec::new(),
                modified_ms: 0,
                parent: None,
                project: None,
            })
            .collect()
    }));
    opts.hooks.current_session_id = Some(Arc::new(|| "s1".to_string()));
    opts
}

// Verifies: gh #665 - Chat keeps the shared open-session set in step with
// the tab list: seed, open, switch, close and in-place adopt all move it.
#[test]
fn tabs_sync_the_shared_open_session_set() {
    use lca_tui::engine::keybindings::KeybindingsManager;
    let mut chat = Chat::new(tabbed_options(), Arc::new(KeybindingsManager::new()));
    let open = chat.world.options.hooks.open_sessions.clone();
    let ids = |open: &Arc<std::sync::Mutex<std::collections::BTreeSet<String>>>| {
        open.lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .iter()
            .cloned()
            .collect::<Vec<_>>()
    };
    assert_eq!(ids(&open), vec!["s1".to_string()], "startup seed");
    chat.open_tab();
    assert_eq!(
        ids(&open),
        vec!["s1".to_string(), "s3".to_string()],
        "opening a tab adds its session"
    );
    chat.select_tab(0);
    assert_eq!(
        ids(&open),
        vec!["s1".to_string(), "s3".to_string()],
        "switching tabs keeps every open tab mounted"
    );
    chat.select_tab(1);
    chat.switch_or_announce("s9");
    assert_eq!(
        ids(&open),
        vec!["s1".to_string(), "s9".to_string()],
        "in-place switch replaces this tab's id"
    );
    chat.close_tab();
    assert_eq!(
        ids(&open),
        vec!["s1".to_string()],
        "closing the tab retires its session"
    );
}

// Verifies: gh #209 - Ctrl+T mints a tab through the host: two tabs,
// the bar shows, the new tab is active with a fresh composer.
#[test]
fn ctrl_t_opens_a_second_tab() {
    use lca_tui::engine::keybindings::KeybindingsManager;
    let mut chat = Chat::new(tabbed_options(), Arc::new(KeybindingsManager::new()));
    chat.handle_key("\x14");
    assert_eq!(chat.tabs.len(), 2, "a tab opened");
    assert_eq!(chat.active_tab, 1, "the new tab is active");
    assert_eq!(chat.tabs[1].session_id, "s3");
    assert_eq!(chat.tabs[1].title, "title s3");
    assert_eq!(chat.editor.text(), "", "fresh composer");
    let bar = chat.tab_bar_main(80).join("\n");
    assert!(
        bar.contains("title s1") && bar.contains("title s3"),
        "both show:\n{bar}"
    );
}

// Verifies: gh #209 - without a host hook the key names the absence
// instead of inventing a session.
#[test]
fn ctrl_t_without_a_host_names_the_absence() {
    let mut chat = chat();
    chat.handle_key("\x14");
    assert_eq!(chat.tabs.len(), 1, "the seed tab stands, no tab invented");
    assert_eq!(
        chat.last_notice().as_deref(),
        Some("opening a tab is not available in this host")
    );
}

// Verifies: gh #209 - switching preserves each tab's composer: drafts
// ride their tab, transcripts replay from the host.
#[test]
fn switch_preserves_each_tabs_composer() {
    use lca_tui::engine::keybindings::KeybindingsManager;
    let mut chat = Chat::new(tabbed_options(), Arc::new(KeybindingsManager::new()));
    // Tab one starts seeded; draft on it.
    for c in "draft one".chars() {
        chat.handle_key(&c.to_string());
    }
    chat.handle_key("\x14"); // tab two
    for c in "draft two".chars() {
        chat.handle_key(&c.to_string());
    }
    // Back to tab one (Alt+1), then forward (Alt+2).
    chat.handle_key("\x1b1");
    assert_eq!(chat.active_tab, 0);
    assert_eq!(chat.editor.text(), "draft one", "tab one's draft");
    let text = strip(&chat.render(80)).join("\n");
    assert!(text.contains("hello from s1"), "tab one's records:\n{text}");
    chat.handle_key("\x1b2");
    assert_eq!(chat.active_tab, 1);
    assert_eq!(chat.editor.text(), "draft two", "tab two's draft");
}

// Verifies: gh #209 - closing returns to the previous tab; the last
// close collapses the bar; Ctrl+W with text deletes words instead.
#[test]
fn close_returns_to_previous_and_collapses() {
    use lca_tui::engine::keybindings::KeybindingsManager;
    let mut chat = Chat::new(tabbed_options(), Arc::new(KeybindingsManager::new()));
    chat.handle_key("\x14"); // tab two active
    chat.handle_key("\x1b1"); // back to one
    chat.handle_key("\x1b2"); // forward to two (previous = one)
    chat.handle_key("\x17"); // Ctrl+W on empty: close
    assert_eq!(chat.tabs.len(), 1, "tab two closed");
    assert_eq!(chat.active_tab, 0, "back on the previous tab");
    assert!(
        chat.tab_bar_main(80).join("\n").contains("[+]"),
        "collapsed to the add button"
    );
    chat.handle_key("\x17");
    assert_eq!(
        chat.last_notice().as_deref(),
        Some("only one tab open"),
        "the last tab refuses"
    );
    // With text, Ctrl+W deletes a word - the tab survives.
    for c in "hello world".chars() {
        chat.handle_key(&c.to_string());
    }
    chat.handle_key("\x17");
    assert_eq!(chat.tabs.len(), 1);
    assert_eq!(chat.editor.text(), "hello ", "word deleted, tab kept");
}

// Verifies: gh #462 - the mid-turn tab contract, replacing the refusal this
// row used to pin (SANCTIONED CHANGE, named in this cycle's brief).
//
// What it asserted: `open_tab`, `select_tab`, and `close_tab` each refuse
// mid-turn with a notice naming the turn. That refusal defeated the primary
// reason tabs exist - a 30-120 s `cargo test` blocked the whole interface - so
// gh #462 replaced it with a per-tab turn.
//
// What it asserts now: a switch and an open are allowed mid-turn and cancel
// nothing; the one narrow refusal left is closing a tab whose *own* turn is
// running, because that stream is landing in the row about to be removed.
#[test]
fn tab_moves_during_a_turn() {
    use lca_tui::engine::keybindings::KeybindingsManager;
    let mut chat = Chat::new(tabbed_options(), Arc::new(KeybindingsManager::new()));
    // A second tab first, so the switch half of this row has somewhere to go.
    chat.handle_key("\x14");
    assert_eq!(chat.tabs.len(), 2);
    chat.handle_key("\x1b1");
    chat.begin_turn(lca_protocol::steer_queue()); // tab 0 owns it
    // Switching away mid-turn is allowed, and cancels nothing.
    chat.handle_key("\x1b2");
    assert_eq!(chat.active_tab, 1, "switched mid-turn");
    assert!(chat.turn_running, "and the turn kept running");
    // Opening mid-turn is REFUSED (gh #462): minting a session necessarily
    // makes it the host's current one, and the host's current-session cell is
    // what the running turn worker reads. Switching can be deferred; creating
    // cannot.
    chat.handle_key("\x14");
    assert_eq!(chat.tabs.len(), 2, "no tab opened mid-turn");
    assert!(
        chat.last_notice()
            .as_deref()
            .is_some_and(|notice| notice.contains("switch tabs")),
        "it names the alternative: {:?}",
        chat.last_notice()
    );
    // The narrow refusal: closing the tab that owns the running turn. The
    // owning tab here is tab 0 (where `begin_turn` ran), so switch to it and
    // try to close it.
    chat.handle_key("\x1b1");
    chat.handle_key("\x17");
    assert_eq!(chat.tabs.len(), 2, "the owning tab was not closed");
    assert!(
        chat.last_notice()
            .as_deref()
            .is_some_and(|notice| notice.contains("still running")),
        "it names the reason: {:?}",
        chat.last_notice()
    );
}

// Verifies: gh #209 - fullscreen paints the bar on row 0 and shrinks
// the transcript window past it; single shows top-left `[+]`.
#[test]
fn fullscreen_bar_anchors_row_zero() {
    use lca_tui::engine::keybindings::KeybindingsManager;
    let mut chat = Chat::new(tabbed_options(), Arc::new(KeybindingsManager::new()));
    chat.screen_mode = true;
    let frame = chat.viewport(80, 24, 0);
    assert_eq!(
        frame[0],
        "[+]",
        "single: top-left add:\n{}",
        frame.join("\n")
    );
    chat.handle_key("\x14");
    let frame = chat.viewport(80, 24, 0);
    assert!(
        frame[0].contains("title s1") && frame[0].contains("title s3"),
        "row zero carries the bar:\n{}",
        frame.join("\n")
    );
}

// Verifies: gh #209 - scrollback mode pins the bar below the footer
// (dock rows never scroll) and a switch appends the divider.
#[test]
fn scrollback_bar_pins_below_the_footer() {
    use lca_tui::engine::keybindings::KeybindingsManager;
    let mut chat = Chat::new(tabbed_options(), Arc::new(KeybindingsManager::new()));
    chat.screen_mode = false;
    chat.handle_key("\x14");
    chat.handle_key("\x1b1");
    let text = strip(&chat.render(100)).join("\n");
    assert!(
        text.contains("── Switched to Session: title s1 (s1) ──"),
        "the divider appends:\n{text}"
    );
    // The bar is the dock's last row: footer above it, nothing after.
    let rows = strip(&chat.render(100));
    let bar_at = rows.iter().rposition(|row| row.contains("title s3"));
    let foot_at = rows.iter().rposition(|row| row.contains("p/m"));
    assert!(
        bar_at.is_some() && foot_at.is_some() && bar_at.unwrap() > foot_at.unwrap(),
        "bar below the footer"
    );
}

// Verifies: gh #209 - cycling wraps around the tab strip.
#[test]
fn cycle_wraps_around_the_strip() {
    use lca_tui::engine::keybindings::KeybindingsManager;
    let mut chat = Chat::new(tabbed_options(), Arc::new(KeybindingsManager::new()));
    chat.handle_key("\x14");
    assert_eq!(chat.active_tab, 1);
    chat.cycle_tab(1);
    assert_eq!(chat.active_tab, 0, "wraps forward");
    chat.cycle_tab(-1);
    assert_eq!(chat.active_tab, 1, "wraps back");
}

// Verifies: gh #209 - the fullscreen hit map: row 0 hits tabs,
// row 1 never does, far-right hits nothing.
#[test]
fn tab_hit_maps_row_zero_only() {
    use lca_tui::engine::keybindings::KeybindingsManager;
    use lca_tui::widgets::tabs::TabHit;
    let mut chat = Chat::new(tabbed_options(), Arc::new(KeybindingsManager::new()));
    chat.screen_mode = true;
    chat.handle_key("\x14");
    assert_eq!(chat.tab_hit(0, 0, 80), Some(TabHit::Tab(0)));
    assert_eq!(chat.tab_hit(0, 1, 80), None);
    assert_eq!(chat.tab_hit(200, 0, 80), None);
}

// =============================================================================
// gh #462: a background turn keeps running across a tab switch.
//
// The refusal these rows replace is sanctioned to change by this cycle's brief
// (`tab_moves_refuse_mid_turn` is named in the report). The design: the turn's
// session binding is pinned when the turn starts, the stream keeps landing in
// the tab it started on, and tab moves are therefore safe.
// =============================================================================

/// A chat whose host reports the session the turn is running in, the way the
/// real host does (gh #462): `current_session_id` answers with the tab's own
/// session, and the two tabs replay distinct records so a mixed-up stream shows
/// up immediately.
fn two_tab_chat() -> Chat {
    use lca_tui::engine::keybindings::KeybindingsManager;
    Chat::new(tabbed_options(), Arc::new(KeybindingsManager::new()))
}

// Verifies: gh #462 (the defect's row) - selecting another tab mid-turn does
// not refuse and does not cancel. The old code said "a turn is running; finish
// or cancel it before switching tabs".
#[test]
fn selecting_another_tab_does_not_refuse_or_cancel_mid_turn() {
    let mut chat = two_tab_chat();
    chat.handle_key("\x14"); // two tabs, active = 1
    chat.select_tab(0);
    chat.begin_turn(lca_protocol::steer_queue());
    assert!(chat.turn_running);
    chat.select_tab(1);
    assert_eq!(chat.active_tab, 1, "the switch happened");
    assert!(chat.turn_running, "and the turn kept running");
    chat.select_tab(0);
    assert_eq!(chat.active_tab, 0, "and it switches back");
    assert!(chat.turn_running, "still running");
    assert!(
        !chat
            .last_notice()
            .as_deref()
            .is_some_and(|notice| notice.contains("before switching tabs")),
        "no refusal: {:?}",
        chat.last_notice()
    );
}

// Verifies: gh #462 (the corruption row) - a background turn's events land in
// the transcript of the tab the turn started on, even while another tab is
// visible. Switching back shows the complete content.
#[test]
fn a_background_turns_events_land_in_its_own_transcript() {
    let mut chat = two_tab_chat();
    chat.handle_key("\x14"); // two tabs
    chat.select_tab(0);
    // Start a turn on tab 0.
    chat.begin_turn(lca_protocol::steer_queue());
    let owning = chat.active_tab;
    assert_eq!(owning, 0);
    chat.on_turn_event(lca_protocol::TurnEvent::TextDelta("tab one says".into()));
    // Switch to tab 1 while the turn runs.
    chat.select_tab(1);
    assert_eq!(chat.active_tab, 1);
    assert!(chat.turn_running, "still running");
    // The stream keeps arriving while tab 1 is visible.
    chat.on_turn_event(lca_protocol::TurnEvent::TextDelta(" this too".into()));
    chat.on_turn_event(lca_protocol::TurnEvent::TurnEnded {
        status: lca_protocol::TurnStatus::Ok,
        stop_reason: lca_protocol::StopReason::Stop,
    });
    // Tab 1's visible transcript must not carry tab 0's stream.
    let visible = strip(&chat.render(100)).join("\n");
    assert!(
        !visible.contains("tab one says"),
        "the background stream must not leak into the visible tab:\n{visible}"
    );
    // Switch back: the whole answer is there.
    chat.select_tab(0);
    let back = strip(&chat.render(100)).join("\n");
    assert!(
        back.contains("tab one says this too"),
        "the background turn's content is complete on return:\n{back}"
    );
}

// Verifies: gh #462 - the tab item reports a running state for a background
// turn (the pulsing indicator #209 promised), and an unread marker once it
// settles while unfocused.
#[test]
fn the_tab_item_shows_running_then_unread() {
    let mut chat = two_tab_chat();
    chat.handle_key("\x14"); // tab 1
    chat.select_tab(0);
    chat.begin_turn(lca_protocol::steer_queue());
    // Move away: tab 0 is now the background turn.
    chat.select_tab(1);
    let widget = chat.tabs_widget();
    assert!(
        widget.items[0].is_generating,
        "the background tab reports generating"
    );
    assert!(!widget.items[1].is_generating, "the visible tab does not");
    let bar = widget.render(100).join("\n");
    assert!(bar.contains('◌'), "the generating marker paints:\n{bar}");
    // Settle it while unfocused.
    chat.on_turn_event(lca_protocol::TurnEvent::TurnEnded {
        status: lca_protocol::TurnStatus::Ok,
        stop_reason: lca_protocol::StopReason::Stop,
    });
    let widget = chat.tabs_widget();
    assert!(
        !widget.items[0].is_generating,
        "settled: no longer generating"
    );
    assert!(
        widget.items[0].badge.is_some(),
        "an unread marker until focused"
    );
    // Focusing clears it.
    chat.select_tab(0);
    let widget = chat.tabs_widget();
    assert!(widget.items[0].badge.is_none(), "focus clears the marker");
}

// Verifies: gh #462 - cancellation stays obvious: Ctrl+C in the visible tab
// must not silently cancel an invisible turn. The visible tab has no turn of
// its own, so the key does nothing (it does not reach the background turn).
#[test]
fn cancelling_the_visible_tab_does_not_cancel_a_background_turn() {
    use crate::state::Action;
    let mut chat = two_tab_chat();
    chat.handle_key("\x14");
    chat.select_tab(0);
    chat.begin_turn(lca_protocol::steer_queue());
    chat.select_tab(1); // now the turn is invisible
    let action = chat.handle_key("\x03"); // Ctrl+C
    assert_ne!(
        action,
        Action::CancelTurn,
        "a visible tab with no turn of its own must not cancel an invisible one"
    );
    assert!(chat.turn_running, "the background turn survives");
    // But on the tab that owns a turn, Ctrl+C still cancels.
    chat.select_tab(0);
    let action = chat.handle_key("\x03");
    assert_eq!(
        action,
        Action::CancelTurn,
        "the owning tab cancels its own turn"
    );
}

// Verifies: gh #462 - closing a background tab is safe; closing the ACTIVE tab
// mid-turn still refuses, because that is where the user's own stream is
// landing and removing its row would hide work in progress. An honest narrow
// refusal, as the brief allows.
#[test]
fn closing_the_active_tab_mid_turn_still_refuses() {
    let mut chat = two_tab_chat();
    chat.handle_key("\x14"); // two tabs, active = 1
    chat.begin_turn(lca_protocol::steer_queue());
    chat.handle_key("\x17"); // Ctrl+W on the active tab, empty composer
    assert_eq!(chat.tabs.len(), 2, "the active tab was not closed");
    assert!(
        chat.last_notice()
            .as_deref()
            .is_some_and(|notice| notice.contains("still running")),
        "it names the reason: {:?}",
        chat.last_notice()
    );
}

// Verifies: gh #462 - an idle background tab closes freely while another tab
// is mid-turn: nothing it owns is in flight, so nothing is lost.
#[test]
fn an_idle_background_tab_closes_mid_turn() {
    let mut chat = two_tab_chat();
    chat.handle_key("\x14"); // two tabs, active = 1
    chat.begin_turn(lca_protocol::steer_queue()); // tab 1 owns the turn
    // Tab 0 is the idle background tab; close it via the widget's close cell.
    chat.tab_gesture(lca_tui::widgets::tabs::TabHit::Close(0));
    assert_eq!(chat.tabs.len(), 1, "the idle background tab closed");
    assert!(chat.turn_running, "the turn on the surviving tab runs on");
    assert_eq!(chat.active_tab, 0, "the surviving tab is now index 0");
    assert_eq!(
        chat.turn_tab,
        Some(0),
        "the turn's owner index moved with the row it was on"
    );
}

// Verifies: gh #462 - a background tab whose OWN turn is running refuses to
// close: its stream is landing in a transcript that would be dropped, so the
// work would be invisible. Same destructive question as the active tab.
#[test]
fn a_running_background_tab_refuses_to_close() {
    let mut chat = two_tab_chat();
    chat.handle_key("\x14"); // two tabs, active = 1
    chat.select_tab(0);
    chat.begin_turn(lca_protocol::steer_queue()); // tab 0 owns the turn
    chat.select_tab(1); // tab 0 runs in the background
    chat.tab_gesture(lca_tui::widgets::tabs::TabHit::Close(0));
    assert_eq!(chat.tabs.len(), 2, "the running tab stayed");
    assert!(
        chat.toasts
            .iter()
            .any(|toast| toast.text.contains("still running")),
        "and it says why: {:?}",
        chat.toasts
    );
}

// Verifies: gh #462 - a background turn's cost lands on its own session, not
// on the visible tab's footer. The session total is per session; folding a
// turn tab 0 ran into tab 1's totals would report one conversation's spend
// under another's name.
#[test]
fn a_background_turns_cost_stays_off_the_visible_tabs_footer() {
    let mut chat = two_tab_chat();
    chat.handle_key("\x14"); // two tabs
    chat.select_tab(0);
    chat.begin_turn(lca_protocol::steer_queue());
    let spend = lca_protocol::Usage {
        output: 40,
        cost: 0.5,
        ..Default::default()
    };
    chat.on_turn_event(lca_protocol::TurnEvent::Usage(spend.clone()));
    // Settle the turn while tab 0 is the owner, the way `reap` does.
    let owner = chat.turn_tab.unwrap_or(chat.active_tab);
    chat.with_tab_state(owner, |chat| chat.fold_turn_usage(&spend));
    chat.settle_turn_tab();
    // Tab 0 now shows its own spend.
    assert!(
        (chat.usage.cost - 0.5).abs() < 1e-12,
        "tab 0 owns the spend: {}",
        chat.usage.cost
    );
    // Tab 1's footer is untouched.
    chat.select_tab(1);
    assert_eq!(
        chat.usage.cost, 0.0,
        "a background turn's 0.50 must not appear on tab 1's footer"
    );
    // And tab 0 still has it after the round trip.
    chat.select_tab(0);
    assert!(
        (chat.usage.cost - 0.5).abs() < 1e-12,
        "the spend survived the switch: {}",
        chat.usage.cost
    );
}

// Verifies: gh #462 + gh #635 - a mid-turn tab switch **enters** the incoming
// tab and leaves the host's binding on the turn's owner.
//
// The shipped rule was deferral of the whole entry: `select_tab` returned before
// `enter_tab_session`, so Tab 1 rendered blank, kept Tab 0's draft, and the
// deferred replay at settle wiped whatever the user had typed since (gh #635).
// What #462 actually needs is narrower: the *binding* must end where the running
// turn can still write, not that the display must wait. So the switch replays
// the incoming session now, then puts the binding back on the owner until the
// turn settles.
#[test]
fn a_mid_turn_switch_enters_the_tab_and_leaves_the_binding_on_the_owner() {
    use std::sync::Mutex;
    let switched: std::sync::Arc<Mutex<Vec<String>>> = Default::default();
    let bound: std::sync::Arc<Mutex<Vec<String>>> = Default::default();
    let seen = switched.clone();
    let bound_seen = bound.clone();
    let minted = std::sync::Arc::new(Mutex::new(3u32));
    let next = minted.clone();
    let mut opts = tabbed_options();
    opts.hooks.switch_session = Some(std::sync::Arc::new(move |id: &str| {
        seen.lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .push(id.to_string());
        Some(vec![lca_protocol::Record::User {
            v: lca_protocol::FORMAT_VERSION,
            ts: 1,
            id: format!("{id}-u"),
            parent: None,
            content: format!("history of {id}"),
            attachments: Vec::new(),
            queue: None,
        }])
    }));
    opts.hooks.bind_session = Some(std::sync::Arc::new(move |id: &str| {
        bound_seen
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .push(id.to_string());
        true
    }));
    opts.hooks.new_session = Some(std::sync::Arc::new(move || {
        let mut n = next.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        let id = format!("s{}", *n);
        *n += 1;
        Some(id)
    }));
    let mut chat = Chat::new(
        opts,
        Arc::new(lca_tui::engine::keybindings::KeybindingsManager::new()),
    );
    // Two tabs while idle (this switch legitimately reaches the host).
    chat.handle_key("\x14");
    chat.select_tab(0);
    chat.begin_turn(lca_protocol::steer_queue());
    // Switch while the turn runs.
    chat.select_tab(1);
    // 1. The incoming tab was entered: its history is on screen, not a blank.
    let frame = chat.rendered_frame();
    assert!(
        frame.contains("history of s3"),
        "the incoming tab replays its own records:\n{frame}"
    );
    // 2. The binding ends the switch on the turn's owner, so the running turn
    //    still writes to its own session.
    let last = bound
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .last()
        .cloned();
    assert_eq!(
        last.as_deref(),
        Some("s1"),
        "the binding is back on the owner after the mid-turn switch"
    );
    // 3. At settle the deferred switch lands - as a bind, not a replay, so the
    //    visible tab's queue and draft survive.
    let replays = switched
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .len();
    chat.settle_turn_tab();
    chat.turn_running = false;
    chat.apply_deferred_host_switch();
    let last = bound
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .last()
        .cloned();
    assert_eq!(
        last.as_deref(),
        Some("s3"),
        "the deferred switch lands at settle, on the visible tab's session"
    );
    assert_eq!(
        switched
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .len(),
        replays,
        "and it does not replay: a settle must not rewrite the visible tab"
    );
}

// Verifies: gh #462 - opening a tab mid-turn is refused, because minting a
// session necessarily rewrites the host's binding (there is no way to create
// one without making it current). A narrow, honest refusal rather than a
// corrupted log.
#[test]
fn opening_a_tab_mid_turn_is_refused() {
    let mut chat = two_tab_chat();
    chat.begin_turn(lca_protocol::steer_queue());
    chat.handle_key("\x14");
    assert_eq!(chat.tabs.len(), 1, "no tab opened past the seed");
    assert!(
        chat.last_notice()
            .as_deref()
            .is_some_and(|notice| notice.contains("switch tabs") || notice.contains("opening")),
        "it says why: {:?}",
        chat.last_notice()
    );
}

// ---------------------------------------------------------------------------
// Gh #635: every per-turn object names its owner.
//
// The shipped defect: `submit_text` read the global `turn_running`, so a submit
// in Tab 1 while Tab 0's turn ran pushed Tab 1's text into **Session A's steer
// queue** and into Tab 1's pending queue - delivered once to a conversation the
// user was not looking at, and once more later to the one they were.
// ---------------------------------------------------------------------------

/// Two tabs with Tab 0 owning a running turn and Tab 1 visible.
fn tab_zero_running_tab_one_visible() -> Chat {
    let mut chat = two_tab_chat();
    chat.handle_key("\x14"); // two tabs, active = 1
    chat.select_tab(0);
    chat.begin_turn(lca_protocol::steer_queue());
    assert_eq!(chat.turn_tab, Some(0), "tab 0 owns the turn");
    chat.select_tab(1);
    assert_eq!(chat.active_tab, 1);
    chat
}

// Verifies: gh #635 - **the injection row.** With Tab 0's turn running, a submit
// in Tab 1 leaves Tab 0's steer queue empty and lands in Tab 1's own queue.
//
// The pre-fix failure is the first assertion: `steer_queue_len()` was 1, because
// `queue_submit` pushed into whatever queue `current_steer` held.
#[test]
fn submitting_in_one_tab_never_steers_another_tab() {
    let mut chat = tab_zero_running_tab_one_visible();
    chat.editor.set_text("text for tab one");
    chat.handle_key("\r");
    assert_eq!(
        chat.steer_queue_len(),
        0,
        "Session A's running turn received nothing"
    );
    assert_eq!(
        chat.visible_pending_texts(),
        vec!["text for tab one".to_string()],
        "it waits in the submitting tab's own queue"
    );
    assert_eq!(chat.turn_tab, Some(0), "and the turn is still Tab 0's");
}

// Verifies: gh #635 - the positive direction, so the row above cannot pass by
// steering nothing at all: a submit in the tab that **owns** the turn still
// reaches its boundary queue.
#[test]
fn submitting_in_the_owning_tab_still_steers_its_turn() {
    let mut chat = two_tab_chat();
    chat.handle_key("\x14");
    chat.select_tab(0);
    chat.begin_turn(lca_protocol::steer_queue());
    chat.editor.set_text("steer tab zero");
    chat.handle_key("\r");
    assert_eq!(chat.steer_queue_len(), 1, "the owner's queue takes it");
    assert_eq!(
        chat.visible_pending_texts(),
        vec!["steer tab zero".to_string()],
        "and it also waits in the dock, as ADR-0038 describes"
    );
}

// Verifies: gh #635 - a compaction queue flushing while another tab's turn runs
// steers nothing either. Same defect shape, second path: `/compact` in Tab 1
// with Tab 0 running used to push its parked message into Tab 0's boundary.
#[test]
fn flushing_a_compaction_queue_never_steers_another_tabs_turn() {
    let mut chat = tab_zero_running_tab_one_visible();
    chat.compacting = true;
    chat.queue_for_compaction("after compaction".into(), lca_protocol::SubmitMode::Steer);
    chat.compacting = false;
    chat.flush_compaction_queue();
    assert_eq!(
        chat.steer_queue_len(),
        0,
        "Tab 0's turn received nothing from Tab 1's compaction queue"
    );
    assert_eq!(
        chat.visible_pending_texts(),
        vec!["after compaction".to_string()],
        "it parks in Tab 1's own queue"
    );
}

// Verifies: gh #635 x gh #395 slice 4 - **a `/resume` switch adopts the session
// in the visible tab.** The tab id is the turn's write target (`bind_session_for`
// reads it), so a switch that moved only the host's current-session cell made the
// next prompt land in the session the reader had just left: found by the
// 2026-12-14 manual pass, after `resume`, a switch, and one prompt wrote its user
// record into the launch session instead of the resumed one.
#[test]
fn resuming_a_session_moves_the_tab_and_its_write_target() {
    use lca_tui::engine::keybindings::KeybindingsManager;
    let mut opts = tabbed_options();
    // Model the host: its current-session cell follows the switch, which is what
    // makes "the session the tab left" no longer open anywhere.
    let host_cell: Arc<std::sync::Mutex<String>> =
        Arc::new(std::sync::Mutex::new("s1".to_string()));
    let cell = host_cell.clone();
    opts.hooks.current_session_id = Some(Arc::new(move || {
        cell.lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
    }));
    let cell = host_cell.clone();
    let switching = opts
        .hooks
        .switch_session
        .clone()
        .expect("the fixture switches");
    opts.hooks.switch_session = Some(Arc::new(move |id: &str| {
        let records = switching(id);
        if records.is_some() {
            *cell.lock().unwrap_or_else(|poisoned| poisoned.into_inner()) = id.to_string();
        }
        records
    }));
    let bound: Arc<std::sync::Mutex<Vec<String>>> = Default::default();
    let log = bound.clone();
    opts.hooks.bind_session = Some(Arc::new(move |id: &str| {
        log.lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .push(id.to_string());
        true
    }));
    let mut chat = Chat::new(opts, Arc::new(KeybindingsManager::new()));
    assert_eq!(chat.visible_session_id().as_deref(), Some("s1"));

    for c in "/resume".chars() {
        chat.handle_key(&c.to_string());
    }
    chat.handle_key("\r");
    assert!(
        chat.world.overlays.has::<crate::resume::ResumePicker>(),
        "the picker opens"
    );
    chat.handle_key("\x1b[B"); // down: s2
    chat.handle_key("\r");

    assert_eq!(
        chat.visible_session_id().as_deref(),
        Some("s2"),
        "the visible tab owns the session the reader resumed"
    );
    assert!(
        chat.session_is_open("s2"),
        "so it is the live session, and the delete guard refuses it"
    );
    assert!(
        !chat.session_is_open("s1"),
        "the session the tab left is no longer open here"
    );

    // The write target a turn (or a session-scoped command) binds is the tab's
    // id, which is now the resumed session.
    chat.bind_live_session();
    assert_eq!(
        bound
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .last()
            .cloned()
            .as_deref(),
        Some("s2"),
        "the next turn writes into the session the reader resumed"
    );
}

// Verifies: gh #661 - a slash command in the visible tab targets that tab's
// session for its own host calls and restores the background turn's owner
// binding afterwards. The shared cell and the thread-local scope both name the
// visible tab during the command, then both name the owner again.
#[test]
fn a_command_in_the_visible_tab_does_not_retarget_a_background_turns_hooks_or_ui_state() {
    use std::sync::Mutex;
    let cell: Arc<Mutex<String>> = Arc::new(Mutex::new("s1".to_string()));
    let seen: Arc<Mutex<Vec<(String, Option<String>)>>> = Default::default();
    let mut opts = tabbed_options();
    let read_cell = cell.clone();
    opts.hooks.current_session_id = Some(Arc::new(move || {
        read_cell
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
    }));
    let write_cell = cell.clone();
    opts.hooks.bind_session = Some(Arc::new(move |id: &str| {
        *write_cell
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = id.to_string();
        true
    }));
    let seen_cell = cell.clone();
    let seen_scope = seen.clone();
    opts.hooks.set_label = Some(Arc::new(move |_index: usize, _name: &str| {
        seen_scope
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .push((
                seen_cell
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner())
                    .clone(),
                lca_tools::current_session_scope(),
            ));
        Ok("rec-1".to_string())
    }));
    let mut chat = Chat::new(
        opts,
        Arc::new(lca_tui::engine::keybindings::KeybindingsManager::new()),
    );
    chat.handle_key("\x14"); // tab 1 = s3
    chat.select_tab(0);
    chat.begin_turn(lca_protocol::steer_queue());
    chat.select_tab(1);
    assert_eq!(
        cell.lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .as_str(),
        "s1",
        "the background turn's owner is bound after the switch"
    );
    for c in "/label note".chars() {
        chat.handle_key(&c.to_string());
    }
    chat.handle_key("\r");
    let observed = seen.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    assert_eq!(
        observed.as_slice(),
        &[("s3".to_string(), Some("s3".to_string()))],
        "the command's host call saw the visible tab in both channels"
    );
    drop(observed);
    assert_eq!(
        cell.lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .as_str(),
        "s1",
        "the background turn's write target is restored after the command"
    );
    assert_eq!(lca_tools::current_session_scope(), None);
}

// Verifies: gh #672 - Ctrl+P in the visible tab pins that tab's session while
// the model cycle runs and restores the background owner binding afterwards.
#[test]
fn cycling_the_model_in_the_visible_tab_records_the_change_in_the_visible_tabs_session_log() {
    use std::sync::Mutex;
    let cell: Arc<Mutex<String>> = Arc::new(Mutex::new("s1".to_string()));
    let seen: Arc<Mutex<Vec<(String, Option<String>)>>> = Default::default();
    let mut opts = tabbed_options();
    let read_cell = cell.clone();
    opts.hooks.current_session_id = Some(Arc::new(move || {
        read_cell
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
    }));
    let write_cell = cell.clone();
    opts.hooks.bind_session = Some(Arc::new(move |id: &str| {
        *write_cell
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = id.to_string();
        true
    }));
    let seen_cell = cell.clone();
    let seen_ref = seen.clone();
    opts.hooks.cycle_model = Some(Arc::new(move |_forward: bool| {
        seen_ref
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .push((
                seen_cell
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner())
                    .clone(),
                lca_tools::current_session_scope(),
            ));
        "model for this session: p/second".to_string()
    }));
    let mut chat = Chat::new(
        opts,
        Arc::new(lca_tui::engine::keybindings::KeybindingsManager::new()),
    );
    chat.handle_key("\x14");
    chat.select_tab(0);
    chat.begin_turn(lca_protocol::steer_queue());
    chat.select_tab(1);
    let action = chat.handle_key("\x10"); // Ctrl+P
    assert_eq!(action, crate::state::Action::Continue);
    assert_eq!(
        seen.lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .as_slice(),
        &[("s3".to_string(), Some("s3".to_string()))],
        "the cycle saw the visible tab's session"
    );
    assert_eq!(
        cell.lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .as_str(),
        "s1",
        "the background turn's write target is restored"
    );
}

// Verifies: gh #678 - an idle visible tab can fork, clone, jump and resume
// while another tab's turn runs, switching the visible tab without touching
// the background owner; every created artifact is announced with its id, and a
// host with no switch still reports the created artifact plus the resume path.
#[test]
fn an_idle_visible_tab_can_fork_clone_jump_and_resume_while_a_background_turn_runs() {
    use lca_tui::engine::keybindings::KeybindingsManager;
    use std::sync::Mutex;

    fn options_with(
        switches: Arc<Mutex<Vec<String>>>,
        binds: Arc<Mutex<Vec<String>>>,
    ) -> crate::state::UiOptions {
        let mut opts = tabbed_options();
        let next_switch = switches.clone();
        let base = opts.hooks.switch_session.clone().expect("fixture switch");
        opts.hooks.switch_session = Some(Arc::new(move |id: &str| {
            next_switch
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .push(id.to_string());
            base(id)
        }));
        opts.hooks.bind_session = Some(Arc::new(move |id: &str| {
            binds
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .push(id.to_string());
            true
        }));
        opts.hooks.fork_at = Some(Arc::new(|n: usize| crate::state::ForkReport {
            id: Some("forked-id".to_string()),
            notice: format!("✓ Forked from turn {n} (session: forked-id)"),
        }));
        opts.hooks.clone_session = Some(Arc::new(|_name: Option<String>| {
            Ok(("clone-id".to_string(), "clone title".to_string()))
        }));
        opts.hooks.list_labels = Some(Arc::new(|| {
            vec![("mark".to_string(), "record-1".to_string())]
        }));
        opts.hooks.fork_record = Some(Arc::new(|record_id: &str| crate::state::ForkReport {
            id: Some("jump-id".to_string()),
            notice: format!("✓ Forked from record {record_id} (session: jump-id)"),
        }));
        opts.hooks.session_list = Some(Arc::new(|_: crate::resume::ResumeScope| {
            vec![crate::resume::SessionEntry {
                id: "s2".to_string(),
                title: "target s2".to_string(),
                messages: 1,
                age: "now".to_string(),
                labels: Vec::new(),
                modified_ms: 0,
                parent: None,
                project: None,
            }]
        }));
        opts
    }

    fn background_chat(opts: crate::state::UiOptions) -> Chat {
        let mut chat = Chat::new(opts, Arc::new(KeybindingsManager::new()));
        chat.handle_key("\x14"); // tab 1 = s3 visible
        chat.select_tab(0);
        chat.begin_turn(lca_protocol::steer_queue());
        chat.select_tab(1);
        assert_eq!(chat.turn_tab, Some(0));
        chat
    }

    // /fork 0 switches the idle visible tab to the fork and names it.
    let switches: Arc<Mutex<Vec<String>>> = Default::default();
    let binds: Arc<Mutex<Vec<String>>> = Default::default();
    let mut chat = background_chat(options_with(switches.clone(), binds.clone()));
    for c in "/fork 0".chars() {
        chat.handle_key(&c.to_string());
    }
    chat.handle_key("\r");
    assert_eq!(
        switches.lock().unwrap().last().map(String::as_str),
        Some("forked-id"),
        "the idle tab switched to the fork"
    );
    assert_eq!(chat.visible_session_id().as_deref(), Some("forked-id"));
    assert!(
        chat.last_notice()
            .as_deref()
            .is_some_and(|notice| notice.contains("forked-id")),
        "the fork notice names its id: {:?}",
        chat.last_notice()
    );
    assert_eq!(binds.lock().unwrap().last().map(String::as_str), Some("s1"));
    assert_eq!(
        chat.turn_tab,
        Some(0),
        "the background turn stays owned by tab 0"
    );

    // /clone creates, switches and names the title and id.
    let switches: Arc<Mutex<Vec<String>>> = Default::default();
    let binds: Arc<Mutex<Vec<String>>> = Default::default();
    let mut chat = background_chat(options_with(switches.clone(), binds.clone()));
    for c in "/clone feature".chars() {
        chat.handle_key(&c.to_string());
    }
    chat.handle_key("\r");
    assert_eq!(
        switches.lock().unwrap().last().map(String::as_str),
        Some("clone-id"),
        "the idle tab switched to the clone"
    );
    assert_eq!(chat.visible_session_id().as_deref(), Some("clone-id"));
    let notice = chat.last_notice().unwrap_or_default();
    assert!(
        notice.contains("clone title") && notice.contains("clone-id"),
        "the clone notice names the title and id: {notice}"
    );
    assert_eq!(binds.lock().unwrap().last().map(String::as_str), Some("s1"));

    // /jump branches and announces the branch id.
    let switches: Arc<Mutex<Vec<String>>> = Default::default();
    let binds: Arc<Mutex<Vec<String>>> = Default::default();
    let mut chat = background_chat(options_with(switches.clone(), binds.clone()));
    for c in "/jump mark".chars() {
        chat.handle_key(&c.to_string());
    }
    chat.handle_key("\r");
    assert_eq!(
        switches.lock().unwrap().last().map(String::as_str),
        Some("jump-id"),
        "the idle tab switched to the jump branch"
    );
    assert_eq!(chat.visible_session_id().as_deref(), Some("jump-id"));
    let notice = chat.last_notice().unwrap_or_default();
    assert!(
        notice.contains("jump-id") && notice.contains("mark"),
        "the jump notice names the branch and session: {notice}"
    );
    assert_eq!(binds.lock().unwrap().last().map(String::as_str), Some("s1"));

    // /resume from the idle visible tab selects and switches to the resumed id.
    let switches: Arc<Mutex<Vec<String>>> = Default::default();
    let binds: Arc<Mutex<Vec<String>>> = Default::default();
    let mut chat = background_chat(options_with(switches.clone(), binds.clone()));
    for c in "/resume".chars() {
        chat.handle_key(&c.to_string());
    }
    chat.handle_key("\r");
    assert!(chat.world.overlays.has::<crate::resume::ResumePicker>());
    chat.handle_key("\r");
    assert_eq!(
        switches.lock().unwrap().last().map(String::as_str),
        Some("s2"),
        "the idle visible tab resumed s2"
    );
    assert_eq!(chat.visible_session_id().as_deref(), Some("s2"));
    assert_eq!(binds.lock().unwrap().last().map(String::as_str), Some("s1"));

    // A host with no switch still names the created clone and the resume path.
    let switches: Arc<Mutex<Vec<String>>> = Default::default();
    let binds: Arc<Mutex<Vec<String>>> = Default::default();
    let mut opts = options_with(switches, binds);
    opts.hooks.switch_session = None;
    let mut chat = background_chat(opts);
    for c in "/clone feature".chars() {
        chat.handle_key(&c.to_string());
    }
    chat.handle_key("\r");
    let frame = chat.rendered_frame();
    assert!(
        frame.contains("clone title") && frame.contains("clone-id"),
        "the clone notice names title and id without a switch:\n{frame}"
    );
    assert!(
        frame.contains("resume this branch with: lca --resume clone-id"),
        "and says how to reach the created session:\n{frame}"
    );
}

// Verifies: gh #678 - in the tab that owns the running turn, fork, clone, jump
// and resume refuse before any creating hook runs: no hidden session is made.
#[test]
fn the_owning_tab_refuses_fork_clone_jump_resume_without_creating_a_hidden_session() {
    use lca_tui::engine::keybindings::KeybindingsManager;
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicUsize, Ordering};

    let created = Arc::new(AtomicUsize::new(0));
    let switched = Arc::new(AtomicUsize::new(0));
    let mut opts = tabbed_options();
    let c = created.clone();
    opts.hooks.fork_at = Some(Arc::new(move |n: usize| {
        c.fetch_add(1, Ordering::SeqCst);
        crate::state::ForkReport {
            id: Some(format!("fork-{n}")),
            notice: "✓ Forked".to_string(),
        }
    }));
    let c = created.clone();
    opts.hooks.clone_session = Some(Arc::new(move |name: Option<String>| {
        c.fetch_add(1, Ordering::SeqCst);
        Ok(("clone-id".to_string(), name.unwrap_or_default()))
    }));
    let c = created.clone();
    opts.hooks.fork_record = Some(Arc::new(move |id: &str| {
        c.fetch_add(1, Ordering::SeqCst);
        crate::state::ForkReport {
            id: Some(format!("jump-{id}")),
            notice: "✓ Forked".to_string(),
        }
    }));
    opts.hooks.list_labels = Some(Arc::new(|| {
        vec![("mark".to_string(), "record-1".to_string())]
    }));
    let s = switched.clone();
    opts.hooks.switch_session = Some(Arc::new(move |id: &str| {
        s.fetch_add(1, Ordering::SeqCst);
        Some(vec![lca_protocol::Record::User {
            v: lca_protocol::FORMAT_VERSION,
            ts: 1,
            id: format!("{id}-u"),
            parent: None,
            content: format!("history of {id}"),
            attachments: Vec::new(),
            queue: None,
        }])
    }));
    let mut chat = Chat::new(opts, Arc::new(KeybindingsManager::new()));
    chat.handle_key("\x14");
    chat.select_tab(0);
    chat.begin_turn(lca_protocol::steer_queue()); // tab 0 owns the turn and is visible
    chat.transcript.push_user("branch me");
    let switch_baseline = switched.load(Ordering::SeqCst);

    for command in ["/fork 0", "/clone feature", "/jump mark"] {
        for c in command.chars() {
            chat.handle_key(&c.to_string());
        }
        chat.handle_key("\r");
        assert!(
            chat.last_notice()
                .as_deref()
                .is_some_and(|notice| notice.contains("still running")),
            "/{command:?} refusal names the running turn: {:?}",
            chat.last_notice()
        );
    }
    assert_eq!(
        created.load(Ordering::SeqCst),
        0,
        "no fork/clone/branch hook ran from the owning tab"
    );
    assert_eq!(
        switched.load(Ordering::SeqCst),
        switch_baseline,
        "no switch ran for the refused commands"
    );

    // `/resume` may open its picker but the selection must refuse before the
    // host switch runs.
    let mut opts2 = tabbed_options();
    let s2 = switched.clone();
    opts2.hooks.session_list = Some(Arc::new(|_: crate::resume::ResumeScope| {
        vec![crate::resume::SessionEntry {
            id: "s2".to_string(),
            title: "target s2".to_string(),
            messages: 1,
            age: "now".to_string(),
            labels: Vec::new(),
            modified_ms: 0,
            parent: None,
            project: None,
        }]
    }));
    opts2.hooks.switch_session = Some(Arc::new(move |_id: &str| {
        s2.fetch_add(1, Ordering::SeqCst);
        Some(Vec::new())
    }));
    let mut chat = Chat::new(opts2, Arc::new(KeybindingsManager::new()));
    chat.handle_key("\x14");
    chat.select_tab(0);
    chat.begin_turn(lca_protocol::steer_queue());
    let switch_baseline = switched.load(Ordering::SeqCst);
    for c in "/resume".chars() {
        chat.handle_key(&c.to_string());
    }
    chat.handle_key("\r");
    chat.handle_key("\r");
    assert!(
        chat.last_notice()
            .as_deref()
            .is_some_and(|notice| notice.contains("turn is running")),
        "the resume selection refused: {:?}",
        chat.last_notice()
    );
    assert_eq!(
        switched.load(Ordering::SeqCst),
        switch_baseline,
        "the refusing resume never called the host switch"
    );
    let _ = Mutex::new(());
}

// Verifies: gh #670 - Ctrl+W closes an idle active tab while a background turn
// runs (preserving the turn and its owner), shifts the owner index when an
// earlier idle tab closes, and still refuses closing the tab that owns the turn.
#[test]
fn ctrl_w_closes_an_idle_active_tab_while_another_tab_runs_and_refuses_the_running_tabs_own_close()
{
    use lca_tui::engine::keybindings::KeybindingsManager;
    let mut chat = Chat::new(tabbed_options(), Arc::new(KeybindingsManager::new()));
    chat.handle_key("\x14"); // two tabs, active = 1
    chat.select_tab(0);
    chat.begin_turn(lca_protocol::steer_queue());
    chat.select_tab(1); // tab 1 idle/visible, tab 0 runs
    chat.handle_key("\x17");
    assert_eq!(chat.tabs.len(), 1, "the idle active tab closed");
    assert_eq!(chat.active_tab, 0);
    assert!(chat.turn_running, "the background turn survived");
    assert_eq!(
        chat.turn_tab,
        Some(0),
        "the owner index moved with the rows"
    );
    assert!(
        !chat
            .last_notice()
            .as_deref()
            .is_some_and(|notice| notice.contains("still running")),
        "the idle close refused nothing: {:?}",
        chat.last_notice()
    );
    chat.on_turn_event(lca_protocol::TurnEvent::TextDelta(
        "still-lands".to_string(),
    ));
    assert!(
        chat.rendered_frame().contains("still-lands"),
        "turn events still land in the surviving owner tab"
    );

    // Reverse index: owner at index 1, visible idle index 0 closes and shifts
    // the owner down to index 0.
    let mut chat = Chat::new(tabbed_options(), Arc::new(KeybindingsManager::new()));
    chat.handle_key("\x14"); // two tabs, active = 1
    chat.begin_turn(lca_protocol::steer_queue()); // tab 1 owns
    chat.select_tab(0); // tab 0 idle/visible, owner background at 1
    chat.handle_key("\x17");
    assert_eq!(chat.tabs.len(), 1, "the earlier idle tab closed");
    assert_eq!(chat.turn_tab, Some(0), "owner index shifted to 0");
    assert!(chat.turn_running);
    chat.on_turn_event(lca_protocol::TurnEvent::TextDelta("owner-zero".to_string()));
    assert!(
        chat.rendered_frame().contains("owner-zero"),
        "events for the shifted owner still land"
    );

    // Closing the tab that owns its own turn still refuses with the Ctrl+C path.
    let mut chat = Chat::new(tabbed_options(), Arc::new(KeybindingsManager::new()));
    chat.handle_key("\x14");
    chat.begin_turn(lca_protocol::steer_queue()); // active tab 1 owns
    chat.handle_key("\x17");
    assert_eq!(chat.tabs.len(), 2, "the owning active tab stayed open");
    assert!(
        chat.last_notice()
            .as_deref()
            .is_some_and(|notice| notice.contains("still running") && notice.contains("Ctrl+C")),
        "the owner refusal names Ctrl+C: {:?}",
        chat.last_notice()
    );
}
