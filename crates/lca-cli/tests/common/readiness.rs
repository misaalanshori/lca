//! Readiness primitives for the real-terminal harness (gh #447's family).
//!
//! Five unrelated `e2e_*` rows kept going red on macOS only, none of them
//! product defects. They shared a cause, and it was never the product: a row
//! asked the pane one question and assumed the answer was complete.
//!
//! - **Two-frame capture.** `wait_for(head)` returns the frame the head was
//!   painted in, then the row asserts a *second* glyph that the same paint had
//!   not put up yet (`e2e_picker_scroll`'s `╭`, `e2e_tree_navigator`'s pair of
//!   connectors, `e2e_color`'s separator still reading `Working`). The row was
//!   reading two different moments as one.
//! - **Sent-before-attached.** `[session in` is painted by the first render; it
//!   does not mean the input thread is reading keys yet, so on a loaded runner
//!   a scenario's keystrokes land in a pane that has not attached its reader
//!   and are simply gone (`e2e_slash_output`'s `/hotkeys`, `e2e_model_consent`
//!   failing in 0.82 s). No amount of polling afterwards can find output for a
//!   command that was never asked for.
//!
//! The three primitives below close those two classes *once*, so the next row
//! does not have to invent its own sleep:
//!
//! 1. [`Tmux::wait_until_painted`] — settle on a frame that has stopped
//!    changing, then assert against that frame.
//! 2. [`Tmux::wait_for_input_ready`] — make the reader's attachment a fact
//!    before the scenario is typed at it.
//! 3. [`retry_once`] — the house pattern from `conformance_diff.rs`, promoted
//!    so no adopter re-writes it.
//! 4. [`Tmux::wait_for_gone`] — the inverse of `wait_for`: an overlay's close
//!    is a fact to await, never a duration to sleep through. Typed input after
//!    an overlay closes must not land in the overlay (and an `Escape` and the
//!    next key can arrive in one read as an `ESC`-prefixed chord if nothing
//!    proves the first was consumed).
//!
//! **None of them changes what a row asserts.** They change *when* the row
//! reads. A row that still fails on a settled frame is a real failure and keeps
//! failing — that is the entire difference between a fix and a cover-up, and it
//! is why every primitive has a negative row in `harness_contract.rs`.

use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use super::Tmux;

/// How often a settle loop re-reads the pane. The same 150 ms as `wait_for`'s
/// poll, so a settle costs half a second at most in the common case and the two
/// primitives do not disagree about what "soon" means.
///
/// **This is the number a two-paint fixture's gap is measured against** (gh #489's third
/// round). A fixture that separates its paints with an unsupervised `sleep` is asserting
/// that the scheduler will not stretch that sleep past this interval - true on an idle box,
/// false on a loaded runner, and exactly how
/// `wait_until_painted_returns_the_frame_after_the_screen_stops_changing` came to fail on
/// macOS with `sleep 0.1` against it. The fix is not a bigger number here: the contract rows
/// relay their second paint on `read`, so the gap is the row's decision, and
/// `no_two_paint_fixture_trusts_a_sleep_for_its_gap` keeps any other fixture from handing
/// that decision back to the scheduler.
const POLL: Duration = Duration::from_millis(150);

/// Captures taken by settle loops, and how many settles ran, for the report and
/// for a row that wants to show the primitive actually polls more than once.
static SETTLE_CAPTURES: AtomicU64 = AtomicU64::new(0);
static SETTLES: AtomicU64 = AtomicU64::new(0);

/// `(captures taken, settles performed)` since the process started.
///
/// Exposed so a receipt can quote what settling actually cost instead of
/// claiming "it settled" and leaving the next person to guess whether the
/// primitive did anything at all.
pub fn settle_stats() -> (u64, u64) {
    (
        SETTLE_CAPTURES.load(Ordering::Relaxed),
        SETTLES.load(Ordering::Relaxed),
    )
}

/// Run `attempt`; if it missed its precondition, run it **once** more.
///
/// The house pattern from `crates/lca-ext-host/tests/conformance_diff.rs`,
/// promoted so every adopter does not re-write it (gh #447). Lazy by
/// construction: a `(attempt(), attempt())` tuple would evaluate both eagerly
/// and run the whole journey twice even when the first one is fine.
///
/// `None` means "the scenario's precondition was not met" — never "the
/// assertion failed". An assertion inside `attempt` still panics, and a panic
/// is not retried: hiding a real failure behind a second run is the worst of
/// both worlds.
pub fn retry_once<T>(mut attempt: impl FnMut() -> Option<T>) -> Option<T> {
    match attempt() {
        Some(value) => Some(value),
        None => attempt(),
    }
}

