//! The one-keystroke "Shift was held on Enter" latch (gh #367, fixed by #638).
//!
//! # Why a latch at all
//!
//! A Windows console whose virtual-terminal input drops the modifier sends
//! `Enter` and `Shift+Enter` as the same `\r`. The console **record** still knows
//! which physical key it was (`dwControlKeyState`'s `SHIFT_PRESSED`), so
//! [`crate::engine::sys`] peeks the queue head, notes the answer here, and the
//! editor asks when it handles the submit.
//!
//! # The defect this closes
//!
//! The answer used to be a **sticky** flag: it was recomputed only when the queue
//! head was `VK_RETURN`, and read with `load()`. So after one `Shift+Enter` it
//! stayed `true` for every keystroke whose head was something else - `Ctrl+M`
//! (whose key code is `'M'`) and the `'o'` of a fast-typed `ok\r` - and the
//! editor turned the next submit into a newline instead of submitting. A latch
//! that outlives the keystroke it describes is the whole bug.
//!
//! # The rule now
//!
//! The answer belongs to **one keystroke**: [`EnterLatch::observe`] sets it from
//! the record at the head, [`EnterLatch::take`] consumes it, and observing **any
//! other** record clears it (so an Enter consumed by something that never asks -
//! a picker, say - cannot leak into the next submit).

use std::sync::atomic::{AtomicBool, Ordering};

/// `winuser.h`'s `SHIFT_PRESSED`, the `dwControlKeyState` bit for a held Shift.
///
/// `cfg(any(windows, test))` because only the Windows console peek and the rows
/// feed the latch: a Unix build has no record to observe, and a constant nothing
/// reads is a warning under `-D warnings`.
#[cfg(any(windows, test))]
pub(crate) const SHIFT_PRESSED: u32 = 0x0010;

/// `winuser.h`'s `VK_RETURN`.
#[cfg(any(windows, test))]
pub(crate) const VK_RETURN: u16 = 0x0D;

/// The latch itself: see the module docs.
#[derive(Debug, Default)]
pub(crate) struct EnterLatch(AtomicBool);

impl EnterLatch {
    /// A console record is at the queue head.
    ///
    /// `Some((virtual_key_code, control_key_state))` for a key event, `None` for
    /// any other record (or no record). A key event that is **not** `VK_RETURN`
    /// clears the latch: the Enter it described has been handled and this is a
    /// different keystroke.
    #[cfg(any(windows, test))]
    pub(crate) fn observe(&self, record: Option<(u16, u32)>) {
        let held = match record {
            Some((virtual_key, state)) if virtual_key == VK_RETURN => state & SHIFT_PRESSED != 0,
            _ => false,
        };
        self.0.store(held, Ordering::SeqCst);
    }

    /// The answer for the keystroke being handled **now**. Consumes it, so the
    /// next submit cannot inherit this one's Shift.
    pub(crate) fn take(&self) -> bool {
        self.0.swap(false, Ordering::SeqCst)
    }
}

/// The process's latch: one console, one reader.
pub(crate) static ENTER_LATCH: EnterLatch = EnterLatch(AtomicBool::new(false));

#[cfg(test)]
mod tests {
    use super::*;

    /// A `Shift+Enter` record: `VK_RETURN` with `SHIFT_PRESSED`.
    const SHIFT_ENTER: Option<(u16, u32)> = Some((VK_RETURN, SHIFT_PRESSED));
    /// A plain `Enter` record.
    const ENTER: Option<(u16, u32)> = Some((VK_RETURN, 0));
    /// `Ctrl+M`: the console reports the **letter's** virtual key, not `VK_RETURN`.
    const CTRL_M: Option<(u16, u32)> = Some((b'M' as u16, 0x0008 | 0x0004));
    /// The `'o'` of a fast-typed `ok\r`: also not `VK_RETURN`.
    const LETTER_O: Option<(u16, u32)> = Some((b'o' as u16, 0));

    // Verifies: gh #638 - **a `Shift+Enter` cannot make the next `Ctrl+M`
    // insert a newline.** The latch answers only the keystroke it was set for;
    // `Ctrl+M`'s head is the letter `M`, which clears it, so the `\r` submits.
    #[test]
    fn ctrl_m_after_shift_enter_submits() {
        let latch = EnterLatch::default();
        latch.observe(SHIFT_ENTER);
        assert!(latch.take(), "the Shift+Enter itself is a newline");
        // `Ctrl+M` arrives: the console's head record is the letter.
        latch.observe(CTRL_M);
        assert!(
            !latch.take(),
            "Ctrl+M submits - it must not inherit the Shift+Enter before it"
        );
    }

    // Verifies: gh #638 - the batched case: `ok\r` typed fast enough for the
    // head to be `'o'` while the `\r` rides behind it. The head is not an Enter,
    // so the latch is clear and the `\r` submits.
    #[test]
    fn a_batched_line_after_shift_enter_submits() {
        let latch = EnterLatch::default();
        latch.observe(SHIFT_ENTER);
        assert!(latch.take());
        latch.observe(LETTER_O);
        assert!(!latch.take(), "the batched line's Enter submits");
    }

    // Verifies: gh #638 - **one keystroke, one answer**: taking consumes, so a
    // second submit cannot inherit the first one's Shift even with no record in
    // between.
    #[test]
    fn a_latch_is_consumed_by_the_keystroke_it_belongs_to() {
        let latch = EnterLatch::default();
        latch.observe(SHIFT_ENTER);
        assert!(latch.take());
        assert!(!latch.take(), "the answer does not repeat");
    }

    // Verifies: gh #638 - an Enter consumed by something that never asks (a
    // picker's Enter) cannot leak: the next record clears the latch, and a plain
    // Enter is a plain Enter.
    #[test]
    fn an_unread_latch_is_cleared_by_the_next_record() {
        let latch = EnterLatch::default();
        latch.observe(SHIFT_ENTER);
        // Nothing asks - a picker took the Enter.
        latch.observe(ENTER);
        assert!(
            !latch.take(),
            "a plain Enter is a plain Enter, whatever came before it"
        );
    }
}
