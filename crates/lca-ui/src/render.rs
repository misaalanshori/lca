//! Overlay and dock composition over the engine's line strings.
//!
//! The transcript flows as line strings; the dock (notice + editor +
//! footer) sits below; a modal composites a centered box over the visible
//! viewport, and the side panel takes the right column. Extensions never
//! write escape sequences - their widget trees pass through
//! `widget_lines` (ADR-0003).

use lca_tui::engine::core::{SEGMENT_RESET, resolve_overlay_layout};

use crate::theme::{Role, Theme};
use lca_tui::engine::text::{
    extract_segments, linkify_urls, slice_by_column, visible_width, wrap_text_with_ansi,
};

/// A centered box drawn over `base`, which is the visible viewport.
///
/// The rectangle is resolved by the engine's overlay layout (anchor,
/// margin, clamping) so the compositor and the focus machine agree on
/// where an overlay lives.
pub fn overlay_box(
    base: &mut [String],
    width: u16,
    height: u16,
    title: &str,
    body: &[String],
    theme: &Theme,
) {
    overlay_box_selected(base, width, height, title, body, theme, None);
}

/// [`overlay_box`] with one body row marked selected: pi's selectors paint
/// the selected row in the `selectedBg` background with the accent text
/// (`theme.bg("selectedBg", …)` in `session-selector.ts` /
/// `tree-selector.ts`, `getSelectListTheme`'s `selectedText`).
///
/// `selected` is an index into `body` (the caller's rows, before any hint
/// rows the picker appends - pass `None` to paint nothing).
pub fn overlay_box_selected(
    base: &mut [String],
    width: u16,
    height: u16,
    title: &str,
    body: &[String],
    theme: &Theme,
    selected: Option<usize>,
) {
    let options = dialog_overlay_options(height);
    let _ = &options;
    overlay_box_shell(
        base,
        width,
        height,
        DialogShell {
            title,
            ..DialogShell::default()
        },
        body,
        theme,
        selected,
    );
}

/// The dialog frame's layout: the one option set every host dialog is drawn
/// with, named so a widget that renders **into** the frame can ask for the
/// width it will be given ([`dialog_inner_width`]) instead of guessing.
fn dialog_overlay_options(height: u16) -> lca_tui::engine::core::OverlayOptions<'static> {
    lca_tui::engine::core::OverlayOptions {
        width: Some(lca_tui::engine::core::SizeValue::Percent(80)),
        min_width: Some(24),
        max_height: Some(lca_tui::engine::core::SizeValue::Abs(height)),
        margin: 2,
        ..Default::default()
    }
}

/// The cells a host dialog's body rows have to paint in, for a terminal
/// `width`: [`picker_inner_width`]'s rule, applied to the dialog frame.
///
/// The modal editor needs this because it lays its own rows out (wrapping and
/// the caret are the editor's, not the frame's): rendering wider than the frame
/// would hand the frame a row to wrap, and the caret that rides it would land on
/// a wrapped segment instead of the cell the user is typing at.
pub fn dialog_inner_width(term_width: u16) -> u16 {
    let options = dialog_overlay_options(1);
    let rect = resolve_overlay_layout(&options, term_width, 1, 1);
    rect.width.saturating_sub(4)
}

/// A badge in the bottom rule's **tail** (gh #407 §4.2): the mode an editor is
/// in, where pi's `modal-editor.ts` writes it.
pub type BottomBadge<'a> = (&'a str, Role);

/// The six parts of the dialog frame (gh #407 §4.6), in the order a reader scans
/// them: the top rule, its title with a **right-aligned caption** (a status pill
/// or a counter), the **filter row** when the dialog filters, the body slot, the
/// **action compass** directly above the bottom rule, and the bottom rule.
///
/// # Why one value rather than seven parameters
///
/// Every dialog already reached one painter, so the *borders* were shared and the
/// captions were not: each caller chose where its hint sentence went, and half of
/// them put it inside the body as a plain row - readable, but never in the same
/// place twice. Passing the shell as a value is what makes "the hint is one row
/// above the bottom rule" a property of the frame instead of a habit of the
/// caller, and the same for the caption. `Default` is the old frame (a title
/// only), so a dialog that passes nothing keeps the frame it had.
#[derive(Debug, Clone, Copy, Default)]
pub struct DialogShell<'a> {
    /// The top rule's left tail: what this dialog is.
    pub title: &'a str,
    /// The top rule's right tail: a state, a count, a window (`3/42`).
    pub caption: Option<&'a str>,
    /// The filter/search row, when the dialog filters. Drawn by the frame so it
    /// sits between the title and the body in every dialog that has one.
    pub search: Option<&'a str>,
    /// The action compass: what each key does, in this dialog, right now.
    /// Dim, one row, directly above the bottom rule.
    pub legend: Option<&'a str>,
    /// The mode badge on the bottom rule's tail (gh #407 §4.2).
    pub badge: Option<BottomBadge<'a>>,
}

