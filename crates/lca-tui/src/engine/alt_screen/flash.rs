//! Transient fullscreen flash pills (gh #374 gap 4, R6).
//!
//! pi composites an `AltScreenFlashContainer` top-right over the frame row 0
//! (`tui-alt-screen.ts:1691`). The renderer owns the queue so a copy notice
//! survives a repaint and its lifetime is a fact of the renderer, not of a
//! host toast. The clock is a parameter on the deterministic methods, so a row
//! can assert the 1000 ms success window and the 5000 ms failure window without
//! sleeping.

use std::time::{Duration, Instant};

use super::super::core::SEGMENT_RESET;
use super::super::text::{extract_segments, truncate_to_width, visible_width};
use super::AltScreenRenderer;

/// How long a verified success flash stays on screen.
pub const FLASH_SUCCESS_MS: u64 = 1000;
/// How long an unverified or failed copy reason stays on screen.
pub const FLASH_ERROR_MS: u64 = 5000;
/// The most concurrent flash rows painted.
const FLASH_MAX: usize = 3;

/// One transient flash message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Flash {
    /// The message painted in the reverse-video pill.
    pub text: String,
    /// When the flash disappears.
    pub expires_at: Instant,
}

impl Flash {
    /// Whether this flash is still live at `now`.
    #[must_use]
    pub fn is_active(&self, now: Instant) -> bool {
        self.expires_at > now
    }
}

impl AltScreenRenderer {
    /// Queue a flash for `duration_ms` from the wall clock.
    pub fn flash(&mut self, text: impl Into<String>, duration_ms: u64) {
        self.flash_at(text, duration_ms, Instant::now());
    }

    /// Queue a flash against an injected clock.
    pub fn flash_at(&mut self, text: impl Into<String>, duration_ms: u64, now: Instant) {
        self.flashes.push(Flash {
            text: text.into(),
            expires_at: now + Duration::from_millis(duration_ms),
        });
        while self.flashes.len() > FLASH_MAX {
            self.flashes.remove(0);
        }
    }

    /// The queued flashes, oldest first.
    #[must_use]
    pub fn flashes(&self) -> &[Flash] {
        &self.flashes
    }

    /// Drop expired flashes at `now`; returns whether the queue changed.
    pub fn expire_flashes_at(&mut self, now: Instant) -> bool {
        let before = self.flashes.len();
        self.flashes.retain(|flash| flash.is_active(now));
        self.flashes.len() != before
    }

    /// Drop expired flashes against the wall clock.
    pub fn tick_flashes(&mut self, now: Instant) -> bool {
        self.expire_flashes_at(now)
    }

    /// The row-0 top-right reverse-video pills over the composed frame.
    pub(super) fn composite_flashes(&self, lines: &mut [String], width: u16, now: Instant) {
        if width == 0 {
            return;
        }
        let active: Vec<&Flash> = self
            .flashes
            .iter()
            .filter(|flash| flash.is_active(now))
            .collect();
        for (row, flash) in active.iter().enumerate() {
            let Some(line) = lines.get_mut(row) else {
                break;
            };
            let pill_text =
                truncate_to_width(&format!(" {} ", flash.text), width as usize, "", false);
            let pill_width = visible_width(&pill_text);
            if pill_width == 0 {
                continue;
            }
            let pill = format!("\x1b[7m{pill_text}\x1b[27m");
            let col = (width as usize).saturating_sub(pill_width);
            let (before, _, after, _) =
                extract_segments(line, col, col + pill_width, usize::MAX / 2, false);
            let before = format!(
                "{before}{}",
                " ".repeat(col.saturating_sub(visible_width(&before)))
            );
            *line = format!("{before}{SEGMENT_RESET}{pill}{SEGMENT_RESET}{after}");
        }
    }
}
