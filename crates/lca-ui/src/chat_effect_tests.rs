//! Rows for the working effect's cleanup and the headless fence (gh #407
//! §4.2).

use super::*;

fn open() -> EffectGate {
    EffectGate::open()
}

// Verifies: gh #407 §4.2 - no timer outlives its surface, asserted by effect:
// after submit, a mode exit, or a surface close, the effect's tick count stops
// advancing even when future time passes and the gate stays open. The assertion
// is on the count, not on a "running" flag.
#[test]
fn a_working_effect_stops_on_submit_mode_exit_and_close() {
    type Trigger = fn(&mut WorkingEffect);
    let t0 = Instant::now();
    let triggers: [(&str, Trigger); 3] = [
        ("submit", WorkingEffect::submit),
        ("mode exit", WorkingEffect::mode_exit),
        ("close", WorkingEffect::close),
    ];
    for (name, trigger) in triggers {
        let mut effect = WorkingEffect::new();
        effect.start(t0);
        assert!(
            effect.tick(t0 + WorkingEffect::new().interval(), open()),
            "the live effect advances before {name}"
        );
        let frozen = effect.ticks();
        trigger(&mut effect);
        for step in 2..=6u32 {
            let later = t0 + effect.interval() * step;
            assert!(
                !effect.tick(later, open()),
                "no tick after {name} at step {step}"
            );
        }
        assert_eq!(
            effect.ticks(),
            frozen,
            "the tick count is frozen after {name}"
        );
        assert!(!effect.is_running(), "the surface's timer is released");
    }
}

// Verifies: gh #407 §4.2 - the pulse bound is the shared constant, and a slow
// frame drops missed ticks rather than catching them up (one advance after a
// 3222-tick stall; the interval is the named 125 ms / 8-per-second bound).
#[test]
fn the_working_effect_is_bounded_by_the_named_pulse_constant() {
    use lca_tui::engine::effect::{MAX_PULSE_CHANGES_PER_SECOND, PULSE_INTERVAL};
    let effect = WorkingEffect::new();
    assert_eq!(effect.interval(), PULSE_INTERVAL);
    assert_eq!(
        PULSE_INTERVAL.as_millis() as u32,
        1000 / MAX_PULSE_CHANGES_PER_SECOND
    );

    let t0 = Instant::now();
    let mut effect = WorkingEffect::new();
    effect.start(t0);
    let stalled = t0 + PULSE_INTERVAL * 3;
    assert!(effect.tick(stalled, open()));
    assert_eq!(effect.ticks(), 1, "a 3-tick stall advances by one");
    assert!(!effect.tick(stalled + Duration::from_millis(1), open()));
    assert_eq!(effect.ticks(), 1, "and queues nothing behind it");
}

// Verifies: gh #407 §4.2 + §4.7 - the headless fence: a headless/print/JSON
// run installs no interface callback and never constructs the effect timer.
// The timer is polled only by the interactive `Chat::tick`; `lca-cli`'s
// headless and RPC paths do not name it, and the shared UI host's `is_mounted`
// answer is false when no redraw callback is installed.
#[test]
fn a_headless_run_mounts_no_effect_timer() {
    let host = lca_protocol::ui::SharedUiHost::default();
    assert!(
        !host.is_mounted(),
        "a headless host installs no interface redraw callback"
    );
    for (name, source) in [
        ("headless.rs", include_str!("../../lca-cli/src/headless.rs")),
        ("rpc.rs", include_str!("../../lca-cli/src/rpc.rs")),
    ] {
        assert!(
            !source.contains("WorkingEffect") && !source.contains("EffectTimer"),
            "{name} must not mount an effect timer"
        );
        assert!(
            !source.contains("separator.tick"),
            "{name} must not poll the working effect"
        );
    }
    assert!(
        include_str!("chat.rs").contains("separator.tick_at"),
        "the interactive tick is the one poll site for the working effect"
    );
    assert!(
        include_str!("separator.rs").contains("WorkingEffect"),
        "the separator is a real gated working surface"
    );
}
