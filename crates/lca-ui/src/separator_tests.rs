use super::*;

/// The dash style a test renders with: no configured thinking level.
fn border_of(theme: &Theme) -> StyleFn {
    separator_border(theme, None)
}

fn strip(line: &str) -> String {
    lca_tui::engine::text::strip_terminal_sequences(line)
}

#[test]
fn idle_is_plain_border_dashes_across_the_width() {
    let theme = Theme::colored();
    let row = Separator::new().render(60, &theme, &border_of(&theme));
    assert_eq!(strip(&row), "─".repeat(60));
    assert_eq!(visible_width(&row), 60, "exactly one full row");
}

// Verifies: R2 (owner's ruling, cycle 9-fix F3) - the working row is
// pi's *rendered* one: spinner, label and dashes all in
// `separator_border`, one color end to end, one row, full width.
#[test]
fn working_row_paints_one_color_end_to_end() {
    let theme = Theme::colored();
    let mut sep = Separator::new();
    sep.working();
    let row = sep.render(60, &theme, &border_of(&theme));
    let plain = strip(&row);
    assert_eq!(plain, format!("── ⠋ Working ─{}", "─".repeat(60 - 14)));
    assert_eq!(visible_width(&row), 60, "one row, no overflow: {plain:?}");
    let border = border_of(&theme);
    assert!(
        row.contains(&border("⠋")),
        "spinner in the border color: {row:?}"
    );
    assert!(
        row.contains(&border("Working")),
        "label in the border color too: {row:?}"
    );
    assert!(row.contains(&border("── ")), "and the dashes: {row:?}");
    // Exactly one foreground color on the row: nothing accent, muted,
    // or warning left over from the register's earlier wording.
    let colors: Vec<&str> = row
        .split('\x1b')
        .filter(|s| s.starts_with("[38;2;"))
        .collect();
    assert_eq!(
        colors.len(),
        4,
        "three styled spans plus the closing prefix, all one color: {row:?}"
    );
    assert!(
        !row.contains("38;2;138;190;183") && !row.contains("38;2;128;128;128"),
        "no accent or muted on the working row: {row:?}"
    );
    assert!(!row.contains("\x1b[0m"), "channel resets only: {row:?}");
}

// Verifies: R2 - a retry shows pi's warning spinner and countdown text.
#[test]
fn retrying_counts_down_with_a_warning_spinner() {
    let theme = Theme::colored();
    let mut sep = Separator::new();
    sep.retrying(2, 5, 3_000, "provider returned HTTP 429: slow down");
    let plain = strip(&sep.render(70, &theme, &border_of(&theme)));
    assert!(plain.starts_with("── "), "{plain:?}");
    assert!(
        plain.contains("Retrying (2/5) in 3s..."),
        "the countdown names attempt, limit, and seconds: {plain:?}"
    );
    assert!(
        sep.render(70, &theme, &border_of(&theme))
            .contains(&theme.role(Role::Warning)("⠋")),
        "warning spinner while retrying"
    );
    assert_eq!(
        visible_width(&sep.render(70, &theme, &border_of(&theme))),
        70
    );
}

// Verifies: R2 - the row still fills the width when the label barely
// fits (narrow terminal): no overflow, no half row.
#[test]
fn a_narrow_row_still_fills_exactly_one_row() {
    let theme = Theme::colored();
    let mut sep = Separator::new();
    sep.retrying(10, 10, 30_000, "provider returned HTTP 429: slow down");
    for width in [6, 10, 20, 33, 40] {
        let row = sep.render(width, &theme, &border_of(&theme));
        assert_eq!(
            visible_width(&row),
            width as usize,
            "width {width}: {}",
            strip(&row)
        );
    }
}