/// The shell's own rows, wrapped to `inner`: the filter row and the action
/// compass.
///
/// **Wrapped, not truncated.** The compass names the keys this dialog answers to,
/// and a key that fell off the right edge would be a key nobody presses - the
/// same failure `HINT_SETTINGS_SEARCH`'s comment records for an unnamed key. So
/// the frame spends as many rows as the compass needs, and the body budget is
/// asked for that many ([`overlay_box_placed`]).
fn shell_rows(shell: &DialogShell<'_>, inner: usize) -> (Vec<String>, Vec<String>) {
    let search = shell
        .search
        .map(|search| wrap_text_with_ansi(&format!("⌕ {search}"), inner))
        .unwrap_or_default();
    let legend = shell
        .legend
        .map(|legend| wrap_text_with_ansi(legend, inner))
        .unwrap_or_default();
    (search, legend)
}

/// Draw one dialog in the shared shell.
///
/// The one entry every dialog goes through; [`overlay_box`],
/// [`overlay_box_selected`] and [`overlay_box_badged`] are the older shapes and
/// are now adapters over it, so a dialog cannot opt out of a part by calling an
/// older function - it can only pass `None`, which is a decision in the shell's
/// own vocabulary.
#[allow(clippy::too_many_arguments)] // the frame's inputs; a struct would rename them
pub fn overlay_box_shell(
    base: &mut [String],
    width: u16,
    height: u16,
    shell: DialogShell<'_>,
    body: &[String],
    theme: &Theme,
    selected: Option<usize>,
) {
    let options = dialog_overlay_options(height);
    overlay_box_placed(base, width, height, &shell, body, theme, selected, &options);
}

/// The cells one frame row has for its content, for a resolved box width.
fn frame_inner(w: usize) -> usize {
    w.saturating_sub(4)
}

/// [`overlay_box`] with a badge in the bottom rule's tail.
///
/// The **placement** is pi's and is the whole point of the seam: the badge is
/// not a new row (a row costs the user a line of their terminal for one word),
/// it overwrites the bottom rule's tail - the mirror of the title, which sits in
/// the top rule's left tail. The corners stay: an overwritten corner would leave
/// the frame visually open, and a rule that stops short reads as a broken box.
pub fn overlay_box_badged(
    base: &mut [String],
    width: u16,
    height: u16,
    title: &str,
    body: &[String],
    badge: Option<BottomBadge<'_>>,
    theme: &Theme,
) {
    overlay_box_shell(
        base,
        width,
        height,
        DialogShell {
            title,
            badge,
            ..DialogShell::default()
        },
        body,
        theme,
        None,
    );
}

/// The picker's layout options: one rule for the painter and the
/// mouse hit box, so they can never disagree (gh #167's comment
/// made flesh - the mouse builds these through this helper too).
pub fn picker_overlay_options(
    height: u16,
    above_rows: usize,
) -> lca_tui::engine::core::OverlayOptions<'static> {
    lca_tui::engine::core::OverlayOptions {
        width: Some(lca_tui::engine::core::SizeValue::Percent(80)),
        min_width: Some(24),
        max_height: Some(lca_tui::engine::core::SizeValue::Abs(height)),
        margin: 2,
        anchor: Some(lca_tui::engine::core::Anchor::BottomCenter),
        offset_y: -(i32::try_from(above_rows).unwrap_or(i32::MAX)),
        ..Default::default()
    }
}

/// The cells a picker's rows have to paint in, for a terminal `width`
/// (gh #394): the same overlay layout the painter resolves, minus the
/// frame's two border cells and two padding cells per side.
///
/// The tree navigator needs this because its rows clamp and pan
/// horizontally; deriving the number here keeps one layout rule behind
/// both the frame and the row arithmetic, so a row can never be painted
/// wider than the box that holds it.
pub fn picker_inner_width(term_width: u16) -> u16 {
    let options = picker_overlay_options(1, 0);
    let rect = resolve_overlay_layout(&options, term_width, 1, 1);
    rect.width.saturating_sub(4)
}

/// The rolling window over a picker's items (gh #226, pi's
/// `getVisibleRange` in `select-list.ts`): `selected` centered when
/// there is room, clamped at both ends. Pure, so the painter and the
/// mouse derive the same window from the same inputs.
pub fn picker_window(
    items_len: usize,
    selected: Option<usize>,
    max_visible: usize,
) -> (usize, usize) {
    let max_visible = max_visible.max(1);
    if items_len == 0 {
        return (0, 0);
    }
    let selected = selected.unwrap_or(0).min(items_len.saturating_sub(1));
    let half = max_visible / 2;
    let start = selected
        .saturating_sub(half)
        .min(items_len.saturating_sub(max_visible));
    let end = (start + max_visible).min(items_len);
    (start, end)
}

