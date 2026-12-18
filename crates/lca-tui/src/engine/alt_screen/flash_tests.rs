//! Gh #374 gap 4: the renderer-owned copy flash queue and its lifetimes.

use super::*;
use crate::engine::terminal::FakeTerminal;
use std::time::{Duration, Instant};

// Verifies: gh #374 gap 4 - the flash queue lives on the renderer and its two
// windows are the pi ones: a verified success is ~1000 ms, an unverified or
// failed reason ~5000 ms. The clock is injected, so the assertions need no sleep.
#[test]
fn copy_flashes_use_the_verified_one_second_and_unverified_five_second_windows() {
    let t0 = Instant::now();
    let mut r = AltScreenRenderer::new();
    r.flash_at("Copied!", FLASH_SUCCESS_MS, t0);
    assert!(r.flashes()[0].is_active(t0 + Duration::from_millis(999)));
    assert!(!r.flashes()[0].is_active(t0 + Duration::from_millis(1000)));
    assert!(r.expire_flashes_at(t0 + Duration::from_millis(1000)));
    assert!(r.flashes().is_empty());

    r.flash_at(
        "? copy sent as OSC 52 - the terminal may have ignored it",
        FLASH_ERROR_MS,
        t0,
    );
    assert!(r.flashes()[0].is_active(t0 + Duration::from_millis(4999)));
    assert!(!r.flashes()[0].is_active(t0 + Duration::from_millis(5000)));
    assert!(r.expire_flashes_at(t0 + Duration::from_millis(5000)));
    assert!(r.flashes().is_empty());
}

// Verifies: gh #374 gap 4 - the pill composites top-right on row 0 in reverse
// video, above the selection highlight, and disappears once expired.
#[test]
fn a_flash_paints_top_right_on_row_zero_above_selection_and_expires() {
    let t0 = Instant::now();
    let mut r = AltScreenRenderer::new();
    let mut term = FakeTerminal::new(30, 5);
    r.selection.start(
        crate::engine::selection::SelectionPoint { row: 0, col: 0 },
        crate::engine::selection::Granularity::Char,
        1,
        "012345678901234567890123456789",
    );
    r.selection.update(
        crate::engine::selection::SelectionPoint { row: 0, col: 10 },
        "012345678901234567890123456789",
    );
    r.selection.end();
    r.flash_at("Copied!", FLASH_SUCCESS_MS, t0);
    r.render_lines_at(
        &mut term,
        vec!["012345678901234567890123456789".to_string()],
        30,
        5,
        t0,
    );
    let out = term.take_output();
    assert!(
        out.contains("\x1b[7m Copied! \x1b[27m"),
        "the reverse pill: {out:?}"
    );
    let row0 = &out[out.find("0123456789").expect("row painted")..];
    let pill_at = row0
        .find("\x1b[7m Copied! \x1b[27m")
        .expect("pill on row 0");
    assert!(
        crate::engine::text::visible_width(&row0[..pill_at]) >= 30 - 9 - 20,
        "the pill sits at the top-right of row 0: {row0:?}"
    );

    // Expiring repaints the row without the pill; no stale flash remains.
    r.expire_flashes_at(t0 + Duration::from_millis(FLASH_SUCCESS_MS));
    r.render_lines_at(
        &mut term,
        vec!["012345678901234567890123456789".to_string()],
        30,
        5,
        t0 + Duration::from_millis(FLASH_SUCCESS_MS),
    );
    let after = term.take_output();
    assert!(!after.contains("Copied!"), "the pill is gone: {after:?}");
}
