//! Gh #407 slice 2: the uncertain case, decided by evidence rather than by a guess.
//!
//! The detector's own rows are `tests/regressions/407-interactive-shell-tty.rs`
//! (twelve of them, including the pipe/inherit mechanism). These two rows are the
//! *residual*: a command the list cannot classify, whose run leaves the shape both
//! interactive failure modes leave behind.

use super::uncertain_tty_hint;

// Verifies: gh #407 slice 2 - **a streamed run that showed nothing and did not
// succeed names the opt-in.** The two shapes it covers are the ones the detector
// cannot reach: a program that refused a pipe ("output is not to a terminal") and
// one that sat waiting for keys until the user cancelled it. Both leave zero output
// and a non-zero or signalled exit.
#[test]
fn a_streamed_run_that_showed_nothing_and_failed_names_the_opt_in() {
    for (case, exited_zero, bytes) in [
        ("refused a pipe", false, 0usize),
        ("waited for keys", false, 0),
        ("cancelled", false, 0),
    ] {
        let hint = uncertain_tty_hint("my-repl --serve", exited_zero, bytes)
            .unwrap_or_else(|| panic!("{case} must say something"));
        assert!(
            hint.contains("`!i my-repl --serve`"),
            "{case}: the hint names the exact command with the opt-in: {hint}"
        );
        assert!(
            hint.contains("plain `!` streams the output into the card"),
            "{case}: and names the other way forward, so it is a choice: {hint}"
        );
        assert!(
            hint.contains("wrote nothing") && hint.contains("did not succeed"),
            "{case}: the evidence it rests on is in the copy: {hint}"
        );
    }
}

// Verifies: gh #407 slice 2 - **the hint cannot fire on the streaming majority**,
// which is the property a pre-run warning could not have. A run that produced
// output, one that exited zero, an empty command, and a command the detector
// already routes to the handoff all get nothing.
#[test]
fn the_hint_is_silent_for_every_ordinary_outcome() {
    assert!(
        uncertain_tty_hint("ls", true, 0).is_none(),
        "a successful run needs no advice"
    );
    assert!(
        uncertain_tty_hint("grep x missing.txt", false, 24).is_none(),
        "a run that wrote an error message showed the user something - and the \
         host routes stderr into the same card as stdout (`hooks.rs`'s two \
         `read_into` threads), which is why an ordinary failure cannot trigger this"
    );
    assert!(
        uncertain_tty_hint("false", false, 0).is_some(),
        "the control: a silent failure is exactly the shape the hint exists for"
    );
    assert!(
        uncertain_tty_hint("", false, 0).is_none(),
        "nothing to advise"
    );
    assert!(uncertain_tty_hint("   ", false, 0).is_none());
    // `vim` is detected, so it never streams and never reaches the hint - but the
    // guard is asserted here because the function is public to the module: advice
    // to take the opt-in the user has already taken would be a lie.
    assert!(
        uncertain_tty_hint("vim notes.md", false, 0).is_none(),
        "a command the detector already hands off gets no hint"
    );
}