impl Tmux {
    /// Capture until two consecutive frames are byte-identical, and return
    /// that settled frame.
    ///
    /// This is the primitive for a row that reads more than one thing out of a
    /// frame: wait for the screen to stop changing, then read it once. Prefer
    /// [`Self::wait_settled_for`] when there is a needle to anchor the wait on —
    /// settling alone will happily settle on a screen that has not painted the
    /// row's content yet.
    ///
    /// # What this is not
    ///
    /// Two identical frames is a **heuristic**, not a guarantee that the app has
    /// finished. A pane that pauses for one poll interval mid-animation looks
    /// settled, and so does a screen that repaints on a timer slower than
    /// [`POLL`] (150 ms) while the middle frame happens to be stable. What would
    /// catch that, if it ever bites: a longer quiet window (require N settled
    /// frames, or a minimum quiet period rather than two samples), or asserting
    /// on a state marker the app emits rather than on the absence of motion.
    ///
    /// A **blank** pane is not settled, it is a terminal that did not come up,
    /// so this reuses `wait_for`'s healing: the same named session is re-spawned
    /// once and re-polled, which is a harness condition and never a product
    /// one.
    pub fn wait_until_painted(&self, timeout: Duration) -> String {
        self.settle(None, timeout, false)
    }

    /// [`Self::wait_until_painted`] over the pane with its SGR intact
    /// (`capture-pane -e`): settle and read in the *same* capture kind, so a
    /// colour receipt cannot be read from a frame a millisecond older than the
    /// one it settled on.
    pub fn wait_until_painted_e(&self, timeout: Duration) -> String {
        self.settle(None, timeout, true)
    }

    /// Wait until a frame that contains `needle` has also stopped changing, and
    /// return that frame.
    ///
    /// This is the primitive the two-frame rows adopt: it is `wait_for` with the
    /// second question answered — the frame the needle appeared in is not the
    /// frame the row should assert on.
    pub fn wait_settled_for(&self, needle: &str, timeout: Duration) -> String {
        self.settle(Some(needle), timeout, false)
    }

    /// [`Self::wait_settled_for`] over the SGR pane (colour receipts).
    pub fn wait_settled_for_e(&self, needle: &str, timeout: Duration) -> String {
        self.settle(Some(needle), timeout, true)
    }

    /// The settle loop behind every `wait_until_painted*`/`wait_settled_for*`.
    fn settle(&self, needle: Option<&str>, timeout: Duration, sgr: bool) -> String {
        let budget = timeout * Self::load_factor();
        let deadline = Instant::now() + budget;
        let read = || {
            SETTLE_CAPTURES.fetch_add(1, Ordering::Relaxed);
            if sgr {
                self.capture_e()
            } else {
                self.capture()
            }
        };
        let mut previous = read();
        loop {
            std::thread::sleep(POLL);
            let current = read();
            let painted = !current.trim().is_empty();
            let has_needle = needle.is_none_or(|needle| current.contains(needle));
            if painted && has_needle && current == previous {
                let settles = SETTLES.fetch_add(1, Ordering::Relaxed) + 1;
                // `LCA_SETTLE_STATS=1` makes the cost visible in a test run: how
                // many captures a row spent settling is the receipt that the
                // primitive is doing the work a `sleep` used to fake. Off by
                // default, because a passing suite should stay quiet.
                if std::env::var_os("LCA_SETTLE_STATS").is_some() {
                    eprintln!(
                        "settle: session `{}` settled after {} capture(s)                          ({} settle(s) in this binary)",
                        self.name,
                        SETTLE_CAPTURES.load(Ordering::Relaxed),
                        settles
                    );
                }
                return current;
            }
            if Instant::now() >= deadline {
                // Exhausting the budget is a failure either way, but *which*
                // failure matters to a reader: a blank pane is the terminal not
                // coming up (a harness condition, healed as in `wait_for`), and
                // a painted pane is a real product failure or a screen that
                // never stops moving.
                if !painted {
                    let what = needle.unwrap_or("a painted frame");
                    return match self.respawn_blank(what, budget) {
                        // The healed pane gets its own settle attempt, so the
                        // caller still reads a settled frame rather than a
                        // fresh one.
                        Some(pane) => pane,
                        None => panic!(
                            "`{what}`: the settled frame never painted, and the re-spawn \
                             did not either:\n{}",
                            self.capture()
                        ),
                    };
                }
                let wanted = match needle {
                    Some(needle) => format!("`{needle}`"),
                    None => "a settled frame".to_string(),
                };
                panic!(
                    "never saw {wanted} stop changing within {budget:?} \
                     (budget {timeout:?} x{} load); last two frames:\n\
                     --- previous ---\n{previous}\n--- current ---\n{current}",
                    Self::load_factor()
                );
            }
            previous = current;
        }
    }