// Verifies: R2 - the animation advances only while an indicator is up,
// so an idle interface never repaints.
#[test]
fn the_spinner_advances_only_while_work_runs() {
    let t0 = Instant::now();
    let gate = lca_tui::engine::effect::EffectGate::open();
    let mut sep = Separator::new();
    assert!(!sep.tick_at(t0, gate), "idle never ticks");
    sep.working();
    sep.effect.start(t0);
    assert!(
        !sep.tick_at(t0 + Duration::from_millis(1), gate),
        "not before the cadence"
    );
    assert!(
        sep.tick_at(t0 + FRAME_MS, gate),
        "a frame advanced at the cadence"
    );
    assert!(
        !sep.tick_at(t0 + FRAME_MS + Duration::from_millis(1), gate),
        "not faster than the cadence"
    );
    assert_eq!(sep.effect_ticks(), 1);
    sep.idle();
    assert!(
        !sep.tick_at(t0 + FRAME_MS * 4, gate),
        "back to rest stops the effect"
    );
    assert_eq!(sep.effect_ticks(), 0, "idle resets a fresh surface");
}

// Verifies: R2 - the dashes carry the thinking level, the way pi
// colors its editor border (`interactive-mode.ts`:
// `editor.borderColor = getThinkingBorderColor(level)`), and fall back
// to `thinkingOff` - the same darkGray `borderMuted` uses - when no
// level is configured.
// Changed by gh #387 gap 4: this row used to pin two literal hex values
// (`#b294bb`, `#505050`) from the hand-picked thinking table. Those literals
// are gone - the ramp is authored in OKLCH - so pinning them would pin the
// old defect. It now asserts the *wiring* the brief calls for: for each of
// the seven levels, the SGR the border emits is the ramp's colour for that
// level, and the seven are in ramp order. A beautiful ramp nobody paints is
// not a fix, and this is the row that says it is painted.
#[test]
fn the_dashes_carry_the_thinking_level() {
    let theme = Theme::colored();
    let sep = Separator::new();
    let ladder = crate::theme::thinking::levels(None, lca_tui::engine::colors::ColorScheme::Dark);
    let cases = [
        (None, 0usize),
        (Some("off"), 0),
        (Some("minimal"), 1),
        (Some("low"), 2),
        (Some("medium"), 3),
        (Some("high"), 4),
        (Some("xhigh"), 5),
        (Some("max"), 6),
    ];
    for (level, index) in cases {
        let rendered = sep.render(40, &theme, &separator_border(&theme, level));
        let crate::theme::Color::Rgb(r, g, b) = ladder[index].color else {
            panic!("a rung is a concrete colour");
        };
        assert!(
            rendered.contains(&format!("38;2;{r};{g};{b}")),
            "level {level:?} must paint rung {index} (#{r:02x}{g:02x}{b:02x}): \
                 {rendered:?}"
        );
        assert_eq!(strip(&rendered), "─".repeat(40), "still one full row");
    }
    // An unknown level is the quietest rung, not an arbitrary colour.
    let unknown = sep.render(40, &theme, &separator_border(&theme, Some("banana")));
    let off = sep.render(40, &theme, &separator_border(&theme, None));
    assert_eq!(strip(&unknown), strip(&off), "unknown levels read as `off`");
}

// Verifies: gh #249 - the editor frame's top cap rounds the
// separator row: idle caps plain dashes, working embeds the
// spinner row, always exactly one width-exact row.
#[test]
fn top_cap_rounds_the_separator_row() {
    let theme = Theme::colored();
    let idle = Separator::new().render_top(60, &theme, &border_of(&theme));
    let plain = strip(&idle);
    assert_eq!(plain, format!("╭{}╮", "─".repeat(58)), "{plain:?}");
    assert_eq!(visible_width(&idle), 60, "width-exact");
    let mut sep = Separator::new();
    sep.working();
    let working = sep.render_top(60, &theme, &border_of(&theme));
    let plain = strip(&working);
    assert!(
        plain.starts_with("╭") && plain.ends_with("╮") && plain.contains("Working"),
        "the spinner row rides the cap: {plain:?}"
    );
    assert_eq!(visible_width(&working), 60, "width-exact while working");
}

// ---- gh #388 gap 1: the status and the overflow badge share one row ----

/// The widths the collision matrix sweeps: wide enough for everything,
/// then each tier boundary, then the pathological ones.
const SWEEP: [u16; 6] = [80, 60, 40, 30, 20, 10];

fn working() -> Separator {
    let mut sep = Separator::new();
    sep.working();
    sep
}