/// [`overlay_box_selected`] anchored above the composer (gh #16): the
/// box's bottom sits `above_rows` rows above the viewport bottom - pi's
/// bottom-anchored picker shape - so a tall notice is overlaid, never
/// stacked under.
///
/// Tall bodies roll (gh #226): the last two rows are the picker's
/// pinned hint rows, everything above them windows around `selected`,
/// and the frame always closes with scroll counts. Returns the painted
/// `(start, end, content_height)` the mouse hit test reads back.
///
/// The window is sticky (gh #230): when `keep` carries the painted
/// window and the selection sits inside it, the window holds -
/// hover highlights in place instead of recentering the list under
/// a stationary cursor. Wheel and keys rescroll by leaving it.
// The nine inputs are the picker's contract plus its anchor offset;
// a parameter struct would only rename them.
#[allow(clippy::too_many_arguments)]
pub fn overlay_box_picker(
    base: &mut [String],
    width: u16,
    height: u16,
    title: &str,
    body: &[String],
    theme: &Theme,
    selected: Option<usize>,
    above_rows: usize,
    keep: Option<(usize, usize)>,
    legend: &str,
    footer: &[String],
) -> (usize, usize, u16) {
    let options = picker_overlay_options(height, above_rows);
    // Gh #386 gap 3: whether there is room for a footer is decided **before** the
    // painter, by [`picker_footer_fits`], because only the caller can choose what to
    // put on the hint line instead. So the footer arriving here is one that already
    // fits, and `footer_rows` is simply it.
    let footer_rows = footer;
    let mut body: std::borrow::Cow<'_, [String]> = std::borrow::Cow::Borrowed(body);
    if !footer_rows.is_empty() {
        // Gh #407 §4.6: the footer is pinned furniture after the items. It used to
        // be spliced out of the caller's last two body rows (a blank and the hint),
        // which only worked because the hint was body text; the legend is the
        // frame's now, so the footer simply follows the items.
        let mut extended = body.into_owned();
        extended.extend_from_slice(footer_rows);
        body = std::borrow::Cow::Owned(extended);
    }
    let body = body.as_ref();
    // The width first (it does not depend on the height), so the legend wraps
    // against the box it will be drawn in and the height can count its rows.
    let provisional = resolve_overlay_layout(&options, width, height, 1);
    let inner = frame_inner(provisional.width as usize);
    // The legend's rows, wrapped against the width the box will have. The shell
    // itself is built once, below, when its title and caption are final.
    let (_, legend_rows) = shell_rows(
        &DialogShell {
            legend: Some(legend),
            ..DialogShell::default()
        },
        inner,
    );
    // The granted height bounds the window: two frame rows, the legend's rows
    // (it wraps), and at least one item row visible.
    let legend_height = u16::try_from(legend_rows.len()).unwrap_or(u16::MAX);
    let content_height = u16::try_from(body.len())
        .unwrap_or(u16::MAX)
        .saturating_add(2)
        .saturating_add(legend_height);
    let rect = resolve_overlay_layout(&options, width, height, content_height);
    // The footer never scrolls, so the item count stops before it. The frame's
    // rows are two rules plus the wrapped legend; the caller's hint rows are gone
    // (the shell draws the legend), so this is one row smaller than it was.
    let pinned_tail = footer_rows.len();
    let items_len = body.len().saturating_sub(pinned_tail);
    let frame_rows_count = 2usize.saturating_add(legend_rows.len());
    // The frame's rows are the two rules and the legend's wrapped rows; the rest
    // of the clamped height is the list. (The clamp is the terminal's, which is
    // what the anchor offset then places above the composer.)
    let max_items = (rect.height as usize)
        .saturating_sub(frame_rows_count)
        .max(1);
    let (mut start, mut end) = picker_window(items_len, selected, max_items);
    // gh #230: a selection inside the painted window keeps it. The
    // hit test only ever reports painted rows, so a hover always
    // lands inside and never rescrolls; keys and wheel leave it.
    if let Some((prev_start, prev_end)) = keep {
        let size = end.saturating_sub(start);
        let covers = selected.is_some_and(|at| at >= prev_start && at < prev_end);
        if prev_end.saturating_sub(prev_start) == size && prev_end <= items_len && covers {
            start = prev_start;
            end = prev_end;
        }
    }
    // Wrap the window's rows; the selected row fills first so it is
    // always visible, then the rows above and below split the rest.
    let wrap_row =
        |index: usize| -> Vec<String> { wrap_text_with_ansi(&linkify_urls(&body[index]), inner) };
    let mut visible: Vec<(usize, String)> = Vec::new();
    if items_len > 0 {
        let selected_row = selected
            .filter(|s| *s < items_len)
            .unwrap_or(start.min(items_len.saturating_sub(1)));
        // Wrap once per row; take lines around the selected row with
        // leftovers flowing both ways, so a short side never starves
        // the other. A partially shown row still maps (its owner rides
        // every line).
        let rows: Vec<Vec<String>> = (start..end).map(wrap_row).collect();
        let at = |index: usize| &rows[index - start];
        let mut selected_lines = at(selected_row).clone();
        let mut budget = max_items;
        if selected_lines.len() > budget {
            selected_lines.truncate(budget);
        }
        budget -= selected_lines.len();
        let above_lines: usize = (start..selected_row).map(|index| at(index).len()).sum();
        let below_lines: usize = ((selected_row + 1)..end).map(|index| at(index).len()).sum();
        let mut above_take = (above_lines).min(budget - (below_lines).min(budget / 2));
        let below_take = (below_lines).min(budget - above_take);
        above_take += (above_lines - above_take).min(budget - above_take - below_take);
        let mut above: Vec<(usize, String)> = Vec::new();
        let mut take = above_take;
        for index in (start..selected_row).rev() {
            for line in at(index).iter().rev() {
                if take == 0 {
                    break;
                }
                above.push((index, line.clone()));
                take -= 1;
            }
            if take == 0 {
                break;
            }
        }
        above.reverse();
        let mut below: Vec<(usize, String)> = Vec::new();
        let mut take = below_take;
        for index in (selected_row + 1)..end {
            for line in at(index) {
                if take == 0 {
                    break;
                }
                below.push((index, line.clone()));
                take -= 1;
            }
            if take == 0 {
                break;
            }
        }
        visible.extend(above);
        visible.extend(selected_lines.into_iter().map(|line| (selected_row, line)));
        visible.extend(below);
        if let Some((first, _)) = visible.first() {
            start = *first;
        }
        if let Some((last, _)) = visible.last() {
            end = last + 1;
        }
    }
    // The pinned tail never scrolls: items, then the pinned rows.
    let mut windowed: Vec<(usize, String)> = visible;
    for (offset, line) in body.iter().enumerate().skip(items_len) {
        windowed.push((offset, line.clone()));
    }
    // The shell's caption is the window, not "▲ n more" bolted onto the title:
    // one right-aligned counter, in one place, for every list dialog.
    // A picker's body carries its own furniture rows (a `search:` header, a
    // `(1/2)` match line), so a frame-derived `n/m` would count them as items and
    // lie. Its window state stays where it was - the `▲`/`▼` notes - and the
    // caption is passed by dialogs that own a true counter (the questionnaire's
    // progress, a select's matches, the countdown).
    let title = if start > 0 {
        format!("{title}  ▲ {start} more")
    } else {
        title.to_string()
    };
    // Only the title: the legend's rows were computed above (wrapped against this
    // box's width) and are handed to the painter directly, so setting the field
    // here as well would be a second copy of the same fact - and a dead one.
    let shell = DialogShell {
        title: &title,
        ..DialogShell::default()
    };
    let bottom_note = if end < items_len {
        Some(format!("▼ {} more", items_len - end))
    } else {
        None
    };
    // Re-resolve so the box hugs the windowed content; the anchor is
    // the same, so the mouse derives the identical rect.
    // The box is its body, the legend's rows, and the two rules (gh #407 §4.6).
    let windowed_height = u16::try_from(windowed.len())
        .unwrap_or(u16::MAX)
        .saturating_add(u16::try_from(legend_rows.len()).unwrap_or(u16::MAX))
        .saturating_add(2);
    let rect = resolve_overlay_layout(&options, width, height, windowed_height);
    overlay_box_placed_windowed(
        base,
        &rect,
        &shell,
        &(Vec::new(), legend_rows),
        &windowed,
        theme,
        selected,
        bottom_note.as_deref(),
    );
    (start, end, windowed_height)
}

