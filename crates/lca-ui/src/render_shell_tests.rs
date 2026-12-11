//! The shell's painter rows (gh #407 §4.6), split from `render_tests.rs` at
//! gate 11's ceiling: what the frame's own parts cost and when each yields.

use super::*;

// Verifies: gh #407 §4.6 - **the shell's own rows are part of the budget**: a box
// with a legend shows exactly one body row fewer than the same box without one,
// and the clip note counts the difference. Spending the legend's row twice (or not
// at all) either overflows the clamp - which loses the bottom rule - or hides a
// row that would have fitted.
#[test]
fn a_tall_body_with_a_legend_clips_the_body_not_the_frame() {
    let (w, h) = (80u16, 24u16);
    let body: Vec<String> = (0..60).map(|index| format!("row {index}")).collect();
    let painted = |legend: Option<&str>| -> (String, usize, usize) {
        let mut base = vec![".".repeat(w as usize); h as usize];
        overlay_box_shell(
            &mut base,
            w,
            h,
            DialogShell {
                title: "tall",
                legend,
                ..DialogShell::default()
            },
            &body,
            &Theme::plain(),
            None,
        );
        let (_, frame) = painted_box(&base);
        let (top, bottom) = frame.expect("the frame stays closed on a tall body");
        let whole = strip_terminal_sequences(&base.join("\n"));
        assert!(
            !whole.contains("… 0 more"),
            "a zero note means the budget and the paint disagree: {whole}"
        );
        if legend.is_some() {
            assert!(
                whole.contains(legend.unwrap_or_default()),
                "the legend paints inside the frame: {whole}"
            );
        }
        let rows = strip_terminal_sequences(&base[bottom]);
        let hidden = rows
            .split("… ")
            .nth(1)
            .and_then(|rest| rest.split(' ').next())
            .and_then(|count| count.parse::<usize>().ok())
            .unwrap_or_else(|| panic!("the note counts the hidden rows: {rows:?}"));
        (
            rows,
            bottom - top - 1 - usize::from(legend.is_some()) + hidden,
            hidden,
        )
    };
    let (plain_rule, plain_total, plain_hidden) = painted(None);
    let (legend_rule, legend_total, legend_hidden) = painted(Some("esc closes"));
    assert!(
        plain_rule.contains("more"),
        "the plain box clips: {plain_rule:?}"
    );
    assert!(
        legend_rule.contains("more"),
        "the legended box clips too: {legend_rule:?}"
    );
    assert_eq!(
        plain_total, legend_total,
        "the same body, painted plus hidden, is the same number of rows"
    );
    // The distinguishing fact: the legend costs **exactly one** body row, so the
    // legended box hides exactly one more than the plain one. A budget that spent
    // the legend's row twice would hide the same count; one that refunded it would
    // hide one fewer.
    assert_eq!(
        legend_hidden,
        plain_hidden + 1,
        "the legend costs one body row and no more: {plain_hidden} hidden without it, \
         {legend_hidden} with it"
    );
}

// Verifies: gh #407 §4.6 - **a narrow box drops the caption, never the title**. A
// pill that overwrote its own title would leave the frame naming nothing, so the
// caption is the part that yields.
#[test]
fn a_narrow_box_drops_the_caption_and_keeps_the_title() {
    let mut base = vec![" ".repeat(40); 16];
    overlay_box_shell(
        &mut base,
        40,
        16,
        DialogShell {
            title: "a title that needs the room",
            caption: Some("12/34 answered"),
            ..DialogShell::default()
        },
        &["body".to_string()],
        &Theme::plain(),
        None,
    );
    let rows = strip_terminal_sequences(&base.join("\n"));
    let top = rows
        .lines()
        .find(|row| row.contains('╭'))
        .expect("a top rule");
    assert!(
        top.contains("a title that needs"),
        "the title survives: {top:?}"
    );
    assert!(
        !top.contains("12/34"),
        "and the caption is the part that yields: {top:?}"
    );
}

// Verifies: gh #407 §4.6 - **the caption's width test is exact**, at both edges.
// The top rule reserves a space before the caption and a space plus the corner
// after it (`title+4 + caption+3`), so `w == left+caption+3` is the last width
// the caption fits in and `w == left+caption+2` is one cell short. A guard that
// is merely "wide enough" (or that adds the wrong number) either overflows the
// rule - the caption eats the corner - or drops a caption that would have fitted.
#[test]
fn the_caption_fits_at_exactly_its_last_cell_and_not_before() {
    let theme = Theme::plain();
    let inner = 20;
    let title = "t";
    let caption = "abcd";
    // `╭─ ` + title + ` ` = 5 cells.
    let left = 5;
    let fits = super::top_rule(
        left + caption.len() + 3,
        inner,
        title,
        Some(caption),
        &theme,
    );
    let strips = strip_terminal_sequences(&fits);
    assert!(
        strips.contains("abcd"),
        "the caption paints where it just fits: {strips:?}"
    );
    assert!(
        visible_width(&strips) == visible_width(&strips) && strips.ends_with('╮'),
        "and the corner is intact: {strips:?}"
    );

    let short = super::top_rule(
        left + caption.len() + 2,
        inner,
        title,
        Some(caption),
        &theme,
    );
    let strips = strip_terminal_sequences(&short);
    assert!(
        !strips.contains("abcd"),
        "one cell short and the caption yields (**not** overflowing the rule): {strips:?}"
    );
    assert!(strips.contains(title), "the title stays: {strips:?}");
}