// Verifies: gh #388 gap 1 AC1 - a long status plus a badge on a narrow
// width never overlaps, and the row is still exactly `width` cells.
//
// The overlap assertion is the row's own text: a collision shows up as a
// doubled glyph run (the badge painted over the tail of the status), so
// the plain text must contain no run of the same glyph repeated where the
// badge begins. Cell-exactness catches the other half - a row that
// "avoided" overlap by writing past the width.
#[test]
fn a_long_status_and_a_badge_never_overlap_at_any_width() {
    let theme = Theme::colored();
    let sep = working();
    let border = border_of(&theme);
    for width in SWEEP {
        for hidden in [1usize, 4, 12, 121] {
            let row = sep.render_top_with(width, &theme, &border, hidden);
            let plain = strip(&row);
            assert_eq!(
                visible_width(&row),
                width as usize,
                "hidden={hidden}: exactly one row of {width} cells: {plain:?}"
            );
            // The badge, when present, appears exactly once and intact.
            let badge = format!("↑ {hidden} more");
            let count = plain.matches(&badge).count();
            assert!(
                count <= 1,
                "hidden={hidden} at {width}: the badge must not be painted twice: {plain:?}"
            );
            if count == 1 {
                // And nothing of the status word may survive to its right.
                let after = &plain[plain.find(&badge).unwrap() + badge.len()..];
                assert!(
                    !after.contains("Working"),
                    "hidden={hidden} at {width}: the badge overpaints the status: {plain:?}"
                );
            }
        }
    }
}

// Verifies: gh #388 gap 1 AC1 - the row stays exactly one row at every
// swept width with a badge present, including the pathological widths
// where nothing fits but a spinner.
#[test]
fn the_row_is_exactly_one_row_at_every_width_with_a_badge() {
    let theme = Theme::colored();
    let sep = working();
    let border = border_of(&theme);
    for width in [80u16, 60, 40, 30, 20, 10, 6, 4, 3] {
        let row = sep.render_top_with(width, &theme, &border, 7);
        assert!(!row.contains('\n'), "width {width}: never two rows");
        assert_eq!(
            visible_width(&row),
            width as usize,
            "width {width}: {}",
            strip(&row)
        );
    }
}

// Verifies: gh #388 gap 1 AC1 - the degradation order is
// full status + badge, then spinner-only + badge, then spinner-only.
// Each rung is asserted at a width where it is the answer, so no rung can
// be silently skipped: a fixer that jumped straight to the spinner would
// fail rung 1, and one that dropped the count first would fail rung 2.
#[test]
fn the_degradation_order_is_status_then_spinner_then_bare() {
    let theme = Theme::colored();
    let sep = working();
    let border = border_of(&theme);
    let plain_at = |width: u16| strip(&sep.render_top_with(width, &theme, &border, 4));

    // Rung 1, wide: the word and the count together.
    let wide = plain_at(80);
    assert!(
        wide.contains("Working") && wide.contains("↑ 4 more"),
        "rung 1 (full status + badge) at 80: {wide:?}"
    );

    // Rung 2, narrow: the count survives, the word does not. 30 cells
    // cannot hold `── ⠋ Working` plus a 10-cell centered badge.
    let narrow = plain_at(30);
    assert!(
        narrow.contains("↑ 4 more"),
        "rung 2 keeps the count at 30: {narrow:?}"
    );
    assert!(
        !narrow.contains("Working"),
        "rung 2 drops the word at 30: {narrow:?}"
    );

    // Rung 3, too narrow for a centered badge at all: spinner only with
    // its spaced head - pi's `width >= statusWidth + 5` floor, which
    // measured 20 columns as still comfortable on a live side-by-side.
    let spinner_only = plain_at(20);
    assert!(
        !spinner_only.contains("more"),
        "rung 3 drops the count at 20: {spinner_only:?}"
    );
    assert!(
        spinner_only.contains("── "),
        "rung 3 keeps the spaced head at 20: {spinner_only:?}"
    );

    // Rung 4, nothing fits but the glyph - the count is honestly gone
    // rather than misplaced, and the row is still one row.
    let tiny = plain_at(10);
    assert!(
        !tiny.contains("more"),
        "rung 4 drops the count at 10: {tiny:?}"
    );
    assert_eq!(visible_width(&tiny), 10, "still one row: {tiny:?}");
}

