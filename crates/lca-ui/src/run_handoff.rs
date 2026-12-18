//! Handing the terminal to a child and taking it back (gh #638 §2).
//!
//! # The shape, and why it is a guard
//!
//! The transition is a **state on the renderer** (`TerminalOwnership`), and the
//! function that performs it returns a [`HandoffGuard`] whose `Drop` is the
//! restore. That choice is the brief's question and the answer is the failure path:
//! the three ways a handoff can end are the child exiting zero, the child exiting
//! non-zero (or failing to spawn), and a **panic inside the child's wait**. An
//! explicit `restore()` call at the end of the block is exactly what the last one
//! skips, and a panic in the child's wait is not exotic - it is what a panicking
//! `Command::status` chain or an editor hook with an `unwrap` does. Unwinding runs
//! `Drop`, so the terminal comes back either way; under `panic = "abort"` the
//! process-wide hook in `lca-tui::engine::terminal` writes the full teardown
//! instead, which is the same guarantee one level up.
//!
//! # What the restore stashes, and what it deliberately drops
//!
//! `RestoreState` carries the screen kind. Nothing else is restored, and that is
//! the fix rather than an omission: the main renderer's bookkeeping
//! (`previous_lines`, `hardware_cursor_row`, the viewport top) is a set of row
//! indices measured against **our** last frame, and a child has written to that
//! screen since. Putting them back would make the next frame move the cursor
//! relative to the child's rows, which is the overwrite. So the bookkeeping is
//! *invalidated* (`reset_render_state`), and the next frame is a fresh append.
//!
//! `Chat::scroll_drag` is dropped for the same reason at the caller: the handoff
//! released the mouse, so no release event will ever arrive to end the drag.

use lca_tui::engine::alt_screen::MOUSE_DISABLE;
use lca_tui::engine::handoff::{HandoffKind, RestoreState, TerminalOwnership};
use lca_tui::engine::terminal::Terminal;

use crate::chat::Chat;
use crate::run::Screen;

impl Screen {
    /// Who owns the terminal (gh #638 §2).
    pub(crate) fn ownership(&self) -> TerminalOwnership {
        match self {
            Screen::Alt(r) => r.ownership(),
            Screen::Main(r) => r.ownership(),
        }
    }

    /// Record a change of ownership.
    fn set_ownership(&mut self, ownership: TerminalOwnership) {
        match self {
            Screen::Alt(r) => r.set_ownership(ownership),
            Screen::Main(r) => r.set_ownership(ownership),
        }
    }

    /// Hand the terminal to a child, returning the guard that takes it back.
    ///
    /// Writes the away sequence *before* returning, so the child's first write
    /// cannot be read as "the interface is still here": the caret is visible, the
    /// mouse and focus reports are released, and (main screen) the child starts on
    /// a line of its own below the frame.
    pub(crate) fn hand_off<'a>(
        &'a mut self,
        term: &'a mut dyn Terminal,
        by: HandoffKind,
    ) -> HandoffGuard<'a> {
        let restore = RestoreState {
            alt_screen: self.is_fullscreen(),
        };
        if restore.alt_screen {
            // The alt screen's own away sequence: `?1049l` restores the scrollback
            // and it already releases the mouse and shows the caret. Its bookkeeping
            // is not ours to drop - `first_render` forces a repaint on re-entry.
            self.leave(term, true);
        } else {
            // Gh #638 §2: the main screen shares the terminal, so the child must
            // start **below the last painted row**, not at the hardware cursor -
            // which sits on the caret row, in the middle of the frame. `finish` is
            // exactly that park (descend to the last document row, newline,
            // autowrap back on, caret shown); the frame's rows stay intact above
            // the child's output, and the child's output stays intact below the
            // frame.
            if let Screen::Main(r) = self {
                r.finish(term);
                // And the bookkeeping goes now, not just on the return: a frame
                // painted between here and the return must not move relative to a
                // screen the child is writing to. The return resets again
                // (idempotent) because that is the specified seam.
                r.reset_render_state();
            }
            term.write(MOUSE_DISABLE);
        }
        self.set_ownership(TerminalOwnership::HandedOff { by, restore });
        HandoffGuard { screen: self, term }
    }

    /// Take the terminal back (gh #638 §2). The guard's `Drop` is the only caller.
    fn take_back(&mut self, term: &mut dyn Terminal) {
        let Some((_, restore)) = self.ownership().handed_off() else {
            return;
        };
        if restore.alt_screen {
            // Re-entering writes `?1049h`, the mouse enable, a clear and a home.
            self.enter(term);
        } else {
            if let Screen::Main(r) = self {
                r.reset_render_state();
            }
            // Park past whatever the child left, then let the next frame append
            // from scratch. Nothing here moves the cursor up.
            term.write("\r\n");
        }
        self.set_ownership(TerminalOwnership::Ours);
    }
}