/// The shared box painter behind [`overlay_box_selected`] and
/// [`overlay_box_picker`]: one layout rule per caller, one painter.
#[allow(clippy::too_many_arguments)] // one painter, and every argument is a decision it makes
fn overlay_box_placed(
    base: &mut [String],
    width: u16,
    height: u16,
    shell: &DialogShell<'_>,
    body: &[String],
    theme: &Theme,
    selected: Option<usize>,
    options: &lca_tui::engine::core::OverlayOptions,
) {
    // Gh #373 gap 3: **wrap first, then size.** The height used to come from
    // `body.len()` - the *unwrapped* line count - while the painter drew one row per
    // *wrapped* segment. A modal with one long line was therefore laid out three rows
    // tall and painted seven, so the paint ran past its own rect: the bottom border
    // could fall outside the frame entirely, and `click_modal` (which sized from the
    // same unwrapped number) rejected clicks on rows that were visibly inside the box.
    //
    // This is a **convergence**, not a second implementation: the windowed caller above
    // already did exactly this - wrap, count the rows, then resolve the rect. The rows
    // are computed once and handed to the one painter, so the height and the paint
    // cannot disagree.
    //
    // The wrap needs `inner`, which needs `w`, which needs `rect` - so the width is
    // resolved first from a minimal height and the height re-resolved from the rows.
    // `width` does not depend on the content height, so the second resolve agrees with
    // the first about `w`/`inner`.
    let provisional = resolve_overlay_layout(options, width, height, 1);
    let inner = (provisional.width as usize).saturating_sub(4);

    // A full frame: pi's selectors draw complete boxes (DynamicBorder),
    // and a left-only border reads as a half-drawn frame.
    let mut box_lines: Vec<(usize, String)> = Vec::new();
    for (index, line) in body.iter().enumerate() {
        // gh #178: a raw URL linkifies before the wrap, so every wrapped
        // segment re-opens the full link and clicks open the whole URL.
        for wrapped in wrap_text_with_ansi(&linkify_urls(line), inner) {
            // The **inner cells only**: the painter draws the side rules for
            // every row of every dialog (gh #407 §4.6). The picker path always
            // handed over bare text, so its rows used to paint without sides -
            // a frame that closes on two edges and not the other two.
            box_lines.push((index, wrapped));
        }
    }
    // The frame's own extra rows (the filter row and the legend) come out of the
    // body budget **here**, once: a caller that spends rows on chrome of its own
    // would be the second place this subtraction lives. `inner` does not depend
    // on the height, so wrapping them against the provisional width is final.
    let (search_rows, legend_rows) = shell_rows(shell, inner);
    let extras = search_rows.len().saturating_add(legend_rows.len());
    let (box_lines, bottom_note) = truncate_to_height(box_lines, options, width, height, extras);
    let content_height = u16::try_from(box_lines.len())
        .unwrap_or(u16::MAX)
        .saturating_add(2)
        .saturating_add(u16::try_from(extras).unwrap_or(0));
    let rect = resolve_overlay_layout(options, width, height, content_height);
    overlay_box_placed_windowed(
        base,
        &rect,
        shell,
        &(search_rows, legend_rows),
        &box_lines,
        theme,
        selected,
        bottom_note.as_deref(),
    );
}

