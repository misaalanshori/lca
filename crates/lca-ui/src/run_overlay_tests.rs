//! Gh #636's pointer rows, at the loop's own seam.
//!
//! They live beside `run_tests.rs` rather than in it because the row drives
//! `handle_input` - private to `run`, so a sibling target cannot reach it, and a child
//! module can - and `run_tests.rs` is at gate 11's ceiling. Split by subject: this file
//! is "what the loop does with a click while an overlay is up".

use super::*;

// Verifies: gh #636 §2 - a click behind a permission prompt does not toggle a tool
// card. Driven through `handle_input`'s click path, because that is where the
// toggle happens: the modal's own controls answer first and then the path stops.
#[test]
fn a_click_does_not_toggle_a_tool_card_behind_a_permission_modal() {
    use lca_tui::engine::main_screen::MainScreenRenderer;
    use lca_tui::engine::terminal::FakeTerminal;

    let mut chat = chat();
    chat.screen_mode = true;
    chat.transcript.start_tool("bash", "ls");
    chat.transcript.finish_tool(
        crate::transcript::ToolStatus::Ok,
        Some("a\nb\nc".to_string()),
    );
    let (w, h) = (80u16, 24u16);
    chat.world.size = (w, h);
    let frame = chat.viewport(w, h, 0);
    let strip = |row: &String| lca_tui::engine::text::strip_terminal_sequences(row);
    let card = frame
        .iter()
        .rposition(|line| strip(line).contains("bash"))
        .expect("the card header renders") as u16;
    // The control: with no modal the card toggles.
    assert!(matches!(
        chat.click_at(4, card, 0, w, h),
        crate::chat_render::ClickOutcome::ToolToggled
    ));
    // Collapse it again, then raise the prompt and click the same cell through the
    // loop: it must not toggle.
    assert!(matches!(
        chat.click_at(4, card, 0, w, h),
        crate::chat_render::ClickOutcome::ToolToggled
    ));
    chat.world.overlays.set(crate::state::PermissionModal {
        action: "write a.txt".to_string(),
        public_site: false,
        respond: None,
        remaining_auto_approve: None,
        countdown_seen: None,
        ask_deadline: None,
    });
    let mut term = FakeTerminal::new(w, h);
    let mut screen = Screen::Main(MainScreenRenderer::new());
    switch_screen(&mut screen, true, &mut term, &mut chat);
    let (input_tx, _input_rx) = std::sync::mpsc::channel();
    let (resize_tx, _resize_rx) = std::sync::mpsc::channel();
    for data in [
        format!("\x1b[<0;{};{}M", 5, card + 1),
        format!("\x1b[<0;{};{}m", 5, card + 1),
    ] {
        let outcome = handle_input(
            &data,
            &mut chat,
            &mut screen,
            &mut term,
            &input_tx,
            &resize_tx,
            None,
            &None,
            &mut false,
        );
        assert!(matches!(outcome, InputResult::Continue));
    }
    let expanded = strip(&chat.viewport(w, h, 0).join("\n"));
    assert!(
        !expanded.lines().any(|line| line.trim() == "c"),
        "the click behind the prompt did not expand the card: {expanded:?}"
    );
}
