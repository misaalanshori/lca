//! The declarative ambient regions (gh #407 §4.4): what a guest's rows reach,
//! what the host caps, and what an empty answer costs.
//!
//! The rows drive the **real composition** (`Chat::footer_lines` /
//! `Chat::viewport`), not a renderer helper, because the placement is the
//! contract: `status-line` is a segment in the footer's reserved status row
//! (below the editor), and `footer` is at most three rows above the dock. The
//! SGR assertions are there because a styled row that arrives as plain text is
//! a fidelity loss the text-only assertion cannot see.

use super::options;
use crate::chat::Chat;
use lca_protocol::{Widget, WidgetTree};
use lca_tui::engine::text::strip_terminal_sequences;

/// A tree with a `Column` root over one `Text` per line (the arena rule:
/// node0 is the root, so a bare list would render only its first node).
fn tree(lines: &[&str]) -> WidgetTree {
    let mut nodes = Vec::new();
    if lines.len() > 1 {
        nodes.push(Widget::Column((1..=lines.len() as u32).collect()));
    }
    nodes.extend(lines.iter().map(|line| Widget::Text {
        content: (*line).to_string(),
        role: "accent".to_string(),
    }));
    WidgetTree { nodes }
}

fn chat_with(render: impl Fn(&str) -> Vec<(String, WidgetTree)> + Send + Sync + 'static) -> Chat {
    let mut opts = options();
    // The SGR half of each row needs a coloured theme: the fixture defaults to
    // `plain`, which is exactly the NFR-28 configuration the rows also serve.
    opts.plain = false;
    opts.render_regions = Some(std::sync::Arc::new(render));
    Chat::new(
        opts,
        std::sync::Arc::new(lca_tui::engine::keybindings::KeybindingsManager::new()),
    )
}

// Verifies: gh #407 §4.4 - a guest can occupy the status line. The segment
// reaches the rendered footer row with its accent SGR intact, which is the
// "one segment, single line, width-limited" contract from the catalog.
#[test]
fn a_guest_can_occupy_the_status_line() {
    let chat = chat_with(|region| {
        if region == "status-line" {
            vec![("todo".to_string(), tree(&["plan 2/5"]))]
        } else {
            Vec::new()
        }
    });
    let lines = chat.footer_lines(80);
    let row = lines
        .iter()
        .find(|line| strip_terminal_sequences(line).contains("plan 2/5"))
        .unwrap_or_else(|| panic!("the segment reaches the footer status row: {lines:?}"));
    assert!(
        row.contains('\u{1b}'),
        "the accent role survives as SGR: {row:?}"
    );
    assert_eq!(
        strip_terminal_sequences(row).matches("plan 2/5").count(),
        1,
        "one segment"
    );
}

// Verifies: gh #407 §4.4 - a guest can occupy the footer. It renders above the
// dock (the transcript's fixed part), with its SGR, and never leaks into the
// status row.
#[test]
fn a_guest_can_occupy_the_footer() {
    let mut chat = chat_with(|region| {
        if region == "footer" {
            vec![("todo".to_string(), tree(&["todo: 1 of 3"]))]
        } else {
            Vec::new()
        }
    });
    let frame = chat.viewport(80, 24, 0);
    let joined = frame.join("\n");
    assert!(
        joined.contains("todo: 1 of 3"),
        "the footer row reaches the frame: {joined:?}"
    );
    let row = frame
        .iter()
        .find(|line| strip_terminal_sequences(line).contains("todo: 1 of 3"))
        .expect("row");
    assert!(row.contains('\u{1b}'), "the row keeps its style: {row:?}");
    assert!(
        !chat
            .footer_lines(80)
            .iter()
            .any(|line| strip_terminal_sequences(line).contains("todo: 1 of 3")),
        "the footer region does not land in the status row"
    );
}

// Verifies: gh #407 §4.4 - `none` means no contribution, not an empty segment.
// The status row is native chrome and stays reserved (gh #388's anti-jitter
// rule); the footer region adds no rows at all, so the frame is byte-identical
// to a chat with no renderer registered.
#[test]
fn an_empty_region_leaves_the_row_to_the_transcript() {
    let mut bare_opts = options();
    bare_opts.plain = false;
    let mut bare = Chat::new(
        bare_opts,
        std::sync::Arc::new(lca_tui::engine::keybindings::KeybindingsManager::new()),
    );
    let mut empty = chat_with(|_| Vec::new());
    assert_eq!(
        bare.footer_lines(80),
        empty.footer_lines(80),
        "no segment, no separator, no changed status row"
    );
    assert_eq!(
        bare.viewport(80, 24, 0),
        empty.viewport(80, 24, 0),
        "no footer rows are spent when the guest answers none"
    );
}