/// A handoff in progress: the terminal's owner until this is dropped.
///
/// It exposes the terminal so the child can be started and the reader restarted
/// through the same borrow - the guard is the terminal's owner while handed off,
/// which is what keeps "stop, run, start, restore" one ordered sequence instead of
/// four calls in the right order at three call sites.
pub(crate) struct HandoffGuard<'a> {
    screen: &'a mut Screen,
    term: &'a mut dyn Terminal,
}

impl HandoffGuard<'_> {
    /// The terminal, for the child's own setup and teardown.
    pub(crate) fn terminal(&mut self) -> &mut dyn Terminal {
        self.term
    }

    /// Who owns the terminal right now - `HandedOff` until the guard drops.
    ///
    /// The guard holds the screen for its whole life, so a caller cannot read this
    /// from the screen directly; this is the same answer through the borrow it has.
    /// Test-only today: the loop never needs to ask *during* a handoff, and the
    /// state it asks before and after is on the screen.
    #[cfg(test)]
    pub(crate) fn ownership(&self) -> TerminalOwnership {
        self.screen.ownership()
    }
}

impl Drop for HandoffGuard<'_> {
    fn drop(&mut self) {
        self.screen.take_back(self.term);
    }
}

impl Chat {
    /// Drop every in-flight pointer gesture (gh #638 §2).
    ///
    /// A handoff releases the mouse, so the release event that would have ended a
    /// scrollbar drag is not coming. A drag (or a hover, or a tooltip) left armed
    /// would act on the next motion as if the user were still holding the button.
    /// Shared with the focus-loss path, which is the same fact one layer up.
    pub fn abandon_pointer_gesture(&mut self) {
        self.scroll_drag = None;
        self.scrollbar_hover = false;
        self.drawer_hover = false;
        // An in-flight picker press is the same fact: the press is remembered as a
        // preview to confirm or abort on release, and no release is coming.
        self.picker_press = None;
        self.dismiss_tooltip();
    }

    /// Say which child had the terminal (gh #638 §2).
    ///
    /// The transcript is the only place that knows, and a user whose screen came
    /// back mangled needs the name of the program that did it.
    pub fn note_handoff(&mut self, kind: HandoffKind) {
        self.mark_terminal_handoff();
        self.say(format!(
            "handed the terminal to {}; restored",
            kind.describe()
        ));
    }

    /// Record that the terminal was stopped and restarted by a handoff, so
    /// the next loop tick forgets the cached `OSC 7501` badge state and
    /// re-emits the live one (gh #369).
    pub(crate) fn mark_terminal_handoff(&mut self) {
        self.terminal_handoff = true;
    }

    /// Whether a handoff happened since the last tick (and clear the flag).
    pub(crate) fn take_terminal_handoff(&mut self) -> bool {
        std::mem::replace(&mut self.terminal_handoff, false)
    }
}

#[cfg(test)]
#[path = "run_handoff_tests.rs"]
mod tests;