// Verifies: gh #388 gap 1 - a wide-glyph status measures in cells, not
// bytes. Only the fitter's arithmetic is under test, so the row is
// checked through the public path (a compaction reason is ASCII, so the
// sweep is the retry countdown plus the badge).
#[test]
fn a_wide_glyph_status_is_measured_in_cells() {
    let theme = Theme::colored();
    let sep = working();
    let border = border_of(&theme);
    // Every width in a dense sweep: cell-exactness is the property that a
    // byte-length fitter violates, because a multi-byte glyph would make
    // it believe the row is wider than it paints.
    for width in 3u16..=90 {
        let row = sep.render_top_with(width, &theme, &border, 3);
        assert_eq!(
            visible_width(&row),
            width as usize,
            "width {width}: {}",
            strip(&row)
        );
    }
}

// Verifies: gh #388 gap 1 design call 4 - narrowing never reorders. The
// status stays on the left and the badge sits where pi centers it, at
// every rung.
#[test]
fn narrowing_never_moves_the_status_off_the_left() {
    let theme = Theme::colored();
    let sep = working();
    let border = border_of(&theme);
    for width in SWEEP {
        let plain = strip(&sep.render_top_with(width, &theme, &border, 3));
        // The status region begins after the `── ` head and the leading
        // corner: the spinner is the first non-dash glyph.
        let body = plain.trim_start_matches('╭');
        let spinner_at = body
            .chars()
            .position(|c| FRAMES.contains(&c.to_string().as_str()));
        let Some(spinner_at) = spinner_at else {
            continue; // a rung this narrow has no spinner to place
        };
        assert!(
            spinner_at <= 4,
            "width {width}: the status belongs at the left, found at {spinner_at}: {plain:?}"
        );
    }
}

// Verifies: gh #388 gap 1 design call 5 - idle is unchanged **when nothing
// is hidden**. The HUD pills and any other restyle stay out of scope; the
// plain-dash idle border is the shape this change must not touch.
//
// Changed by a live pane during this cycle: the first cut had the idle arm
// ignore `hidden` entirely, so a 15-line prompt in a 24-row pane drew ten
// dashes and no count - rows silently gone from a prompt the user could
// still scroll with the keyboard. Bug 1's whole point is that the count is
// information that exists nowhere else on the row, and scrolled-off lines
// are exactly as unavailable in the idle frame. pi shows the count in every
// state (`editor.ts` passes `hiddenLineCount` unconditionally to
// `renderTopBorder`). So the rule is: hidden == 0 is byte-identical to
// before; hidden > 0 shows the count and *only* the count - no pills, no
// status, no recolor.
#[test]
fn idle_with_nothing_hidden_is_byte_identical() {
    let theme = Theme::colored();
    let sep = Separator::new();
    let border = border_of(&theme);
    assert_eq!(
        strip(&sep.render_top_with(60, &theme, &border, 0)),
        format!("╭{}╮", "─".repeat(58)),
        "an idle border with nothing hidden stays plain dashes"
    );
    // And the inner row is exactly what `render` paints for that width:
    // the corners are the cap's own two cells, nothing else changes.
    assert_eq!(
        strip(&sep.render_top_with(60, &theme, &border, 0)),
        format!("╭{}╮", strip(&sep.render(58, &theme, &border))),
        "zero hidden is the historic row between its corners"
    );
}

// Verifies: gh #388 gap 1 - an idle row with hidden rows still owes the
// count, because a truncated prompt must not look complete.
#[test]
fn idle_with_hidden_rows_shows_only_the_count() {
    let theme = Theme::colored();
    let sep = Separator::new();
    let border = border_of(&theme);
    let plain = strip(&sep.render_top_with(60, &theme, &border, 9));
    assert!(
        plain.contains("↑ 9 more"),
        "the count is on the idle border: {plain:?}"
    );
    assert!(
        !plain.contains("Working") && !plain.contains("Compacting"),
        "and nothing else is: an idle row invents no status: {plain:?}"
    );
    assert_eq!(visible_width(&plain), 60, "still one width-exact row");
    // Every cell is a dash, a corner, or the badge: no pill, no second
    // badge, no status word hiding in there.
    let rest: String = plain.replace(" ↑ 9 more ", "");
    assert!(
        rest.chars().all(|c| c == '─' || c == '╭' || c == '╮'),
        "the idle row is dashes plus the count: {plain:?}"
    );
}

