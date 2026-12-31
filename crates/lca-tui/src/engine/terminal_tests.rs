//! `ProcessTerminal` in-module rows, split from `terminal.rs` under the
//! workspace's 1,200-line ceiling (gate 11). Behaviour unchanged.

use super::*;
use crate::engine::stdin_buffer::StdinEvent;

#[test]
fn restart_clears_the_shutdown_flag() {
    // The external editor stops and restarts the terminal; without a
    // reset the new reader thread sees the old shutdown flag and dies.
    let mut term = ProcessTerminal::new();
    term.start(Box::new(|_| {}), Box::new(|| {}));
    term.stop();
    assert!(term.shared.shutdown.load(Ordering::SeqCst));
    term.start(Box::new(|_| {}), Box::new(|| {}));
    assert!(!term.shared.shutdown.load(Ordering::SeqCst));
    term.stop();
}

// ---- gh #369: the OSC 9;4 progress keepalive ----

/// A recorder that stands in for stdout, so the keepalive can be driven
/// without a real terminal and asserted byte for byte.
struct Recorder(Arc<Mutex<Vec<String>>>);
impl Recorder {
    fn new() -> Self {
        Self(Arc::new(Mutex::new(Vec::new())))
    }
    fn writes(&self) -> Vec<String> {
        self.0.lock().expect("recorder").clone()
    }
    fn take(&self) -> Vec<String> {
        std::mem::take(&mut *self.0.lock().expect("recorder"))
    }
}

impl ProgressGate for Recorder {
    fn write_progress_active(&self) {
        self.0
            .lock()
            .expect("recorder")
            .push(PROGRESS_ACTIVE.to_string());
    }
    fn write_progress_clear(&self) {
        self.0
            .lock()
            .expect("recorder")
            .push(PROGRESS_CLEAR.to_string());
    }
}

// Verifies: gh #369 - the defect. A turn longer than a terminal's
// 10-15 s watchdog used to lose its taskbar spinner, because
// `set_progress(true)` wrote `OSC 9;4;3` exactly once. The keepalive
// re-emits it once per `PROGRESS_KEEPALIVE_MS` for as long as the
// indicator is active, and the clock is injectable so this asserts the
// cadence without sleeping.
#[test]
fn the_keepalive_re_emits_while_progress_is_active() {
    let gate = Recorder::new();
    let mut keepalive = ProgressKeepalive::new();
    let mut now = Instant::now();
    keepalive.set_progress(&gate, true, now);
    assert_eq!(gate.take(), vec![PROGRESS_ACTIVE.to_string()], "immediate");

    // Half a window: nothing yet (the emulator's watchdog is far longer,
    // so a redundant write here would be noise).
    now += PROGRESS_KEEPALIVE_MS / 2;
    keepalive.tick(&gate, now);
    assert!(gate.take().is_empty(), "no early re-emit");

    // A full window: exactly one re-emit.
    now += PROGRESS_KEEPALIVE_MS / 2;
    keepalive.tick(&gate, now);
    assert_eq!(gate.take(), vec![PROGRESS_ACTIVE.to_string()]);

    // A long turn keeps refreshing, one per window and no more.
    for _ in 0..3 {
        now += PROGRESS_KEEPALIVE_MS;
        keepalive.tick(&gate, now);
    }
    assert_eq!(
        gate.take(),
        vec![PROGRESS_ACTIVE.to_string(); 3],
        "one re-emit per window, never a burst"
    );
}

// Verifies: gh #369 - the house rule that an idle interface never
// repaints. Once the indicator is off the keepalive must go silent, or
// a finished turn leaves the taskbar spinner running forever.
#[test]
fn the_keepalive_is_silent_once_progress_stops() {
    let gate = Recorder::new();
    let mut keepalive = ProgressKeepalive::new();
    let mut now = Instant::now();
    keepalive.set_progress(&gate, true, now);
    gate.take();
    keepalive.set_progress(&gate, false, now);
    assert_eq!(
        gate.take(),
        vec![PROGRESS_CLEAR.to_string()],
        "clearing writes once"
    );
    for _ in 0..5 {
        now += PROGRESS_KEEPALIVE_MS;
        keepalive.tick(&gate, now);
    }
    assert!(
        gate.writes().is_empty(),
        "an idle interface writes nothing: {:?}",
        gate.writes()
    );
}