/// Trim wrapped body rows to what the box can actually show, and report the
/// shortfall for the bottom border (gh #373 gap 3).
///
/// Once wrapping is counted, a long body can exceed the terminal. `resolve_overlay_layout`
/// clamps the box's *height*, but clamping the height alone leaves the extra rows to be
/// dropped wherever the clipping lands - which is how a box ends up **without a bottom
/// border**, the same defect one step out. So the content is trimmed here, deliberately,
/// and the number left over is returned for the frame to report.
///
/// The bottom border carries a `… n more` note so the box never silently loses lines: the
/// frame stays closed and says what is missing. Zero hidden rows means no note, which is
/// why this returns `Option<String>`.
fn truncate_to_height(
    rows: Vec<(usize, String)>,
    options: &lca_tui::engine::core::OverlayOptions,
    width: u16,
    height: u16,
    extras: usize,
) -> (Vec<(usize, String)>, Option<String>) {
    // Ask the layout for the **tallest box this terminal allows** (content = the
    // whole screen), so the clamp is read from the one function that owns it rather
    // than re-derived here. Two rows go to the borders, `extras` to the shell's own
    // rows (the filter row and the legend).
    let tallest = resolve_overlay_layout(options, width, height, u16::MAX);
    let max_rows = (tallest.height as usize).saturating_sub(2 + extras);
    if rows.len() <= max_rows {
        return (rows, None);
    }
    let hidden = rows.len() - max_rows;
    let mut kept = rows;
    kept.truncate(max_rows);
    (kept, Some(format!("… {hidden} more")))
}

/// Fit one frame caption (`title` or the scroll note) into the box
/// width, so an indicator never pushes the border off-screen.
fn fit_caption(text: &str, inner: usize) -> String {
    let plain = text.to_string();
    if visible_width(&plain) <= inner {
        return plain;
    }
    lca_tui::engine::text::truncate_to_width(&plain, inner, "…", false)
}

/// The shared painter: a closed frame around pre-wrapped `(owner,
/// line)` rows. `owner` is the body index for selection and mouse
/// mapping (`usize::MAX` never matches a selection).
#[allow(clippy::too_many_arguments)] // one painter: six frame parts and the body
fn overlay_box_placed_windowed(
    base: &mut [String],
    rect: &lca_tui::engine::core::Rect,
    shell: &DialogShell<'_>,
    frame_rows: &(Vec<String>, Vec<String>),
    box_lines: &[(usize, String)],
    theme: &Theme,
    selected: Option<usize>,
    bottom_note: Option<&str>,
) {
    let w = rect.width as usize;
    let inner = frame_inner(w);
    let (search_rows, legend_rows) = frame_rows;
    // Each painted row: its owner (`usize::MAX` = frame) and its **cells**. Frame
    // rows arrive complete (rules, styled captions); body rows arrive as bare
    // inner text and the painter adds the side rules, so one rule draws every
    // edge of every dialog.
    let mut owner: Vec<usize> = Vec::new();
    let mut lines: Vec<String> = Vec::new();
    lines.push(top_rule(w, inner, shell.title, shell.caption, theme));
    owner.push(usize::MAX);
    for search in search_rows {
        lines.push(frame_row(inner, search, theme.role(Role::Accent), theme));
        owner.push(usize::MAX);
    }
    for (index, line) in box_lines {
        let pad = inner.saturating_sub(visible_width(line));
        lines.push(format!("│ {line}{} │", " ".repeat(pad)));
        owner.push(*index);
    }
    for legend in legend_rows {
        lines.push(frame_row(inner, legend, theme.role(Role::Dim), theme));
        owner.push(usize::MAX);
    }
    let bottom = bottom_rule(w, inner, bottom_note, shell.badge, theme);
    lines.push(bottom);
    owner.push(usize::MAX);

    let col = rect.col as usize;
    let top = rect.row as usize;
    // R4: the diff renderer writes only the spans that changed, so a cell
    // without an explicit style inherits whatever SGR the terminal last
    // saw - which is how transcript colors used to bleed into dialogs (and
    // dialog borders into the transcript beside them). Every dialog row is
    // therefore painted whole: a reset, the frame in the border role, a
    // reset, and then the untouched fragments on either side.
    let border = theme.role(Role::Border);
    let accent = theme.role(Role::Accent);
    let selected_bg = theme.bg(Role::SelectedBg);
    for (i, line) in lines.iter().enumerate() {
        let row = top + i;
        if let Some(base_line) = base.get_mut(row) {
            let before = slice_by_column(base_line, 0, col, false);
            let before = format!(
                "{before}{}",
                " ".repeat(col.saturating_sub(visible_width(&before)))
            );
            let after_start = col + visible_width(line);
            let after = slice_by_column(base_line, after_start, 10_000, false);
            let pad = " ".repeat(w.saturating_sub(visible_width(line)));
            let row_text = if selected == Some(owner[i]) {
                // Frame in the border role, the row's cells in accent on the
                // selected background - so the highlight stops at the frame like
                // pi's. The cells are `inner` wide by construction now (the
                // painter drew the rules), so there is nothing to peel off.
                let cells = slice_by_column(line, 2, inner, false);
                format!(
                    "{}{}{}",
                    border("│ "),
                    selected_bg(&accent(&cells)),
                    border(" │")
                )
            } else {
                border(&format!("{line}{pad}"))
            };
            *base_line = format!("{before}{SEGMENT_RESET}{row_text}{SEGMENT_RESET}{after}");
        }
    }
}