// Verifies: gh #388 gap 1 - zero hidden rows is the historic shape, byte
// for byte, so the new path cannot quietly restyle the ordinary working
// row every user sees.
#[test]
fn zero_hidden_rows_renders_the_historic_working_row() {
    let theme = Theme::colored();
    let sep = working();
    let border = border_of(&theme);
    assert_eq!(
        sep.render_top_with(60, &theme, &border, 0),
        sep.render_top(60, &theme, &border)
    );
    assert_eq!(
        strip(&sep.render_top_with(60, &theme, &border, 0)),
        format!("╭── ⠋ Working ─{}╮", "─".repeat(60 - 16))
    );
}

// Verifies: gh #249 - the bottom cap is plain rounded dashes,
// width-exact, and narrow terminals never overflow.
#[test]
fn bottom_cap_is_plain_rounded_dashes() {
    let theme = Theme::colored();
    let row = Separator::new().render_bottom(60, &border_of(&theme));
    assert_eq!(strip(&row), format!("╰{}╯", "─".repeat(58)));
    assert_eq!(visible_width(&row), 60, "width-exact");
    for width in [0, 1, 2, 3] {
        let top = Separator::new().render_top(width, &theme, &border_of(&theme));
        let bottom = Separator::new().render_bottom(width, &border_of(&theme));
        assert!(
            visible_width(&top) == width as usize && visible_width(&bottom) == width as usize,
            "narrow-safe at {width}"
        );
    }
}

// Verifies: gh #388 - the long prompt's overflow count and the active turn's
// status share exactly one border row at every width, degrading full status
// + badge -> badge with spinner -> spinner-only while staying width-exact.
#[test]
fn a_long_prompt_and_a_turn_share_one_border_row_across_widths() {
    let theme = Theme::colored();
    let sep = working();
    let border = border_of(&theme);
    let plain = |width: u16| strip(&sep.render_top_with(width, &theme, &border, 4));

    let wide = plain(80);
    assert!(
        wide.contains("Working") && wide.contains("↑ 4 more"),
        "wide keeps both status and count: {wide:?}"
    );
    let badge = plain(30);
    assert!(
        badge.contains("↑ 4 more") && !badge.contains("Working"),
        "narrow keeps the count and drops the word: {badge:?}"
    );
    let spinner = plain(20);
    assert!(
        spinner.contains("── ") && !spinner.contains("more"),
        "narrower keeps the spaced spinner: {spinner:?}"
    );
    let tiny = plain(10);
    assert!(
        !tiny.contains("more"),
        "the count is gone honestly: {tiny:?}"
    );

    for width in [80u16, 60, 40, 30, 20, 10] {
        let row = sep.render_top_with(width, &theme, &border, 4);
        assert!(!row.contains('\n'), "width {width}: one row");
        assert_eq!(
            visible_width(&row),
            width as usize,
            "width {width}: cell-exact: {}",
            strip(&row)
        );
    }
}

