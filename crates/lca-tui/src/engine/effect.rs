//! The animation-effect budget (gh #407 §4.2): one gated, drop-stall timer for
//! every live effect a surface mounts.
//!
//! # Why a budget at all
//!
//! A terminal that repaints a pulsing widget on every frame is a strobe: the
//! reader feels it in peripheral vision and a slow link turns it into a
//! backlog. The rules live here so a new effect cannot invent a third clock:
//!
//! 1. **Gated timers.** An [`EffectTimer`](crate::engine::effect::EffectTimer) advances only while its surface is
//!    mounted and visible ([`EffectGate`](crate::engine::effect::EffectGate)). A hidden/overlaid surface, a
//!    headless run (no interface mounts the timer at all), or a disposed
//!    surface (`finish`) leaves the tick count exactly where it was.
//! 2. **Glint, not strobe.** [`PULSE_INTERVAL`](crate::engine::effect::PULSE_INTERVAL) is 125 ms: the state changes at
//!    most [`MAX_PULSE_CHANGES_PER_SECOND`](crate::engine::effect::MAX_PULSE_CHANGES_PER_SECOND) (8) times a second, never once per
//!    16 ms render frame. The constant is derived from the per-second bound,
//!    so the number a test asserts and the number the timer uses are the same
//!    fact. (pi's pulse working indicator ticks at 120 ms; this is that rule
//!    rounded to an exact divisor of a second.)
//! 3. **Dropped frames, not a queue.** When a slow loop arrives late, the
//!    timer advances **once** and restarts its cadence from the frame that
//!    actually painted - missed intervals are dropped, so a stall cannot cause
//!    a burst of catch-up repaints.
//! 4. **No timer outlives its surface.** The caller disposes with
//!    [`EffectTimer::finish`](crate::engine::effect::EffectTimer::finish), which is idempotent and freezes the count; the
//!    dialogs' `finish()` (gh #407 §4.6) and the UI lease (gh #407 §4.7) call
//!    the same disposal shape rather than a third cleanup mechanism.
//!
//! Why the interval fits the frame budget: the scheduler coalesces background
//! repaints to one frame per [`FRAME_BUDGET`](crate::engine::effect::FRAME_BUDGET) (16 ms, 60 Hz,
//! `lca-ui::run_wake::MIN_RENDER_INTERVAL`). A pulse tick is 7.8x that floor,
//! so even the fastest live effect asks for at most ~6% of the frames the
//! renderer is allowed to paint, and a gated-off or finished timer asks for
//! none.

use std::time::{Duration, Instant};

/// The background render floor: 60 Hz (gh #370 flaw 3, `MIN_RENDER_INTERVAL`).
///
/// An effect tick slower than this stays inside the frame budget: it never
/// asks for more frames than the scheduler already permits.
pub const FRAME_BUDGET: Duration = Duration::from_millis(16);

/// The fastest live-effect pulse: 125 ms between state changes (8 per second).
///
/// Tied to [`MAX_PULSE_CHANGES_PER_SECOND`] by construction (1000 / 8 = 125).
/// A slower glint may use a longer interval; nothing may use a shorter one.
pub const PULSE_INTERVAL: Duration = Duration::from_millis(125);

/// The hard upper bound on state changes a live effect may make per second.
pub const MAX_PULSE_CHANGES_PER_SECOND: u32 = 8;

/// How many states a pulse cycles through (the frame a widget paints).
pub const PULSE_FRAMES: u64 = 8;

/// Whether an effect's surface is allowed to run right now.
///
/// Both flags are required: `mounted` is false when no interface exists
/// (headless/print/JSON) or the surface was never built; `visible` is false
/// when the surface is hidden behind an overlay or another tab.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct EffectGate {
    /// An interactive interface is mounted for this surface.
    pub mounted: bool,
    /// The surface is on screen (not hidden/overlaid).
    pub visible: bool,
}

impl EffectGate {
    /// Build a gate from the two facts.
    #[must_use]
    pub const fn new(mounted: bool, visible: bool) -> Self {
        EffectGate { mounted, visible }
    }

    /// A gate for an always-mounted surface (tests and simple hosts).
    #[must_use]
    pub const fn open() -> Self {
        EffectGate {
            mounted: true,
            visible: true,
        }
    }

    /// Whether the effect may advance.
    #[must_use]
    pub const fn is_open(self) -> bool {
        self.mounted && self.visible
    }
}

/// One effect's timer and tick count.
///
/// The timer is polled: LCA's loop already wakes on a 50 ms floor, so there is
/// no OS timer to leak. Creating one mounts no thread and touches no clock
/// until [`start`](Self::start) is called.
#[derive(Debug, Clone)]
pub struct EffectTimer {
    interval: Duration,
    running: bool,
    ticks: u64,
    last: Option<Instant>,
}

impl Default for EffectTimer {
    fn default() -> Self {
        Self::new()
    }
}

impl EffectTimer {
    /// A timer at the standard pulse interval ([`PULSE_INTERVAL`]).
    #[must_use]
    pub fn new() -> Self {
        Self::with_interval(PULSE_INTERVAL)
    }

    /// A timer at an explicit interval. A shorter interval is capped to
    /// [`PULSE_INTERVAL`] so no caller can strobe past the budget.
    #[must_use]
    pub fn with_interval(interval: Duration) -> Self {
        EffectTimer {
            interval: interval.max(PULSE_INTERVAL),
            running: false,
            ticks: 0,
            last: None,
        }
    }

    /// The effective interval after the budget cap.
    #[must_use]
    pub fn interval(&self) -> Duration {
        self.interval
    }

    /// Mount the effect at `now`: the first tick may advance one interval
    /// later, never immediately.
    pub fn start(&mut self, now: Instant) {
        self.running = true;
        self.last = Some(now);
    }

    /// Stop (or re-stop) the effect: idempotent cleanup for submit, mode exit
    /// and surface close. The tick count freezes where it was so a test can
    /// assert no further tick landed.
    pub fn finish(&mut self) {
        self.running = false;
        self.last = None;
    }

    /// Whether the surface still owns a live timer.
    #[must_use]
    pub fn is_running(&self) -> bool {
        self.running
    }

    /// The number of state changes the effect has made.
    #[must_use]
    pub fn ticks(&self) -> u64 {
        self.ticks
    }

    /// The current pulse frame (`0..PULSE_FRAMES`) for a widget to paint.
    #[must_use]
    pub fn frame(&self) -> u64 {
        self.ticks % PULSE_FRAMES
    }

    /// Advance one pulse state when the gate is open and the interval elapsed.
    ///
    /// Returns `true` only on the call that moved the state (the caller then
    /// requests a repaint). A closed gate arms a fresh interval on reopen; a
    /// late tick after a stall advances **one** state and drops the missed
    /// intervals instead of queueing them.
    pub fn tick(&mut self, now: Instant, gate: EffectGate) -> bool {
        if !self.running {
            return false;
        }
        if !gate.is_open() {
            self.last = None;
            return false;
        }
        let Some(last) = self.last else {
            self.last = Some(now);
            return false;
        };
        if now.saturating_duration_since(last) < self.interval {
            return false;
        }
        self.ticks = self.ticks.saturating_add(1);
        self.last = Some(now);
        true
    }
}

#[cfg(test)]
#[path = "effect_tests.rs"]
mod tests;