    /// Wait until the pane's painted content actually fits `cols`, i.e. until the
    /// application has re-laid-out for the new width (gh #489).
    ///
    /// # Why this is not `wait_until_painted`
    ///
    /// A settle answers "has the screen stopped changing", and a pane that has
    /// not received its SIGWINCH is perfectly stable at the *old* width - it
    /// settles immediately and the row then asserts against a layout the terminal
    /// has already wrapped. This waits for a **property of the layout** instead:
    /// no painted line is wider than the window the pane now has.
    ///
    /// A wider-than-window line is the signature: the app drew for the spawn
    /// geometry and tmux wrapped the result, which is exactly the captured
    /// `e2e_tree_layout` failure frame (a 140-wide box inside a 60-column pane).
    ///
    /// # What this does not prove
    ///
    /// It says the app's **width** is current, not that every region has
    /// repainted - a frame can be re-flowed and still be drawing older content.
    /// Rows still wait for their own needles. The reverse case is not checked
    /// either: a *narrower* layout than the window is indistinguishable from a
    /// deliberately narrow element, so this only fails a layout that is too
    /// **wide**, which is the direction an unapplied resize produces.
    pub fn wait_for_layout_width(&self, cols: u32) -> String {
        self.wait_for_layout_width_within(cols, Duration::from_secs(20))
    }

    /// [`Self::wait_for_layout_width`] with an explicit budget, so a contract row
    /// can prove the *failure* direction without waiting out the product budget.
    pub fn wait_for_layout_width_within(&self, cols: u32, timeout: Duration) -> String {
        let limit = cols as usize;
        let budget = timeout * Self::load_factor();
        let deadline = Instant::now() + budget;
        let mut last = self.capture();
        // Gh #489 follow-up: **a blank pane is not a layout that fits.** `logical_width`
        // of an unpainted pane is 0, and `0 <= cols` held, so this returned an empty
        // frame and reported success - the vacuous half of the same defect. A caller
        // (`resize`) then believed its setup was ready, and a row asserting on the frame
        // it got measured 0. So a blank capture is treated as "not yet", exactly like an
        // over-wide one; the two conditions differ only in what the failure says.
        let mut painted = false;
        loop {
            // Gh #522: **measure the frame that is returned.** This used to call
            // `logical_width()`, which captures the pane *again* - so a repaint between
            // the two captures could make the primitive accept a frame it never looked
            // at, and a row asserting on the returned frame then saw the older one
            // (this row caught itself failing 1 in 3 that way). One capture, one
            // measurement.
            let widest = Self::logical_width_of(&last);
            if !last.trim().is_empty() {
                painted = true;
            }
            if painted && widest <= limit {
                return last;
            }
            if Instant::now() >= deadline {
                if !painted {
                    // The same reason-and-remedy split `settle` uses: an empty screen is
                    // a harness condition (the fixture never started), not a product
                    // failure, and saying so is what keeps a reader from hunting a
                    // resize bug.
                    return match self.respawn_blank("a painted frame", budget) {
                        Some(pane) if !pane.trim().is_empty() => pane,
                        _ => panic!(
                            "the pane never painted, so its layout cannot be checked for \
                             {cols} columns: after {budget:?} (budget {timeout:?} x{} \
                             load) the capture was empty, and a blank frame is an empty \
                             screen rather than a layout that fits (gh #489).",
                            Self::load_factor()
                        ),
                    };
                }
                panic!(
                    "the app never re-laid-out for {cols} columns: after {budget:?} \
                     (budget {timeout:?} x{} load) the widest painted line is still \
                     {widest} cells, so the window has wrapped a layout drawn for a \
                     wider pane (gh #489). Last frame:\n{last}",
                    Self::load_factor()
                );
            }
            std::thread::sleep(POLL);
            last = self.capture();
        }
    }