// Verifies: gh #407 §4.4 - regions are per-extension. Two extensions'
// segments both reach the status row (joined, in registry order) and two
// footer answers both reach the frame; neither replaces the other.
#[test]
fn two_extensions_cannot_overwrite_each_others_regions() {
    let mut chat = chat_with(|region| match region {
        "status-line" => vec![
            ("one".to_string(), tree(&["one ok"])),
            ("two".to_string(), tree(&["two ok"])),
        ],
        "footer" => vec![
            ("one".to_string(), tree(&["one hud"])),
            ("two".to_string(), tree(&["two hud"])),
        ],
        _ => Vec::new(),
    });
    let status = chat.footer_lines(80).join("\n");
    assert!(
        strip_terminal_sequences(&status).contains("one ok"),
        "{status:?}"
    );
    assert!(
        strip_terminal_sequences(&status).contains("two ok"),
        "{status:?}"
    );
    let frame = chat.viewport(80, 24, 0).join("\n");
    assert!(frame.contains("one hud"), "{frame:?}");
    assert!(frame.contains("two hud"), "{frame:?}");
}

// Verifies: gh #407 §4.4 - the cap belongs to the **region**, so a guest that
// returns five rows cannot spend more than three: `footer` keeps the first
// three and `status-line` keeps one. Host-side truncation, not guest trust.
#[test]
fn a_region_that_returns_too_many_rows_is_truncated_by_the_host() {
    let mut chat = chat_with(|region| match region {
        "footer" | "status-line" => vec![(
            "greedy".to_string(),
            tree(&["row one", "row two", "row three", "row four", "row five"]),
        )],
        _ => Vec::new(),
    });
    let frame = chat.viewport(80, 24, 0).join("\n");
    for kept in ["row one", "row two", "row three"] {
        assert!(frame.contains(kept), "the first three are kept: {frame:?}");
    }
    for dropped in ["row four", "row five"] {
        assert!(
            !frame.contains(dropped),
            "the cap drops {dropped}: {frame:?}"
        );
    }
    let status = strip_terminal_sequences(&chat.footer_lines(80).join("\n"));
    assert!(
        status.contains("row one"),
        "the status line keeps one: {status:?}"
    );
    assert!(
        !status.contains("row two"),
        "and never a second row: {status:?}"
    );
}

// Verifies: gh #407 §4.4's width rule - a row too long for the frame is
// **elided**, never wrapped into a second row. The wrapped row would displace
// the dock's arithmetic, which is why the region's contract says width-limited.
#[test]
fn a_row_too_wide_for_the_frame_is_elided_not_wrapped() {
    let long = "x".repeat(200);
    let mut chat = chat_with(move |region| {
        if region == "footer" {
            vec![("wide".to_string(), tree(&[long.as_str()]))]
        } else {
            Vec::new()
        }
    });
    let frame = chat.viewport(40, 24, 0);
    let rows: Vec<String> = frame
        .iter()
        .map(|line| strip_terminal_sequences(line))
        .filter(|line| line.contains("xxxx"))
        .collect();
    assert_eq!(rows.len(), 1, "elided, not wrapped: {rows:?}");
    assert!(
        rows[0].chars().count() <= 40,
        "the row fits the width ({}): {rows:?}",
        rows[0].chars().count()
    );
    assert!(rows[0].ends_with('…'), "the cut is visible: {rows:?}");
}

// Verifies: gh #407 §4.4's lease - the interface holds **no region rows**, so a
// session switch cannot leave the previous session's chrome behind. The next
// frame after the switch is a fresh pull: a renderer that answers nothing
// contributes nothing, and a cached row would fail this.
#[test]
fn a_session_switch_clears_the_regions() {
    let text = std::sync::Arc::new(std::sync::Mutex::new("plan 2/5".to_string()));
    let source = text.clone();
    let mut chat = chat_with(move |_region| {
        let text = source
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone();
        if text.is_empty() {
            Vec::new()
        } else {
            vec![("plan".to_string(), tree(&[text.as_str()]))]
        }
    });
    let before = chat.viewport(80, 24, 0).join("\n");
    assert!(before.contains("plan 2/5"), "the HUD is up: {before:?}");

    // The switch seam (a `/resume` in place, gh #233) and the guest's own
    // per-session state are cleared together; nothing in the interface kept a
    // copy of the old rows.
    *text.lock().unwrap_or_else(|poisoned| poisoned.into_inner()) = String::new();
    chat.replay_records(&[]);
    let after = chat.viewport(80, 24, 0).join("\n");
    assert!(
        !after.contains("plan 2/5"),
        "the previous session's region is gone: {after:?}"
    );
}
