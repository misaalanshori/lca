//! Gh #390: a cancelled turn is painted in the muted colour, never the error
//! colour; long turn errors carry their class hint.

use super::tests::{options, strip};
use crate::chat::Chat;
use lca_protocol::{StopReason, TurnEvent, TurnStatus};
use std::sync::Arc;

fn coloured_chat() -> Chat {
    let mut opts = options();
    opts.plain = false;
    opts.theme = "dark".to_string();
    Chat::new(
        opts,
        Arc::new(lca_tui::engine::keybindings::KeybindingsManager::new()),
    )
}

// Verifies: gh #390 - **a cancellation has no error colour.**
#[test]
fn a_cancellation_has_no_error_colour() {
    let mut chat = coloured_chat();
    chat.on_turn_event(TurnEvent::TurnEnded {
        status: TurnStatus::Ok,
        stop_reason: StopReason::Cancelled,
    });
    let rows = chat.render(80).join("\n");
    let error_sample = (chat.theme.error)("sentinel");
    let error_sgr = error_sample
        .split("sentinel")
        .next()
        .unwrap_or("")
        .to_string();
    assert!(
        rows.contains("Cancelled by user"),
        "the cancellation is named: {rows:?}"
    );
    assert!(
        !error_sgr.is_empty() && !rows.contains(&error_sgr),
        "the cancellation paints no error colour ({error_sgr:?}): {rows:?}"
    );
    assert!(
        strip(&[rows]).join("\n").contains("Cancelled by user"),
        "and reads in plain text too"
    );
}

// Verifies: gh #390 - a turn error carries its class's remediation hint.
#[test]
fn a_turn_error_shows_the_class_hint_collapsed() {
    let mut chat = coloured_chat();
    let mut raw = String::from("{\n  \"error\": {\n    \"message\": \"bad key\"\n  },\n");
    for index in 0..34 {
        raw.push_str(&format!("  \"detail\": \"row {index}\",\n"));
    }
    raw.push_str("  \"tail\": \"last\"\n}");
    chat.on_turn_event(TurnEvent::Error {
        message: raw,
        class: "auth".to_string(),
        retryable: false,
    });
    let rows = strip(&chat.transcript.render(80, &chat.theme)).join("\n");
    let error_rows: Vec<&str> = rows
        .lines()
        .skip_while(|line| !line.contains("bad key"))
        .collect();
    assert!(rows.contains("bad key"), "{rows}");
    assert!(rows.contains("run /login NAME"), "{rows}");
    assert!(error_rows.len() <= 3, "collapsed rows: {error_rows:?}");
}