/// The top rule: the title in its left tail, the caption in its right one.
///
/// The caption is dropped - not truncated into the title - when the box cannot
/// hold both plus a cell of rule between them: a pill that overwrote its own
/// title would be the "different chrome in every dialog" this shell exists to
/// remove.
fn top_rule(w: usize, inner: usize, title: &str, caption: Option<&str>, theme: &Theme) -> String {
    let border = theme.role(Role::Border);
    let title = fit_caption(title, inner);
    let left = format!("╭─ {title} ");
    let caption = caption
        .map(|caption| fit_caption(caption, inner))
        .filter(|caption| !caption.is_empty());
    let right = match &caption {
        Some(caption) if w > visible_width(&left) + visible_width(caption) + 2 => {
            format!(" {}{}", theme.role(Role::Accent)(caption), border(" ╮"))
        }
        _ => border("╮"),
    };
    let fill = w.saturating_sub(visible_width(&left) + visible_width(&right));
    format!("{}{}{}", border(&left), border(&"─".repeat(fill)), right)
}

/// One full-width frame row inside the box: a filter row or the action compass.
///
/// Its content is styled in `style` and the frame in the border role, so a
/// caption reads as a state and the compass reads as help rather than as body
/// text the user could select.
fn frame_row(inner: usize, text: &str, style: crate::theme::StyleFn, theme: &Theme) -> String {
    let border = theme.role(Role::Border);
    let text = fit_caption(text, inner);
    let pad = inner.saturating_sub(visible_width(&text));
    format!(
        "{}{}{}",
        border("│ "),
        style(&format!("{text}{}", " ".repeat(pad))),
        border(" │")
    )
}

/// The bottom frame rule: the clip note (if any) in its left tail, the badge
/// (if any) in its right tail, corners kept.
///
/// Both captions take room from the rule *between* them; when the box is too
/// narrow for both, the note wins - it reports lost content, and a mode badge is
/// never worth hiding "… n more" for. The badge is styled in its own role, so it
/// reads as a state and not as part of the frame.
fn bottom_rule(
    w: usize,
    inner: usize,
    note: Option<&str>,
    badge: Option<BottomBadge<'_>>,
    theme: &Theme,
) -> String {
    let note = note.map(|note| fit_caption(note, inner));
    let left = match &note {
        Some(note) if !note.is_empty() => format!("╰─ {note} "),
        _ => "╰".to_string(),
    };
    let left_w = visible_width(&left);
    // The badge takes the tail when there is room for it, a cell of rule beside
    // it and the corner. When there is not, the **note** wins: it reports
    // content the frame could not show, and a mode name is never worth hiding
    // that for.
    let badge = badge
        .filter(|(label, _)| w >= left_w + visible_width(label) + 3)
        .map(|(label, role)| (fit_caption(label, w.saturating_sub(left_w + 3)), role));
    let right = match badge {
        Some((label, role)) => format!("{}╯", theme.role(role)(&label)),
        None => "╯".to_string(),
    };
    // Every cell of the rule, between the two captions: the width is the frame's,
    // and the corners are never overwritten (pi's editors have no right corner to
    // lose; this frame does).
    let fill = w.saturating_sub(left_w + visible_width(&right));
    format!("{left}{}{right}", "─".repeat(fill))
}

