//! Gh #407 slice 2: a **manual** card's clock - a `!cmd` card, and the interactive
//! handoff's card, both of which used to settle with no duration at all.
//!
//! Split from `tests.rs` when this row took that file past gate 11's ceiling, and
//! along a real seam: the rows here are about cards the *user* started (the shell
//! and the handoff), while `tests.rs` covers the transcript's state, the model's
//! tool cards, and the rest of its rendering.

use super::{plain, strip};
use crate::transcript::{ToolStatus, Transcript};

// Verifies: gh #407 slice 2 - **a manual card keeps its clock when it finishes.** A
// `!cmd` card showed `Elapsed …` while it ran; finishing it through
// `finish_tool_status_elapsed` must record the time rather than drop it, which is
// what the plain status finish did (a settled card with no `duration_ms` renders
// neither row). The duration comes from the card's own `started_at`, the same
// source the running row reads, so there is no second clock.
#[test]
fn a_manual_card_keeps_its_clock_when_it_finishes() {
    let mut t = Transcript::new();
    t.start_manual_tool_excluding("bash", "vim notes.md", false);
    t.finish_tool_status(ToolStatus::Ok);
    let text = strip(&t.render(60, &plain())).join("\n");
    assert!(
        text.contains("Took "),
        "the card records how long it held the terminal:\n{text}"
    );
    assert!(
        !text.contains("Elapsed "),
        "and it is not still counting:\n{text}"
    );
    // Both manual finishes go through that one method (the streamed card too), and
    // a *model* card with its own reported duration keeps that number instead of the
    // card's clock - the guard inside the method.
    let mut t = Transcript::new();
    t.start_tool("shell", "echo hi");
    t.finish_tool_full(ToolStatus::Ok, Some("hi".into()), None, Some(1400));
    t.finish_tool_status(ToolStatus::Ok);
    let text = strip(&t.render(60, &plain())).join("\n");
    assert!(
        text.contains("Took 1.4s"),
        "a recorded duration is not overwritten by the card's clock:\n{text}"
    );
}