// Verifies: gh #369 - `set_progress(true)` twice (a new turn while one
// is already running) does not restart the clock, so the cadence stays
// steady instead of drifting toward a burst.
#[test]
fn re_arming_keeps_the_cadence() {
    let gate = Recorder::new();
    let mut keepalive = ProgressKeepalive::new();
    let mut now = Instant::now();
    keepalive.set_progress(&gate, true, now);
    gate.take();
    now += PROGRESS_KEEPALIVE_MS / 2;
    keepalive.set_progress(&gate, true, now);
    assert!(gate.take().is_empty(), "a re-arm is not a re-emit");
    now += PROGRESS_KEEPALIVE_MS / 2;
    keepalive.tick(&gate, now);
    assert_eq!(
        gate.take(),
        vec![PROGRESS_ACTIVE.to_string()],
        "the original window still fires"
    );
}

// Verifies: gh #369 - the 1000 ms keepalive re-emits the active `OSC 9;4;3`
// every second and goes silent after clear/stop, asserted on the raw bytes
// with an injected clock (no sleep, no new thread).
#[test]
fn progress_keepalive_reemits_active_every_second_and_stops_when_cleared() {
    let gate = Recorder::new();
    let mut keepalive = ProgressKeepalive::new();
    let mut now = Instant::now();

    keepalive.set_progress(&gate, true, now);
    assert_eq!(
        gate.take(),
        vec![PROGRESS_ACTIVE.to_string()],
        "arming emits the raw active bytes immediately"
    );

    now += PROGRESS_KEEPALIVE_MS;
    keepalive.tick(&gate, now);
    assert_eq!(
        gate.take(),
        vec![PROGRESS_ACTIVE.to_string()],
        "one full window re-emits once"
    );

    now += PROGRESS_KEEPALIVE_MS;
    keepalive.tick(&gate, now);
    assert_eq!(
        gate.take(),
        vec![PROGRESS_ACTIVE.to_string()],
        "and every second after that, no burst"
    );

    // Clearing writes the clear bytes once and stops the keepalive: far past
    // the window, an idle interface writes nothing.
    keepalive.set_progress(&gate, false, now);
    assert_eq!(
        gate.take(),
        vec![PROGRESS_CLEAR.to_string()],
        "clearing emits the raw clear bytes immediately"
    );
    for _ in 0..5 {
        now += PROGRESS_KEEPALIVE_MS;
        keepalive.tick(&gate, now);
    }
    assert!(
        gate.writes().is_empty(),
        "after clear the keepalive is silent"
    );
    assert_eq!(PROGRESS_ACTIVE, "\x1b]9;4;3\x07");
    assert_eq!(PROGRESS_CLEAR, "\x1b]9;4;0\x07");
}

// Verifies: gh #369 - the keepalive's two byte sequences are the ones
// the terminal emulators document, so the emitters cannot drift from
// the protocol. (Guards against a future refactor respelling them.)
#[test]
fn the_progress_bytes_are_the_documented_sequences() {
    assert_eq!(PROGRESS_ACTIVE, "\x1b]9;4;3\x07");
    assert_eq!(PROGRESS_CLEAR, "\x1b]9;4;0\x07");
    assert_eq!(PROGRESS_KEEPALIVE_MS, Duration::from_millis(1000));
}

// Verifies: gh #369 - `tick` before any `set_progress(true)` is a
// no-op, so a loop that ticks unconditionally stays quiet at startup.
#[test]
fn ticking_before_arming_writes_nothing() {
    let gate = Recorder::new();
    let mut keepalive = ProgressKeepalive::new();
    let now = Instant::now();
    for _ in 0..5 {
        keepalive.tick(&gate, now + PROGRESS_KEEPALIVE_MS * 5);
    }
    assert!(gate.writes().is_empty(), "never armed, never writes");
}

#[test]
fn negotiation_replies_parse() {
    assert_eq!(
        parse_negotiation("\x1b[?7u"),
        Some(Negotiation::KittyFlags(7))
    );
    assert_eq!(
        parse_negotiation("\x1b[?0u"),
        Some(Negotiation::KittyFlags(0))
    );
    assert_eq!(
        parse_negotiation("\x1b[?62;1;2c"),
        Some(Negotiation::DeviceAttributes)
    );
    assert_eq!(parse_negotiation("\x1b[A"), None);
}