/// Splice an overlay segment into a base row at the seam (gh #238):
/// the one place the layer contract lives, so call sites cannot drift.
/// Entry reset opens the segment in clean state (no bleed in from the
/// base row); the segment pads to exactly `width` columns (no
/// transparency gaps); exit reset closes it (no bleed out); the right
/// slice re-arms the base row's own state through `pending_ansi`
/// (FR-UI-23's mechanism). `x` is the segment's start column.
///
/// **`x` is honoured on short rows** (gh #373 bug 1). `before` used to be
/// only `slice_by_column(base, 0, x)` with no pad, so a base row shorter
/// than `x` - which is most rows, since a row's *text* is usually shorter
/// than the column an overlay is placed at - put the segment right after the
/// text instead of at the column it was placed at. The drawer tab `◀` and the
/// `↓ Jump to latest message` indicator were both drawn wherever the line
/// happened to end.
///
/// The pad is the same three lines its two neighbours already used
/// ([`side_panel`] and the tooltip placement in `chat_render`), which is why
/// this is convergence rather than a third shape. Widening the row to reach
/// `x` is deliberate: an overlay must be where it was placed, and a row whose
/// text stopped early is a row with room after it.
///
/// The wide-character seams are handled by the slices themselves -
/// [`slice_by_column`] with `strict = false` keeps a grapheme that straddles a
/// boundary, which is why the *left* seam pads to the measured width of what
/// survived rather than to `x` blindly, and why the *right* slice starts after
/// what the segment actually drew.
pub fn splice_segment(base: &str, x: usize, width: usize, segment: &str) -> String {
    use lca_tui::engine::text::truncate_to_width;
    // Gh #373 bugs 1 and 2: both slices go through `extract_segments`, which
    // already has the two properties this seam needs and which two neighbours
    // (`side_panel`, the tooltip) were compensating for by hand.
    //
    // * `before` is **strict** by construction there (`current_col + w <=
    //   before_end`), so a 2-cell glyph straddling `x` is dropped rather than
    //   half-kept. With `slice_by_column(strict = false)` it survived, `before`
    //   measured one cell wider than `x`, and the segment shifted a column right
    //   (and the row overflowed).
    // * `after` re-arms through `AnsiCodeTracker`, which emits the **net** style
    //   entering the slice instead of every code seen before it - so a style the
    //   base row had already closed does not come back (bug 2).
    //
    // Both are `strict = false` for the *glyph* decision the brief calls for on
    // the right seam: taking the net style is independent of whether a trailing
    // glyph is kept.
    // `after_len` is "everything from here" - `extract_segments` treats `0` as
    // "nothing after", so the length must be a real (large) bound.
    let (before, _, after, _) =
        extract_segments(base, x, x.saturating_add(width), usize::MAX / 2, false);
    // Gh #373 bug 1: pad to `x`, measured in cells. `before` is now at most `x`
    // wide, so this fills the short-row case exactly.
    let before = format!(
        "{before}{}",
        " ".repeat(x.saturating_sub(visible_width(&before)))
    );
    let segment = truncate_to_width(segment, width, "", false);
    let segment = format!(
        "{segment}{}",
        " ".repeat(width.saturating_sub(visible_width(&segment)))
    );
    format!("{before}{SEGMENT_RESET}{segment}{SEGMENT_RESET}{after}")
}

/// Composite a side panel into the right column of every line (gh
/// #238: each row splices at the seam, so transcript bands cannot
/// bleed into the panel and panel rows always close cleanly).
/// The extension side panel (gh #207, tinted by gh #237): a `│`
/// border in [`Role::Border`] plus panel cells on a [`Role::SidePanel`]
/// tint that covers the transcript behind them - empty rows pad with
/// tinted spaces, so nothing bleeds through. One [`splice_segment`]
/// seam per row keeps the #238 reset hygiene.
pub fn side_panel(base: &mut [String], width: u16, panel: &[String], theme: &Theme) {
    let panel_w = panel_width(width);
    let col = (width as usize).saturating_sub(panel_w);
    let tint = theme.bg(Role::SidePanel);
    let edge = theme.role(Role::Border);
    for (i, base_line) in base.iter_mut().enumerate() {
        let text = panel.get(i).map(String::as_str).unwrap_or("");
        let content_w = panel_w.saturating_sub(2);
        let text = lca_tui::engine::text::truncate_to_width(text, content_w, "…", false);
        // Pad the base side first (the seam keeps the caller's
        // alignment), then splice the bordered, tinted panel span to
        // full width over the padded row.
        let before = slice_by_column(base_line, 0, col, false);
        let before = format!(
            "{before}{}",
            " ".repeat(col.saturating_sub(visible_width(&before)))
        );
        let padded = format!("{before}{}", " ".repeat(panel_w));
        let fill = content_w.saturating_sub(visible_width(&text));
        let span = tint(&format!("{} {text}{}", edge("│"), " ".repeat(fill)));
        *base_line = splice_segment(&padded, col, panel_w, &span);
    }
}

/// The extension panel's width (gh #207): one rule for the paint
/// and the drawer tab, so they can never disagree.
pub fn panel_width(width: u16) -> usize {
    40usize.min(width as usize / 2)
}

/// A tooltip's wrap width (gh #210): past this the text wraps.
pub const TOOLTIP_MAX_WIDTH: usize = 40;

/// Wrap tooltip text into lines (gh #210): manual newlines split, long
/// lines wrap at `max` columns.
pub fn tooltip_lines(text: &str, max: usize) -> Vec<String> {
    let mut out = Vec::new();
    for part in text.split('\n') {
        let wrapped = lca_tui::engine::text::wrap_text_with_ansi(part, max.max(1));
        if wrapped.is_empty() {
            out.push(String::new());
        } else {
            out.extend(wrapped);
        }
    }
    out
}

/// Place a tooltip block (gh #210): below-right of the pointer when it
/// fits, flipping above/left past the edges, always clamped inside the
/// frame. `(W, H)` frame, `(mx, my)` pointer, `(tw, th)` block.
pub fn tooltip_place(w: u16, h: u16, mx: u16, my: u16, tw: usize, th: usize) -> (u16, u16) {
    let (w, h) = (w as usize, h as usize);
    let x = if (mx as usize) < w.saturating_sub(tw) {
        mx as usize + 1
    } else {
        (mx as usize).saturating_sub(tw)
    };
    let y = if (my as usize) < h.saturating_sub(th) {
        my as usize + 1
    } else {
        (my as usize).saturating_sub(th)
    };
    let x = x.min(w.saturating_sub(tw)).min(w.saturating_sub(1));
    let y = y.min(h.saturating_sub(th)).min(h.saturating_sub(1));
    (x as u16, y as u16)
}

