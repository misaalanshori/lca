//! Gh #388: border colour as the live mode signal (thinking heat / bang modes)
//! and the configured spinner frames reaching the interface.

use super::tests_support::options;
use super::*;
use lca_tui::engine::text::strip_terminal_sequences;

/// The opening SGR of a style function, without the text it wrapped.
fn sgr(style: &crate::theme::StyleFn) -> String {
    style("x")
        .split_once('x')
        .map(|(head, _)| head.to_string())
        .unwrap_or_default()
}

fn frame_rows(chat: &Chat, width: u16) -> (String, String) {
    let dock = chat.sections(width).1;
    let top = dock
        .iter()
        .find(|row| strip_terminal_sequences(row).starts_with('╭'))
        .cloned()
        .unwrap_or_else(|| panic!("a top cap row: {dock:?}"));
    let bottom = dock
        .iter()
        .find(|row| strip_terminal_sequences(row).starts_with('╰'))
        .cloned()
        .unwrap_or_else(|| panic!("a bottom cap row: {dock:?}"));
    (top, bottom)
}

// Verifies: gh #388 - while idle the border carries the thinking-level heat
// colour; a leading `!` recolours both rules bashMode green, `!!` recolours both
// dim, and deleting them restores the heat colour. The embedded status keeps the
// rendered border colour while working and the idle colour returns after; a
// retry status uses its own warning colour.
#[test]
fn the_idle_border_carries_the_thinking_heat_and_the_bang_prefix_recolours_both_rules() {
    let mut opts = options();
    opts.plain = false;
    opts.theme = "dark".to_string();
    *opts
        .thinking
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some("high".to_string());
    let mut chat = Chat::new(opts, Arc::new(KeybindingsManager::new()));
    let heat = sgr(&chat.theme.role(crate::theme::Role::ThinkingHigh));
    let bash = sgr(&chat.theme.role(crate::theme::Role::BashMode));
    let dim = sgr(&chat.theme.role(crate::theme::Role::Dim));
    assert_ne!(heat, bash);
    assert_ne!(heat, dim);

    let (top, bottom) = frame_rows(&chat, 80);
    assert!(
        top.contains(&heat) && bottom.contains(&heat),
        "idle heat: {top:?} / {bottom:?}"
    );

    chat.handle_key("!");
    let (top, bottom) = frame_rows(&chat, 80);
    assert!(
        top.contains(&bash) && bottom.contains(&bash),
        "! is bash green: {top:?} / {bottom:?}"
    );
    assert!(!top.contains(&heat), "heat yielded: {top:?}");

    chat.handle_key("!");
    let (top, bottom) = frame_rows(&chat, 80);
    assert!(
        top.contains(&dim) && bottom.contains(&dim),
        "!! is dim: {top:?} / {bottom:?}"
    );

    chat.handle_key("\x7f");
    let (top, _) = frame_rows(&chat, 80);
    assert!(
        top.contains(&bash),
        "one bang left is bash green again: {top:?}"
    );
    chat.handle_key("\x7f");
    let (top, bottom) = frame_rows(&chat, 80);
    assert!(
        top.contains(&heat) && bottom.contains(&heat),
        "deleting the bangs restores heat: {top:?}"
    );

    // Embedded working status: the rendered row carries `Working`; retry
    // overrides the heat with warning, and the idle heat returns at turn end.
    chat.begin_turn(Default::default());
    let (top, _) = frame_rows(&chat, 80);
    assert!(top.contains("Working"), "working status embedded: {top:?}");
    chat.on_turn_event(lca_protocol::TurnEvent::RetryScheduled {
        attempt: 1,
        max: 3,
        delay_ms: 3_000,
        error: "provider returned HTTP 429: slow down".to_string(),
    });
    let (top, _) = frame_rows(&chat, 80);
    assert!(
        top.contains(&sgr(&chat.theme.role(crate::theme::Role::Warning))),
        "retry overrides with the warning colour: {top:?}"
    );
    chat.on_turn_event(lca_protocol::TurnEvent::TurnEnded {
        status: lca_protocol::TurnStatus::Ok,
        stop_reason: lca_protocol::StopReason::Stop,
    });
    let (top, bottom) = frame_rows(&chat, 80);
    assert!(
        top.contains(&heat) && bottom.contains(&heat),
        "idle heat returns: {top:?}"
    );
}