#[test]
fn fake_terminal_routes_input_and_output() {
    let mut term = FakeTerminal::new(80, 24);
    let got = Arc::new(Mutex::new(Vec::<String>::new()));
    let sink = got.clone();
    term.start(
        Box::new(move |s| sink.lock().unwrap().push(s)),
        Box::new(|| {}),
    );
    term.feed("\x1b[Ax");
    term.write("hello");
    assert_eq!(
        *got.lock().unwrap(),
        vec!["\x1b[A".to_string(), "x".to_string()]
    );
    assert_eq!(term.take_output(), "hello");
}

// Verifies: gh #213 - OSC 7501 traffic never reaches input, and
// status reports encode to exact bytes on the fake terminal.
#[test]
fn fake_terminal_swallows_program_status_traffic() {
    let mut term = FakeTerminal::new(80, 24);
    let got = Arc::new(Mutex::new(Vec::<String>::new()));
    let sink = got.clone();
    term.start(
        Box::new(move |s| sink.lock().unwrap().push(s)),
        Box::new(|| {}),
    );
    term.feed("\x1b]7501;?\x1b\\x");
    assert_eq!(*got.lock().unwrap(), vec!["x".to_string()]);
    term.set_program_status(ProgramState::Working);
    term.set_program_status(ProgramState::Clear);
    assert_eq!(
        term.take_output(),
        "\x1b]7501;state=working:app=lca\x1b\\\x1b]7501;state=clear\x1b\\"
    );
}

#[test]
#[allow(unsafe_code)] // SAFETY: single-threaded test process; restored immediately
fn escape_timeout_is_env_overridable() {
    unsafe { std::env::set_var("PI_TUI_ESC_TIMEOUT", "42") };
    assert_eq!(resolve_escape_timeout_ms(), 42);
    unsafe { std::env::remove_var("PI_TUI_ESC_TIMEOUT") };
}

// Verifies: R8(a) - pi's adaptive lone-ESC window. The SSH branch is
// exercised through the extracted decision, because a test that mutates
// `SSH_CONNECTION` would race every other env-sensitive test in the
// workspace.
#[test]
fn the_escape_window_adapts_to_the_transport() {
    assert_eq!(
        escape_timeout_for(None, false),
        DEFAULT_ESCAPE_TIMEOUT_MS,
        "localhost keeps pi's 10 ms window"
    );
    assert_eq!(
        escape_timeout_for(None, true),
        DEFAULT_SSH_ESCAPE_TIMEOUT_MS,
        "SSH raises it to 100 ms: latency lets ESC+char straddle packets"
    );
    assert_eq!(
        escape_timeout_for(Some(42), true),
        42,
        "the env override wins over the transport"
    );
    assert_eq!(
        escape_timeout_for(Some(0), true),
        DEFAULT_SSH_ESCAPE_TIMEOUT_MS,
        "a zero override is ignored, not adopted"
    );
}

// Verifies: R8(c) - the never-swap-a-layer rule. Exactly one key
// disambiguation layer is ever active: DA starts `modifyOtherKeys`, a
// later Kitty answer retires it, and a repeated reply changes nothing.
#[test]
fn the_negotiation_keeps_exactly_one_key_layer_active() {
    let term = ProcessTerminal::new();
    let shared = &term.shared;
    let mut out: Vec<String> = Vec::new();

    // DA arrives first: the terminal does not speak Kitty, so the
    // fallback layer starts. Sentinel, not a timeout.
    assert!(
        apply_negotiation(shared, "\x1b[?62;1;2c", &mut |s| out.push(s.to_string())),
        "DA is consumed"
    );
    assert!(shared.modify_other_keys.load(Ordering::SeqCst));
    assert!(!shared.kitty.load(Ordering::SeqCst));
    assert_eq!(out, vec!["\x1b[>4;2m".to_string()]);

    // A repeated DA adds nothing (the layer is already the active one).
    assert!(apply_negotiation(shared, "\x1b[?62;1;2c", &mut |s| out.push(s.to_string())));
    assert_eq!(out.len(), 1, "no second enable is emitted");

    // A Kitty answer retires modifyOtherKeys and starts Kitty: never both.
    assert!(apply_negotiation(shared, "\x1b[?7u", &mut |s| out.push(s.to_string())));
    assert!(shared.kitty.load(Ordering::SeqCst));
    assert!(
        !shared.modify_other_keys.load(Ordering::SeqCst),
        "the Kitty layer retired the fallback"
    );
    assert_eq!(out.last().map(String::as_str), Some("\x1b[>4;0m"));
    // Gh #323 defect 2: the *terminal's* cell is what the matcher reads, so that
    // is what must follow - the process-global flag is no longer written by a real
    // terminal, because writing it is how one pane's negotiation used to change
    // another pane's key interpretation.
    assert!(
        term.kitty_state()
            .is_some_and(|cell| cell.load(Ordering::SeqCst)),
        "the terminal's own Kitty cell follows the negotiation"
    );
    assert!(
        !crate::engine::keys::is_kitty_protocol_active(),
        "and the process-ambient flag is deliberately left alone"
    );

    // Kitty arrives first elsewhere (no prior DA): it starts directly
    // and never enables the fallback.
    let term = ProcessTerminal::new();
    let shared = &term.shared;
    let mut out: Vec<String> = Vec::new();
    assert!(apply_negotiation(shared, "\x1b[?1u", &mut |s| out.push(s.to_string())));
    assert!(shared.kitty.load(Ordering::SeqCst));
    assert!(!shared.modify_other_keys.load(Ordering::SeqCst));
    assert!(
        out.is_empty(),
        "the enable sequence is write-free when it is already off"
    );
    // No process-wide flag to restore: gh #323 defect 2 moved the terminal's state
    // into its own cell, so this row cannot leave anything behind for a parallel row
    // to observe. That cleanup line is why the old flag raced.
}