// Verifies: gh #388 - Retrying names the HTTP reason, the attempt and the
// live per-second countdown, and its warning spinner keeps animating (never
// a frozen spinner).
#[test]
fn a_retry_countdown_ticks_each_second_and_names_the_reason() {
    let theme = Theme::colored();
    let border = border_of(&theme);
    let mut sep = Separator::new();
    sep.set_interrupt_key("escape");
    let before = Instant::now();
    sep.retrying(2, 4, 8_500, "provider returned HTTP 429: slow down");
    let after = Instant::now();

    let first = strip(&sep.render_at(before, 100, &theme, &border));
    for needle in [
        "Retrying (2/4) in 9s...",
        "Rate limited (429)",
        "slow down",
        "(escape to cancel)",
    ] {
        assert!(first.contains(needle), "missing {needle:?}: {first:?}");
    }
    assert!(
        sep.render_at(before, 100, &theme, &border)
            .contains(&theme.role(Role::Warning)("⠋")),
        "warning spinner, not the heat colour"
    );

    let at_one = before + Duration::from_millis(1_100);
    let second = strip(&sep.render_at(at_one, 100, &theme, &border));
    assert!(second.contains("in 8s..."), "one second ticked: {second:?}");
    assert!(!second.contains("in 9s..."), "the old second is gone");
    assert!(
        sep.tick_at(at_one, EffectGate::open()),
        "the second change asks for a repaint"
    );
    assert!(
        !sep.tick_at(at_one + Duration::from_millis(100), EffectGate::open()),
        "no duplicate repaint inside the same second"
    );
    let third = strip(&sep.render_at(before + Duration::from_millis(2_100), 100, &theme, &border));
    assert!(
        third.contains("in 7s..."),
        "the next second ticked: {third:?}"
    );

    // The spinner itself still advances on the 125 ms pulse.
    assert!(
        sep.tick_at(
            after + FRAME_MS + Duration::from_millis(1),
            EffectGate::open()
        ),
        "the spinner advances while retrying"
    );
    let advanced = strip(&sep.render_at(after + FRAME_MS, 100, &theme, &border));
    assert!(
        advanced.contains(FRAMES[1]),
        "the second frame is painted, not a frozen first frame: {advanced:?}"
    );
    assert!(sep.effect_ticks() > 0);

    // HTTP and non-HTTP reasons both read in words.
    assert_eq!(
        retry_reason("provider returned HTTP 429: slow down"),
        "Rate limited (429): slow down"
    );
    assert!(
        retry_reason("provider returned HTTP 503: later").contains("Service unavailable (503)")
    );
    assert_eq!(
        retry_reason("connection reset by peer"),
        "Request failed: connection reset by peer"
    );
}

// Verifies: gh #382 AC1 - **narrow widths degrade the editor border labels
// gracefully**: one width-exact row at every breadth, the `↑ N more` /
// `↓ N more` labels embedded in the rules when they fit, and the working
// status ladder still giving up words before the count.
#[test]
fn narrow_widths_degrade_the_editor_border_labels_gracefully() {
    let theme = Theme::colored();
    let border = border_of(&theme);

    // Wide idle caps carry both counts inside the existing rules.
    let idle = Separator::new();
    let top = strip(&idle.render_top_with(60, &theme, &border, 4));
    let bottom = strip(&idle.render_bottom_with(60, &border, 4));
    assert!(top.contains("↑ 4 more"), "top badge: {top:?}");
    assert!(bottom.contains("↓ 4 more"), "bottom badge: {bottom:?}");
    assert_eq!(visible_width(&top), 60, "top is width-exact");
    assert_eq!(visible_width(&bottom), 60, "bottom is width-exact");

    // Every width stays one row with no newline and no overflow.
    for width in [80u16, 60, 40, 30, 20, 10, 6, 4, 3] {
        let top = idle.render_top_with(width, &theme, &border, 4);
        let bottom = idle.render_bottom_with(width, &border, 4);
        assert!(!top.contains('\n'), "width {width}: top wrapped: {top:?}");
        assert!(
            !bottom.contains('\n'),
            "width {width}: bottom wrapped: {bottom:?}"
        );
        assert_eq!(
            visible_width(&top),
            width as usize,
            "width {width}: top overflowed: {top:?}"
        );
        assert_eq!(
            visible_width(&bottom),
            width as usize,
            "width {width}: bottom overflowed: {bottom:?}"
        );
    }

    // The working status ladder keeps the count when the word must go, then
    // drops the count only when the row cannot hold it.
    let mut working = Separator::new();
    working.working();
    let wide = strip(&working.render_top_with(80, &theme, &border, 4));
    assert!(
        wide.contains("Working") && wide.contains("↑ 4 more"),
        "width 80: full status plus count: {wide:?}"
    );
    let narrow = strip(&working.render_top_with(30, &theme, &border, 4));
    assert!(
        narrow.contains("↑ 4 more") && !narrow.contains("Working"),
        "width 30: count survives, word drops: {narrow:?}"
    );
    let spinner = strip(&working.render_top_with(20, &theme, &border, 4));
    assert!(
        !spinner.contains("more") && spinner.contains("── "),
        "width 20: count gone, spaced spinner remains: {spinner:?}"
    );
    let bare = strip(&working.render_top_with(10, &theme, &border, 4));
    assert!(!bare.contains("more"), "width 10: bare row: {bare:?}");
    assert_eq!(visible_width(&bare), 10, "width 10 stays exact");
}
