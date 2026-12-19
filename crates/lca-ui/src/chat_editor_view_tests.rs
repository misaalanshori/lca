//! Gh #382 AC1: a tall prompt caps the composer viewport at pi's
//! `max(5, rows*30%)`, follows the caret, and embeds both overflow counts in
//! the existing rules so the transcript and footer stay visible.

use super::{chat, strip};

// Verifies: gh #382 AC1 - **a 35-line prompt in a 24-row terminal shows 7
// editor rows (max(5, floor(24*30%))) with both `↑ N more` / `↓ N more` counts
// embedded in the rules**, while the transcript and footer stay on screen.
#[test]
fn a_tall_prompt_caps_the_editor_viewport_and_embeds_the_overflow_counts_in_its_rules() {
    let mut chat = chat();
    chat.screen_mode = true;
    // The cap formula at its boundaries: floor(rows * 30%) floored at five.
    for (rows, want) in [(1u16, 5usize), (10, 5), (24, 7), (30, 9)] {
        chat.world.resize(80, rows);
        assert_eq!(
            chat.editor_row_budget(),
            want,
            "rows={rows}: max(5, floor(rows * 3 / 10)) = {want}"
        );
    }
    chat.world.resize(80, 24);
    chat.transcript.push_user("earlier question");
    chat.transcript.append_text("earlier answer");
    chat.transcript.finish_assistant();

    let prompt = (1..=35)
        .map(|n| format!("prompt line {n:02}"))
        .collect::<Vec<_>>()
        .join("\n");
    chat.editor.set_text(&prompt);
    // Put the caret in the middle so both overflow counts are non-zero:
    // 35 rows with 7 visible leaves 11 above and 17 below.
    for _ in 0..17 {
        chat.editor.cursor_up();
    }

    let frame = chat.viewport(80, 24, 0);
    assert_eq!(frame.len(), 24, "the frame fills the 24-row terminal");
    let plain: Vec<String> = strip(&frame);
    let top = plain
        .iter()
        .position(|row| row.contains('╭'))
        .expect("a top border cap");
    let bottom = plain
        .iter()
        .position(|row| row.contains('╰'))
        .expect("a bottom border cap");
    assert_eq!(
        bottom - top - 1,
        7,
        "24 rows * 3/10 = 7 editor rows between the caps: {plain:#?}"
    );
    assert!(
        plain[top].contains("↑ 11 more"),
        "top rule carries the hidden-above count: {:?}",
        plain[top]
    );
    assert!(
        plain[bottom].contains("↓ 17 more"),
        "bottom rule carries the hidden-below count: {:?}",
        plain[bottom]
    );
    assert!(
        plain[top + 1].contains("prompt line 12") && plain[bottom - 1].contains("prompt line 18"),
        "the 7-row window follows the caret at line 18: {:?}",
        &plain[top..=bottom]
    );
    assert!(
        plain.iter().any(|row| row.contains("earlier question")),
        "the transcript stays visible above the dock"
    );
    assert!(
        plain.iter().any(|row| row.contains("interrupt")),
        "the footer stays visible below the editor"
    );
}