/// An environment reader over a fixed map: `[(key, value), ...]`.
/// `+ use<>` keeps the argument's lifetime out of the return type: the
/// closure owns its copy of the map (edition-2024 RPIT would otherwise
/// capture it and outlive the caller's temporary array).
fn env_of(pairs: &[(&str, &str)]) -> impl Fn(&str) -> Option<String> + use<> {
    let map: std::collections::HashMap<String, String> = pairs
        .iter()
        .map(|(k, v)| ((*k).to_string(), (*v).to_string()))
        .collect();
    move |key| map.get(key).cloned()
}

// Verifies: M2 - pi's capability ladder (terminal-image.ts), the probe
// included, decides between OSC 8 and the `text (url)` fallback.
#[test]
fn the_hyperlink_ladder_matches_pis() {
    // Unknown terminal: off, so a URL never vanishes from the screen.
    let term = env_of(&[("TERM", "xterm-256color")]);
    assert!(!detect_hyperlinks_with(|| false, term));

    // screen never forwards OSC 8.
    let term = env_of(&[("TERM", "screen-256color")]);
    assert!(!detect_hyperlinks_with(
        || panic!("no tmux under screen"),
        term
    ));

    // Known-capable terminals answer on their own environment marker.
    for key in [
        "KITTY_WINDOW_ID",
        "GHOSTTY_RESOURCES_DIR",
        "WEZTERM_PANE",
        "WARP_SESSION_ID",
        "ITERM_SESSION_ID",
        "WT_SESSION",
    ] {
        let term = env_of(&[("TERM", "xterm-256color"), (key, "1")]);
        assert!(detect_hyperlinks_with(|| false, term), "{key} is capable");
    }

    let term = env_of(&[("TERM", "xterm-256color"), ("TERM_PROGRAM", "alacritty")]);
    assert!(detect_hyperlinks_with(|| false, term));

    let term = env_of(&[
        ("TERM", "xterm-256color"),
        ("TERMINAL_EMULATOR", "jetbrains-jediterm"),
    ]);
    assert!(
        !detect_hyperlinks_with(|| false, term),
        "JetBrains' IDE terminal is off"
    );
}

// Verifies: M2 - under tmux the client's own `client_termfeatures`
// decides (pi's probeTmuxHyperlinks), not a blanket no.
#[test]
fn under_tmux_the_client_probe_decides() {
    let tmux = env_of(&[
        ("TERM", "xterm-256color"),
        ("TMUX", "/tmp/tmux-1000/default,1,0"),
    ]);
    assert!(
        detect_hyperlinks_with(|| true, tmux),
        "a forwarding client turns it on"
    );
    let tmux = env_of(&[
        ("TERM", "xterm-256color"),
        ("TMUX", "/tmp/tmux-1000/default,1,0"),
    ]);
    assert!(
        !detect_hyperlinks_with(|| false, tmux),
        "a non-forwarding client keeps it off"
    );
}