/// Paint a borderless tooltip block (gh #210): each line hugs its text
/// in the selected-background role with text-role ink - no frames, no
/// padding rows.
pub fn paint_tooltip(base: &mut [String], x: u16, y: u16, lines: &[String], theme: &Theme) {
    use lca_tui::engine::text::{slice_by_column, visible_width};
    let bg = theme.bg(crate::theme::Role::SelectedBg);
    let ink = theme.role(crate::theme::Role::Text);
    for (offset, line) in lines.iter().enumerate() {
        let Some(row) = base.get_mut(y as usize + offset) else {
            continue;
        };
        let width = visible_width(line);
        if width == 0 {
            continue;
        }
        let before = slice_by_column(row, 0, x as usize, false);
        let before = format!(
            "{before}{}",
            " ".repeat((x as usize).saturating_sub(visible_width(&before)))
        );
        // gh #238: the tooltip splices at the seam, so the underlying
        // row cannot tint it and its background cannot leak right. The
        // padded row keeps the original tail past the splice point.
        let span = bg(&ink(line));
        let tail = slice_by_column(row, x as usize, 10_000, false);
        let padded = format!("{before}{tail}");
        *row = splice_segment(&padded, x as usize, width, &span);
    }
}

#[cfg(test)]
#[path = "render_tests.rs"]
mod tests;

#[cfg(test)]
mod picker_window_tests {
    use super::*;
    use lca_tui::engine::text::strip_terminal_sequences;

    // Verifies: gh #226 - the window centers `selected` with room,
    // clamps at both ends, and stays empty-safe.
    #[test]
    fn the_window_centers_and_clamps() {
        assert_eq!(picker_window(50, Some(25), 16), (17, 33));
        assert_eq!(picker_window(50, Some(2), 16), (0, 16));
        assert_eq!(picker_window(50, Some(49), 16), (34, 50));
        assert_eq!(picker_window(5, Some(4), 16), (0, 5));
        assert_eq!(picker_window(0, None, 16), (0, 0));
        assert_eq!(picker_window(50, None, 16), (0, 16));
    }

    /// The items only: gh #407 §4.6 moved the hint out of the body and into the
    /// frame's legend, so a body that still carried one would be *items* the
    /// painter windows - which is exactly what these rows are here to catch.
    fn tall_body(items: usize) -> Vec<String> {
        (0..items).map(|index| format!("item {index:02}")).collect()
    }

    fn stripped(base: &[String]) -> Vec<String> {
        base.iter()
            .map(|line| strip_terminal_sequences(line))
            .collect()
    }

    // Verifies: gh #226 - a 50-item picker on an 80x24 pane draws a
    // closed frame (both borders), the hint row, scroll counts, and
    // the selected row highlighted.
    #[test]
    fn a_tall_picker_keeps_frame_hints_and_selection() {
        let mut base = vec![".".repeat(80); 24];
        let (start, end, _) = overlay_box_picker(
            &mut base,
            80,
            24,
            "models",
            &tall_body(50),
            &Theme::plain(),
            Some(25),
            3,
            None,
            "hint row · enter select",
            &[],
        );
        assert!(
            start > 0 && end < 50,
            "windowed, not clipped: {start}..{end}"
        );
        let text = stripped(&base).join("\n");
        assert!(text.contains("╭─"), "top border draws");
        assert!(text.contains("▲"), "scroll-up indicator draws: {text}");
        assert!(text.contains("▼"), "scroll-down indicator draws: {text}");
        assert!(text.contains("╰─"), "bottom border draws");
        assert!(text.contains("hint row"), "the legend shows");
        assert!(text.contains("item 25"), "the selected row shows");
    }

    // Verifies: gh #226 - at the top there is no upward indicator and
    // the first rows show; at the bottom the reverse.
    #[test]
    fn the_indicators_track_the_window_edges() {
        let mut base = vec![".".repeat(80); 24];
        overlay_box_picker(
            &mut base,
            80,
            24,
            "models",
            &tall_body(50),
            &Theme::plain(),
            Some(0),
            3,
            None,
            "hint row · enter select",
            &[],
        );
        let text = stripped(&base).join("\n");
        assert!(!text.contains("▲"), "nothing above: {text}");
        assert!(text.contains("▼"), "plenty below");
        assert!(text.contains("item 00"), "starts at the top");

        let mut base = vec![".".repeat(80); 24];
        overlay_box_picker(
            &mut base,
            80,
            24,
            "models",
            &tall_body(50),
            &Theme::plain(),
            Some(49),
            3,
            None,
            "enter select",
            &[],
        );
        let text = stripped(&base).join("\n");
        assert!(text.contains("▲"), "plenty above: {text}");
        assert!(!text.contains("▼"), "nothing below: {text}");
        assert!(text.contains("item 49"), "ends at the bottom");
    }

    // Verifies: gh #226 - a short picker paints whole with a plain
    // frame (no indicators, no window).
    #[test]
    fn a_short_picker_paints_whole() {
        let mut base = vec![".".repeat(80); 24];
        let (start, end, _) = overlay_box_picker(
            &mut base,
            80,
            24,
            "models",
            &tall_body(3),
            &Theme::plain(),
            Some(1),
            3,
            None,
            "hint row · enter select",
            &[],
        );
        assert_eq!((start, end), (0, 3));
        let text = stripped(&base).join("\n");
        assert!(
            !text.contains("▲") && !text.contains("▼"),
            "no indicators: {text}"
        );
        assert!(text.contains("item 02"), "every row shows");
    }
}
