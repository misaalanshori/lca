//! The interface's live-effect surface (gh #407 §4.2): one gated timer whose
//! lifecycle is the surface's lifecycle.
//!
//! `WorkingEffect` is the lca-ui half of [`lca_tui::engine::effect`]: the
//! widget layer owns the pulse bound and the drop-stall rule, and this wrapper
//! owns the surface's cleanup contract. `submit`, `mode_exit` and `close` all
//! call the same idempotent [`EffectTimer::finish`] the dialogs' `finish()`
//! and the UI lease use (gh #407 §4.6/§4.7), so there is one disposal shape
//! rather than a third flag to forget. After any of them, the timer's tick
//! count is frozen - the row asserts the count, not a boolean.
//!
//! The timer is polled by the interface loop (`Chat::tick`), and only while
//! the surface is mounted and visible: headless/print/JSON never build a
//! `Chat` or run the loop, so no effect timer is ever mounted there.

use std::time::{Duration, Instant};

use lca_tui::engine::effect::{EffectGate, EffectTimer};

/// The gated animation timer one live surface owns.
#[derive(Debug, Clone)]
pub struct WorkingEffect {
    timer: EffectTimer,
}

impl Default for WorkingEffect {
    fn default() -> Self {
        Self::new()
    }
}

impl WorkingEffect {
    /// A live effect at the standard pulse interval.
    #[must_use]
    pub fn new() -> Self {
        WorkingEffect {
            timer: EffectTimer::new(),
        }
    }

    /// A live effect with an explicit interval (capped by the pulse budget).
    #[must_use]
    pub fn with_interval(interval: Duration) -> Self {
        WorkingEffect {
            timer: EffectTimer::with_interval(interval),
        }
    }

    /// The effective interval after the pulse cap.
    #[must_use]
    pub fn interval(&self) -> Duration {
        self.timer.interval()
    }

    /// Mount the surface at `now`.
    pub fn start(&mut self, now: Instant) {
        self.timer.start(now);
    }

    /// Idempotent disposal: freeze the tick count and release the timer.
    pub fn finish(&mut self) {
        self.timer.finish();
    }

    /// Reset to a fresh rest state (a new surface cycle starts at frame 0).
    pub fn reset(&mut self) {
        self.timer = EffectTimer::with_interval(self.timer.interval());
    }

    /// Whether the surface's timer is live.
    #[must_use]
    pub fn is_running(&self) -> bool {
        self.timer.is_running()
    }

    /// The number of state changes made so far.
    #[must_use]
    pub fn ticks(&self) -> u64 {
        self.timer.ticks()
    }

    /// The current pulse frame.
    #[must_use]
    pub fn frame(&self) -> u64 {
        self.timer.frame()
    }

    /// Poll one tick, gated by the surface's mounted/visible facts.
    pub fn tick(&mut self, now: Instant, gate: EffectGate) -> bool {
        self.timer.tick(now, gate)
    }

    /// Cleanup on the composer's submit: the surface no longer exists.
    pub fn submit(&mut self) {
        self.finish();
    }

    /// Cleanup on a mode exit (a modal editor's insert -> normal / an effect
    /// mode ending): the mode's effect is no longer the one on screen.
    pub fn mode_exit(&mut self) {
        self.finish();
    }

    /// Cleanup on surface close (the dialog/modal teardown path).
    pub fn close(&mut self) {
        self.finish();
    }
}

#[cfg(test)]
#[path = "chat_effect_tests.rs"]
mod tests;