// Verifies: M2 - LCA_HYPERLINKS mirrors PI_HYPERLINKS: the override
// wins over detection (the receipt path under tmux).
#[test]
fn the_hyperlinks_override_wins_over_detection() {
    let off = env_of(&[
        ("TERM", "xterm-256color"),
        ("LCA_HYPERLINKS", "0"),
        ("KITTY_WINDOW_ID", "1"),
    ]);
    assert!(
        !detect_hyperlinks_with(|| true, off),
        "0 forces the fallback"
    );
    let on = env_of(&[("TERM", "xterm-256color"), ("LCA_HYPERLINKS", "1")]);
    assert!(detect_hyperlinks_with(|| false, on), "1 forces OSC 8");
    let junk = env_of(&[("TERM", "xterm-256color"), ("LCA_HYPERLINKS", "yes-please")]);
    assert!(
        !detect_hyperlinks_with(|| false, junk),
        "only 1|0 count as an override"
    );
}

// Verifies: gh #33 - the drop leaves the alternate screen only while it
// is still active. A second `?1049l` restores the cursor the switch
// saved (the top-left) and undoes the exit park, which is what put the
// shell prompt back on the transcript in fullscreen mode.
#[test]
fn the_drop_leaves_the_alt_screen_only_while_it_is_active() {
    let active = teardown_sequence(true);
    assert!(active.contains("\x1b[?1049l"), "{active:?}");
    assert!(active.ends_with("\x1b[?7h\x1b[?25h"), "{active:?}");

    let gone = teardown_sequence(false);
    assert!(
        !gone.contains("1049"),
        "no screen switch once the teardown has run: {gone:?}"
    );
    assert!(gone.ends_with("\x1b[?7h\x1b[?25h"), "{gone:?}");
    for seq in ["\x1b[?1000l", "\x1b[?1002l", "\x1b[?1003l", "\x1b[?1006l"] {
        assert!(gone.contains(seq), "mouse tracking is always off: {gone:?}");
    }
}

// Verifies: gh #374 gap 2 - the crash/panic teardown also stops focus reporting.
//
// The renderer's leave writes `?1004l` on an orderly exit; a **drop** is the
// path where the renderer never ran, so the reporting it turned on would survive
// into a shell prompt that reads `ESC [ O` as typing. Asserted separately from
// the mouse modes above because it is the one mode the alt screen requests that
// a shell has no business receiving.
#[test]
fn the_drop_also_stops_focus_reporting() {
    for in_alt in [true, false] {
        let out = teardown_sequence(in_alt);
        assert!(
            out.contains("\x1b[?1004l"),
            "focus reporting is turned off whatever the screen: {out:?}"
        );
        assert!(
            !out.contains("\x1b[?1004h"),
            "and the teardown never turns it on: {out:?}"
        );
    }
}

// Verifies: gh #33 - the flag the drop reads is folded from the
// renderers' own sequences, so it tracks the screen rather than a
// separate bookkeeping call.
#[test]
fn the_screen_switch_sequences_fold_into_the_drop_flag() {
    let mut term = ProcessTerminal::new();
    assert!(
        !term.in_alt_screen,
        "a fresh terminal is on the main screen"
    );

    term.write("\x1b[?1049h\x1b[?7l\x1b[2J\x1b[H\x1b[?25l");
    assert!(term.in_alt_screen, "enter switches the flag on");

    term.write("\x1b[?1000l\x1b[?1002l\x1b[?1003l\x1b[?1006l\x1b[?1049l\r\n\x1b[?7h\x1b[?25h");
    assert!(
        !term.in_alt_screen,
        "the renderer's leave switches it off, so the drop has nothing to undo"
    );
}

// ---------------------------------------------------------------------------
// gh #399: whether half-block glyph art renders (Apple_Terminal's rule)
// ---------------------------------------------------------------------------