    /// The widest **logical** line the app painted, measured without inflating it.
    ///
    /// # Why not `capture-pane -J`
    ///
    /// This originally joined tmux's soft wraps (`-J`) on the reasoning that an
    /// over-wide frame is invisible otherwise. That was wrong, and it cost gh #522 a
    /// full investigation: a row the app pads to **exactly** the pane width fills
    /// it, so tmux treats the *next* row as a continuation and `-J` concatenates
    /// them. A 60-column pane full of padded rows therefore reports 140 - an
    /// artifact of the join, not a paint. Verified from both sides: in the frame
    /// that "failed", the plain capture's widest line is 60 and every row fits.
    ///
    /// The honest measure is the widest line in the **plain** capture, whose rows
    /// tmux trims and wraps to the pane. A layout drawn for a wider terminal shows
    /// up as physical rows that fill the pane and then continue on the next row -
    /// which is what [`Self::wait_for_layout_width`] detects via the padding below.
    pub fn logical_width(&self) -> usize {
        let out = Self::tmux(&["capture-pane", "-t", &self.name, "-p"]);
        let pane = String::from_utf8_lossy(&out.stdout).into_owned();
        Self::logical_width_of(&pane)
    }

    /// [`Self::logical_width`] for a capture the caller already took, so a wait can
    /// measure exactly the frame it is about to return (gh #522).
    pub fn logical_width_of(pane: &str) -> usize {
        let pane = pane.to_string();
        let physical = pane
            .lines()
            .map(lca_tui::engine::text::visible_width)
            .max()
            .unwrap_or(0);
        // A row the app padded to **exactly** the pane width fills it, so tmux
        // treats the following row as a continuation and `-J` concatenates them.
        // That is how a healthy 60-column pane once measured 140, and it is why
        // `-J` is not used here.
        //
        // The artifact-free signal is **wrapping**, and it is visible in the plain
        // capture: a full-width run of box-drawing or space that is *followed* by a
        // row continuing it. Detected as the maximal run of consecutive rows that
        // fill the pane, so an over-wide layout reports its real painted width
        // (60 x rows) while a healthy one reports at most the pane width.
        let mut longest_run = 0usize;
        let mut run = 0usize;
        for line in pane.lines() {
            let w = lca_tui::engine::text::visible_width(line);
            if w >= physical && physical > 0 {
                run += 1;
            } else {
                longest_run = longest_run.max(run);
                run = 0;
            }
        }
        longest_run = longest_run.max(run);
        // Two consecutive full rows is ordinary (a padded row then a border). A run
        // of three or more means content is spilling past the pane, i.e. the layout
        // is wider than the terminal.
        let run_width = if longest_run >= 3 {
            physical * longest_run
        } else {
            physical
        };
        // Gh #522: **a box cap that lost its corner.** A frame laid out wider than the
        // pane does not always arrive as a long run of full rows: the row that wraps is
        // the editor frame's cap, so the capture shows a `╭`-row and then the *rest* of
        // that row (`───╮`) as its own screen row. Neither row is wider than the pane,
        // so the padding rule above cannot see it - which is exactly how this defect
        // survived a cycle of measurement.
        //
        // The signature is unambiguous: a correct frame always carries its two corners
        // on one row, whatever it pads, so an unclosed `╭`/`╰` means the row is
        // continued somewhere the capture cut it. Joining the continuation rows
        // recovers the width the app actually laid out.
        let mut widest = run_width;
        for (index, line) in pane.lines().enumerate() {
            for (open, close) in [('╭', '╮'), ('╰', '╯')] {
                if !line.contains(open) || line.contains(close) {
                    continue;
                }
                let mut joined = lca_tui::engine::text::visible_width(line);
                for next in pane.lines().skip(index + 1) {
                    let trimmed = next.trim_end();
                    if !trimmed.chars().all(|c| matches!(c, '─' | '╮' | '╯' | ' ')) {
                        break;
                    }
                    joined += lca_tui::engine::text::visible_width(next);
                    if next.contains(close) {
                        break;
                    }
                }
                widest = widest.max(joined);
            }
        }
        widest
    }

