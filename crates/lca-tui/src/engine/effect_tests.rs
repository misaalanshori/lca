//! Rows for the animation-effect budget (gh #407 §4.2).

use super::*;

fn open() -> EffectGate {
    EffectGate::open()
}

// Verifies: gh #407 §4.2 - a live effect is a slow, bounded pulse: it changes
// state at most `MAX_PULSE_CHANGES_PER_SECOND` times per second, never once
// per frame. The bound is asserted over a simulated 10-second run at 1 ms
// polling, because the defect is "every repaint advances the effect".
#[test]
fn a_pulse_changes_at_most_n_times_per_second() {
    let t0 = Instant::now();
    let mut timer = EffectTimer::new();
    timer.start(t0);
    let mut changes = 0u64;
    let mut last_frame = timer.frame();
    for ms in 1..=10_000u64 {
        let now = t0 + Duration::from_millis(ms);
        if timer.tick(now, open()) {
            changes += 1;
            let frame = timer.frame();
            assert_ne!(frame, last_frame, "a reported change moves the state");
            last_frame = frame;
        }
    }
    assert_eq!(
        PULSE_INTERVAL,
        Duration::from_millis(1000 / u64::from(MAX_PULSE_CHANGES_PER_SECOND)),
        "the tick constant and the per-second bound are the same fact"
    );
    assert!(
        changes <= u64::from(MAX_PULSE_CHANGES_PER_SECOND) * 10,
        "the pulse changed {changes} times in 10 s (bound {} per second)",
        MAX_PULSE_CHANGES_PER_SECOND
    );
    assert_eq!(timer.ticks(), changes);
    assert!(
        PULSE_INTERVAL >= FRAME_BUDGET,
        "the effect tick sits inside the 60 Hz frame budget ({FRAME_BUDGET:?})"
    );
}

// Verifies: gh #407 §4.2 - a terminal that cannot keep up degrades by dropping
// frames, not by queueing a backlog: after a three-interval stall the effect
// advances by exactly one state, and the next advance needs a fresh interval.
#[test]
fn a_slow_frame_drops_the_tick_instead_of_queueing() {
    let t0 = Instant::now();
    let mut timer = EffectTimer::new();
    timer.start(t0);
    let stalled = t0 + PULSE_INTERVAL * 3;
    assert!(
        timer.tick(stalled, open()),
        "the first tick after a stall advances"
    );
    assert_eq!(
        timer.ticks(),
        1,
        "three missed intervals are dropped, not queued"
    );
    assert!(
        !timer.tick(stalled + Duration::from_millis(1), open()),
        "no catch-up tick may fire immediately after"
    );
    assert_eq!(timer.ticks(), 1);
    assert!(
        timer.tick(stalled + PULSE_INTERVAL, open()),
        "the cadence resumes from the frame that actually painted"
    );
    assert_eq!(timer.ticks(), 2);
}

// Verifies: gh #407 §4.2 - a hidden/overlaid or unmounted surface advances no
// state: closing the gate freezes the tick count, and re-showing the surface
// re-arms the cadence instead of billing the hidden interval.
#[test]
fn a_hidden_or_unmounted_effect_never_advances() {
    let t0 = Instant::now();
    let mut timer = EffectTimer::new();
    timer.start(t0);
    for (mounted, visible) in [(false, true), (true, false), (false, false)] {
        let gate = EffectGate::new(mounted, visible);
        assert!(
            !timer.tick(t0 + PULSE_INTERVAL * 5, gate),
            "a closed gate never advances (mounted={mounted} visible={visible})"
        );
        assert_eq!(timer.ticks(), 0, "mounted={mounted} visible={visible}");
    }
    assert!(
        !timer.tick(t0 + PULSE_INTERVAL * 5, open()),
        "the first open tick after hiding re-arms the interval"
    );
    assert!(
        timer.tick(t0 + PULSE_INTERVAL * 6, open()),
        "then one interval later the pulse resumes"
    );
    assert_eq!(timer.ticks(), 1);
}

// Verifies: gh #407 §4.2 - `finish` is the idempotent cleanup the surfaces
// share: after it, time passing never moves the tick count, and a second
// finish changes nothing.
#[test]
fn finish_is_idempotent_and_freezes_the_tick_count() {
    let t0 = Instant::now();
    let mut timer = EffectTimer::new();
    timer.start(t0);
    assert!(timer.tick(t0 + PULSE_INTERVAL, open()));
    let frozen = timer.ticks();
    timer.finish();
    timer.finish();
    for n in 2..=8 {
        assert!(!timer.tick(t0 + PULSE_INTERVAL * n, open()));
    }
    assert_eq!(timer.ticks(), frozen, "no tick after finish");
    assert!(!timer.is_running());
}