#[test]
fn apple_terminal_is_the_platform_and_the_program_name_together() {
    // pi's rule is a *pair* (`terminal.ts:44`). Each half alone is the guess
    // this row exists to forbid: a Linux terminal can export Apple's name, and
    // a Mac can be running something else entirely.
    let mac = env_of(&[("TERM_PROGRAM", "Apple_Terminal")]);
    assert!(
        detect_apple_terminal(true, mac),
        "macOS + Apple_Terminal is the terminal pi measured"
    );

    let linux_claiming_the_name = env_of(&[("TERM_PROGRAM", "Apple_Terminal")]);
    assert!(
        !detect_apple_terminal(false, linux_claiming_the_name),
        "the name alone does not make it Apple's Terminal - half blocks render fine elsewhere"
    );

    let mac_elsewhere = env_of(&[("TERM_PROGRAM", "iTerm.app")]);
    assert!(
        !detect_apple_terminal(true, mac_elsewhere),
        "iTerm handles half blocks; only Apple_Terminal has the gap bug"
    );

    let mac_unset = env_of(&[]);
    assert!(
        !detect_apple_terminal(true, mac_unset),
        "an unset TERM_PROGRAM is unknown, not Apple's Terminal"
    );
}

#[test]
fn the_half_block_answer_can_be_forced_for_a_receipt() {
    // The fallback has to be demonstrable on a machine that is not a Mac, the
    // same way `LCA_HYPERLINKS` lets a receipt capture OSC 8 under tmux.
    let forced_off = env_of(&[("LCA_HALF_BLOCKS", "0")]);
    assert!(
        detect_apple_terminal(false, forced_off),
        "0 forces the fallback on any platform"
    );

    let forced_on = env_of(&[("LCA_HALF_BLOCKS", "1"), ("TERM_PROGRAM", "Apple_Terminal")]);
    assert!(
        !detect_apple_terminal(true, forced_on),
        "1 keeps half blocks even where the rule would fall back"
    );

    // Anything other than `0`/`1` is not an override, like `LCA_HYPERLINKS`.
    let other = env_of(&[
        ("LCA_HALF_BLOCKS", "yes"),
        ("TERM_PROGRAM", "Apple_Terminal"),
    ]);
    assert!(
        detect_apple_terminal(true, other),
        "a value that is not 0 or 1 does not count as an override"
    );
}

// Verifies: gh #379 gap 1 - the DA1 answer must reach the interface **as well as**
// being consumed by the key-layer negotiation. It is the sentinel that closes the
// startup colour query, and the negotiation layer swallowing it entirely made
// `close_theme_query` unreachable on a real terminal: the query window never shut,
// so every stray `OSC 11` printed later by a child process was applied forever.
//
// Found by driving a real pane: an injected `ESC [?1;2c` never appeared in the
// interface's input at all, while a following keystroke did.
#[test]
fn a_device_attributes_answer_reaches_the_interface_too() {
    use std::sync::mpsc;

    let term = ProcessTerminal::new();
    let shared = &term.shared;
    let (tx, rx) = mpsc::channel::<String>();
    *shared.input.lock().unwrap_or_else(|p| p.into_inner()) = Box::new(move |seq: String| {
        let _ = tx.send(seq);
    });

    let mut out: Vec<String> = Vec::new();
    assert!(
        dispatch(shared, StdinEvent::Data("\x1b[?1;2c".into()), &mut |s| out
            .push(s.to_string())),
        "the answer is still consumed by the negotiation layer"
    );
    assert_eq!(
        rx.try_recv().ok().as_deref(),
        Some("\x1b[?1;2c"),
        "and forwarded, so the theme's query can close"
    );

    // A Kitty answer is **not** the sentinel and must not be forwarded: its only
    // consumer is the negotiation layer, and forwarding it would type `ESC[?7u`.
    assert!(dispatch(
        shared,
        StdinEvent::Data("\x1b[?7u".into()),
        &mut |s| out.push(s.to_string())
    ));
    assert!(
        rx.try_recv().is_err(),
        "a Kitty flags answer is negotiation only, not input"
    );

    // Ordinary keys still reach the interface, unchanged.
    assert!(!dispatch(shared, StdinEvent::Data("a".into()), &mut |s| {
        out.push(s.to_string())
    }));
    assert_eq!(rx.try_recv().ok().as_deref(), Some("a"));
}

// ---- gh #522: a handoff resume adopts the size the tty has now ----