    /// Make "the pane will accept a keystroke" a fact before the scenario is
    /// typed at it (gh #444, gh #446).
    ///
    /// `[session in` is painted by the first render and says nothing about the
    /// input thread; a scenario sent in that gap is lost, and lost input is
    /// invisible to every later poll. The check is an **echoed probe**: a token
    /// unique to this process is typed into the pane, waited for on screen, then
    /// erased. An echo can only come back through a live input path.
    ///
    /// # The probe never stays in the scenario
    ///
    /// The token is `zq<pid>zq` — unique enough that a false echo from unrelated
    /// content is not a real risk — and it is erased with one `Backspace` per
    /// character, then re-read to prove it is gone. A probe that cannot be
    /// erased panics rather than silently becoming the first thing the scenario
    /// says.
    ///
    /// # What this does not prove
    ///
    /// # Where this cannot be used
    ///
    /// **A masked field does not echo**, by design, so the probe can never be
    /// observed there — and the primitive would fail on a correct pane. Call it
    /// once after spawn, on the ordinary composer, before opening a `/login`
    /// secret prompt or any other no-echo surface; the attachment it proves is
    /// the same process-wide input path a later field uses.
    ///
    /// It proves the pane is *echoing*, not that `lca` is the program echoing.
    /// A shell that never started the binary echoes too. Rows still wait for
    /// their product marker first; this primitive only closes the gap between
    /// "the marker was painted" and "keys reach the reader". Over-erasing is
    /// safe because the precondition is an empty composer — which is why this
    /// belongs straight after spawn, not mid-scenario.
    pub fn wait_for_input_ready(&self, timeout: Duration) -> String {
        let budget = timeout * Self::load_factor();
        let deadline = Instant::now() + budget;
        let probe = format!("zq{}zq", std::process::id());
        // The frame the last attempt ended on: the failure message shows what
        // the pane actually had, which is what makes a deaf pane diagnosable.
        let mut last = self.capture();
        loop {
            // Literal bytes: tmux key names cannot spell some of these, and the
            // probe is meant to be unremarkable input.
            self.send_literal(&probe);
            // Short echo window per attempt: a loaded runner attaches the reader
            // late, and a lost probe is exactly what a retry is for.
            let echo_deadline = Instant::now() + Duration::from_millis(400);
            while Instant::now() < echo_deadline {
                let pane = self.capture();
                if pane.contains(&probe) {
                    // Erase before returning: the scenario must see an empty
                    // composer, not the harness's probe.
                    self.erase_probe(probe.chars().count());
                    return pane;
                }
                last = pane;
                std::thread::sleep(Duration::from_millis(40));
            }
            // The whole probe was not echoed. Part of it may have landed, so
            // clear generously before trying again (Backspace on an empty
            // composer is a no-op, which is why this is safe here).
            self.erase_probe(probe.chars().count() + 2);
            if Instant::now() >= deadline {
                panic!(
                    "the pane never echoed a probe keystroke within {budget:?} \
                     (budget {timeout:?} x{} load), so input is not attached; \
                     a scenario sent now would be lost (gh #444/#446). \
                     Last frame:\n{last}",
                    Self::load_factor()
                );
            }
            std::thread::sleep(POLL);
        }
    }

    /// Wait until the pane no longer shows `needle`, and return the frame that
    /// proved it (the inverse of [`Self::wait_for`]).
    ///
    /// A close is awaited rather than slept through, for two reasons that are
    /// the same reason: typed input after an overlay closes must not land in the
    /// overlay, and two writes with no read between them can arrive as one
    /// `ESC`-prefixed chord (`Escape` then `/exit` is `alt-/` then `exit`). The
    /// returned frame is the first one *without* the needle, so a caller can
    /// assert what replaced it without a second capture racing the paint.
    ///
    /// The timeout panics with the last frame, like every other wait here: a
    /// pane that never closed says something about the product, not the row.
    pub fn wait_for_gone(&self, needle: &str, timeout: Duration) -> String {
        let budget = timeout * Self::load_factor();
        let deadline = Instant::now() + budget;
        let mut last = self.capture();
        loop {
            if !last.contains(needle) {
                return last;
            }
            if Instant::now() >= deadline {
                panic!(
                    "`{needle}` never left the pane within {budget:?} (budget {timeout:?} x{} load); the close was never painted, so input sent now would land in the surface it should have left:\n{last}",
                    Self::load_factor()
                );
            }
            std::thread::sleep(Duration::from_millis(150));
            last = self.capture();
        }
    }

    /// `count` backspaces, then wait until the probe token is really gone.
    ///
    /// tmux's key name is `BSpace`; `Backspace` is not a key name, so
    /// `send-keys` would send the literal word — which the first version of this
    /// did, and the erase assertion is what caught it.
    fn erase_probe(&self, count: usize) {
        let keys = vec!["BSpace"; count];
        self.send(&keys);
        let deadline = Instant::now() + Duration::from_secs(2) * Self::load_factor();
        loop {
            if Instant::now() >= deadline {
                // Loud on purpose: a probe left in the composer would become
                // part of the scenario's prompt.
                panic!(
                    "the input probe could not be erased; the scenario would \
                     start with it:\n{}",
                    self.capture()
                );
            }
            std::thread::sleep(Duration::from_millis(40));
            let pane = self.capture();
            if !pane.contains(&format!("zq{}zq", std::process::id())) {
                return;
            }
        }
    }
}
