//! Who owns the terminal across a **handoff** (gh #638 §2), and the bytes each
//! direction writes.
//!
//! # The defect this replaces
//!
//! `$EDITOR` (`Ctrl+X Ctrl+E`), an interactive `!python`/`!vim`, and a suspend all
//! stop the interface for a child. For the alt screen `Screen::leave` wrote a real
//! away sequence; for the **main screen it was a no-op**, so:
//!
//! * the frame had parked the caret with `?25l` (gh #371's painted caret), and
//!   nothing wrote `?25h`, so the child ran with an invisible cursor;
//! * nothing released mouse capture - harmless in main-screen mode, which never
//!   turns it on, and wrong the moment the mode changes mid-session;
//! * and nothing invalidated the renderer's bookkeeping, so the next frame's
//!   `compute_line_diff` emitted `\x1b[nA` relative to a screen the child had
//!   written to, painting over the child's output.
//!
//! # The model
//!
//! Ownership is a **state on the renderer**, not a pair of calls somebody has to
//! remember in order: [`TerminalOwnership::Ours`] or
//! [`TerminalOwnership::HandedOff`], which carries who asked ([`HandoffKind`]) and
//! what the return must restore ([`RestoreState`]). The guard that performs the
//! transition lives in `lca-ui` beside the loop (it needs the renderer *and* the
//! terminal); this module owns the state and the bytes so both are testable
//! without a terminal.
//!
//! What a restore **stashes** is deliberately small: the screen kind (alt or main).
//! The render bookkeeping is *not* stashed and put back - it is invalidated, because
//! a row index measured against our last frame means nothing after a child wrote
//! to that screen. Restoring it is the bug; the honest return is a repaint.

/// Who asked for the terminal.
///
/// The transcript names it, so a user who sees garbage afterwards knows which
/// child to blame - and this is the only place that knows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HandoffKind {
    /// `Ctrl+X Ctrl+E` — `$EDITOR`/`$VISUAL` on the composer buffer.
    ExternalEditor,
    /// `!cmd` in shell mode: an interactive child with the terminal's stdio.
    InteractiveCommand,
    /// `Ctrl+Z`: the process group is stopped and the shell takes over.
    Suspend,
}

impl HandoffKind {
    /// The noun the transcript uses.
    #[must_use]
    pub fn describe(self) -> &'static str {
        match self {
            Self::ExternalEditor => "$EDITOR",
            Self::InteractiveCommand => "an interactive command",
            Self::Suspend => "a suspend (Ctrl+Z)",
        }
    }
}

/// What the screen looked like when the terminal was handed away, and therefore
/// what the return must restore.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RestoreState {
    /// The alt screen owned the surface: it captured the mouse, cleared the screen
    /// on entry, and re-entering it is the whole restore.
    ///
    /// The main screen owns nothing: the terminal's scrollback keeps our rows, the
    /// child appends below them, and the only restore is "repaint from scratch".
    pub alt_screen: bool,
}

/// Who owns the terminal right now.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum TerminalOwnership {
    /// The interface: it paints, it holds raw mode, and (fullscreen only) it has
    /// the mouse.
    #[default]
    Ours,
    /// A child owns it. The interface wrote nothing since, so the first frame after
    /// the return must start from a repaint rather than a relative cursor move.
    HandedOff {
        /// Who asked.
        by: HandoffKind,
        /// What the return must restore.
        restore: RestoreState,
    },
}

impl TerminalOwnership {
    /// The handoff in progress, if any.
    #[must_use]
    pub fn handed_off(&self) -> Option<(HandoffKind, RestoreState)> {
        match self {
            Self::HandedOff { by, restore } => Some((*by, *restore)),
            Self::Ours => None,
        }
    }

    /// Whether the interface owns the terminal.
    #[must_use]
    pub fn is_ours(&self) -> bool {
        matches!(self, Self::Ours)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Verifies: gh #638 §2 - ownership is one state, and the variant answers the
    /// two questions the loop asks it.
    #[test]
    fn ownership_carries_who_and_what_to_restore() {
        let ours = TerminalOwnership::default();
        assert!(ours.is_ours());
        assert_eq!(ours.handed_off(), None);
        let handed = TerminalOwnership::HandedOff {
            by: HandoffKind::ExternalEditor,
            restore: RestoreState { alt_screen: false },
        };
        assert!(!handed.is_ours());
        assert_eq!(
            handed.handed_off(),
            Some((
                HandoffKind::ExternalEditor,
                RestoreState { alt_screen: false }
            ))
        );
        assert_eq!(HandoffKind::Suspend.describe(), "a suspend (Ctrl+Z)");
    }
}