/// A resize that lands while a child owns the tty (the `$EDITOR` handoff, an
/// interactive `!`, a suspend) is seen by nobody: the reader thread does not exist
/// while `stop`ped, and the restart seeds its baseline from the size it finds. So
/// `start` must re-derive the frame's size itself, or the next frame is composed at
/// the width recorded before the handoff.
///
/// Measured in a real pane before the fix: 140-column caps painted into a 60-column
/// terminal, 3 trials of 3. This row pins the rule without a tty, through the same
/// `adopt_size` the product calls.
#[test]
fn a_resumed_terminal_adopts_the_size_the_tty_has_now() {
    let term = ProcessTerminal::new();
    let shared = &term.shared;
    // What the interface recorded before the handoff, and what the tty says after.
    shared.cols.store(140, Ordering::SeqCst);
    shared.rows.store(30, Ordering::SeqCst);

    let fired = Arc::new(AtomicBool::new(false));
    let signal = Arc::clone(&fired);
    *shared.resize.lock().unwrap_or_else(|p| p.into_inner()) =
        Box::new(move || signal.store(true, Ordering::SeqCst));

    term.adopt_size((60, 28));
    assert_eq!(
        (
            shared.cols.load(Ordering::SeqCst),
            shared.rows.load(Ordering::SeqCst)
        ),
        (60, 28),
        "the size is re-derived from the tty, not remembered"
    );
    assert!(
        fired.load(Ordering::SeqCst),
        "and the loop is told, so the next frame is tier 2 rather than a tick later"
    );

    // A resume that finds the same size must stay quiet: a spurious notification
    // would make every `$EDITOR` exit repaint the whole frame for nothing.
    fired.store(false, Ordering::SeqCst);
    term.adopt_size((60, 28));
    assert!(!fired.load(Ordering::SeqCst), "no change, no notification");
}

/// The reader's own baseline must not swallow the change `start` just adopted.
///
/// `reader_loop` seeds `last_size` from `sys::terminal_size()` and only fires when
/// that *differs* later. `adopt_size` has already stored the new size, so the reader
/// agrees with it from its first iteration and cannot fire a second, redundant
/// notification - the frame is repainted once, by the loop's resize arm.
#[test]
fn adopting_the_size_before_the_reader_starts_does_not_double_notify() {
    let term = ProcessTerminal::new();
    let shared = &term.shared;
    shared.cols.store(140, Ordering::SeqCst);
    shared.rows.store(30, Ordering::SeqCst);
    let count = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let hits = Arc::clone(&count);
    *shared.resize.lock().unwrap_or_else(|p| p.into_inner()) = Box::new(move || {
        hits.fetch_add(1, Ordering::SeqCst);
    });

    term.adopt_size((60, 28));
    assert_eq!(count.load(Ordering::SeqCst), 1, "exactly one notification");
    // A second call with the same size is the reader's own steady state.
    term.adopt_size((60, 28));
    assert_eq!(
        count.load(Ordering::SeqCst),
        1,
        "a reader that finds the size it already has reports nothing"
    );
}

// ---- gh #403 gap 4: the writer is synchronous, which is why there is no
// ---- clear-flush barrier between "stacked TUIs" in this tree.

// Verifies: gh #403 gap 4 (item 4 of the audit) - **every write reaches the
// terminal before the call returns.**
//
// pi needs a 25 ms sleep between a startup TUI's clear and the main TUI's first
// draw (`packages/coding-agent/src/cli/startup-ui.ts:140-144`: `ui.clear();
// ui.requestRender(); await sleep(25)`) because its writer queues a render and
// returns, so the second TUI can draw into a screen the first has not finished
// clearing. LCA has no queued writer: `raw_write` is one synchronous
// `write_all` + `flush`, and every sequence in the process goes through it. So
// the property that sleep buys - "the next writer sees the previous flush" - is
// structural here, and a barrier would only add latency.
//
// The row is structural because the claim is about the shape of the one
// function (there is no flush to observe from a fake terminal, and stdout is the
// test harness's). It pins the *order* inside `raw_write`, which is the whole
// contract: the hangup gate first (a dead tty must not be written), then the
// bytes, then the flush.
#[test]
fn the_writer_flushes_every_write_behind_one_gate() {
    let source = std::fs::read_to_string(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/src/engine/terminal.rs"
    ))
    .expect("terminal.rs is readable");
    let start = source
        .find("fn raw_write(&mut self, data: &str) {")
        .expect("raw_write exists: the one writer every sequence passes");
    let body = &source[start..];
    let end = body.find("\n    }\n").expect("raw_write has a body");
    let body = &body[..end];

    let gate = body
        .find("hangup.load")
        .expect("the dead-terminal gate is the first thing in the writer");
    let write = body.find("write_all").expect("the writer writes the bytes");
    let flush = body
        .find("flush()")
        .expect("and flushes them before returning");
    assert!(
        gate < write && write < flush,
        "the order is gate -> write -> flush: a dead tty is never written, and a \
         live one has the bytes on the wire before the caller continues"
    );
    // One writer, not two: the public `write` funnels into it rather than
    // writing itself, so the gate and the flush cannot be bypassed.
    assert!(
        source.contains("self.raw_write(data);"),
        "Terminal::write funnels into the one writer"
    );
}

// ---- gh #366: Kitty release events are dropped, OSC 7501 desired state replays ----

/// A terminal's shared state wired to a channel that receives forwarded input.
fn shared_with_input() -> (ProcessTerminal, std::sync::mpsc::Receiver<String>) {
    let term = ProcessTerminal::new();
    let (tx, rx) = std::sync::mpsc::channel::<String>();
    *term.shared.input.lock().unwrap_or_else(|p| p.into_inner()) = Box::new(move |seq: String| {
        let _ = tx.send(seq);
    });
    (term, rx)
}

// Verifies: gh #366 gap 1 - Kitty `:3` release sequences are consumed before
// input, while press/repeat forms and bracketed paste content still reach the
// interface.
#[test]
fn kitty_releases_never_reach_input_while_presses_repeats_and_pastes_do() {
    let (term, rx) = shared_with_input();
    let shared = &term.shared;
    let mut out = Vec::new();
    for release in [
        "\x1b[99;5:3u",
        "\x1b[97;1:3u",
        "\x1b[1;1:3B",
        "\x1b[3;1:3~",
        "\x1b[1;1:3E",
        "\x1b[1;1:3P",
        "\x1b[1;1:3Q",
        "\x1b[1;1:3S",
    ] {
        assert!(
            dispatch(shared, StdinEvent::Data(release.into()), &mut |s| out
                .push(s.to_string())),
            "{release} is consumed as a release"
        );
    }
    assert!(
        rx.try_recv().is_err(),
        "no release reached the interface: {:?}",
        rx.try_iter().collect::<Vec<_>>()
    );
    for press_or_repeat in ["\x1b[99;5u", "\x1b[97;1u", "\x1b[97;1:2u"] {
        assert!(
            !dispatch(shared, StdinEvent::Data(press_or_repeat.into()), &mut |s| {
                out.push(s.to_string())
            }),
            "{press_or_repeat} is forwarded as input"
        );
        assert_eq!(rx.try_recv().ok().as_deref(), Some(press_or_repeat));
    }
    assert!(
        !dispatch(
            shared,
            StdinEvent::Paste("a :3u shape in paste".into()),
            &mut |s| out.push(s.to_string())
        ),
        "a paste is forwarded"
    );
    assert_eq!(
        rx.try_recv().ok().as_deref(),
        Some("\x1b[200~a :3u shape in paste\x1b[201~"),
        "the paste survives with its content"
    );
    assert!(
        !crate::engine::keys::is_key_release("\x1b[200~90:62:3F:A5\x1b[201~"),
        "the release sniffer vetoes bracketed paste too"
    );
}

// Verifies: gh #366 gap 2 - an idle state set before the OSC 7501 support
// reply is cached and written the instant the reply arrives, exactly once.
#[test]
fn program_status_set_before_the_reply_is_replayed_once() {
    let (mut term, rx) = shared_with_input();
    term.set_program_status(ProgramState::Idle);
    let shared = &term.shared;
    let mut out = Vec::new();
    assert!(dispatch(
        shared,
        StdinEvent::Data("\x1b]7501;?\x1b\\".into()),
        &mut |s| out.push(s.to_string())
    ));
    assert_eq!(
        out,
        vec!["\x1b]7501;state=idle:app=lca\x1b\\".to_string()],
        "the stored idle is replayed on the support reply"
    );
    assert!(
        rx.try_recv().is_err(),
        "the reply is negotiation, not input"
    );
    out.clear();
    assert!(dispatch(
        shared,
        StdinEvent::Data("\x1b]7501;?\x1b\\".into()),
        &mut |s| out.push(s.to_string())
    ));
    assert!(out.is_empty(), "a duplicate reply does not replay twice");
    assert_eq!(
        *shared
            .desired_program_status
            .lock()
            .unwrap_or_else(|p| p.into_inner()),
        Some(ProgramState::Idle),
        "the desired state stays recorded"
    );
}
