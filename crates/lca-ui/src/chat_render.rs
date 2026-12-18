//! The document and the viewport (gh #35), split from `chat.rs` for the
//! 1,200-line ceiling: `render`'s transcript/dock split, the fullscreen
//! viewport whose dock stays pinned while the transcript window alone
//! slices by scroll, the virtual scrollbar with pi's thumb geometry, and
//! the jump-to-bottom indicator.
//!
//! Main-screen mode keeps its contract untouched (FR-UI-24): it renders
//! the whole document bottom-anchored and lets the terminal's scrollback
//! own scrolling - only the fullscreen path splits.

//! The click outcome moved here from `chat.rs` (the 1,200-line ceiling):
//! `click_at` lives here, and so does its answer.

/// What a viewport click did (gh #11): clicking a reasoning-run row
/// toggles that run, like Ctrl+T; the jump indicator's row asks for the
/// live bottom. Alt-screen only - the main screen never captures the
/// mouse (gh35/gh33 contract), so it refuses every click.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClickOutcome {
    /// No clickable region under the cursor.
    Ignored,
    /// A popup offer was clicked and applied.
    SuggestionAccepted,
    /// A reasoning run toggled its visibility.
    ThinkingToggled,
    /// A tool card toggled its expansion.
    ToolToggled,
    /// The jump-to-bottom indicator was hit: return to the live bottom.
    JumpBottom,
    /// The scrollbar's ▲ stepper was hit: jump to the previous prompt.
    PreviousPrompt,
    /// The scrollbar's ▼ stepper was hit: jump to the next prompt.
    NextPrompt,
}

/// Keep a collapsed card stationary (gh #247): the shrink delta rides
/// the from-bottom scroll offset down, so collapsing a tall card holds
/// the clicked row instead of clamping the view at the log's top.
/// Growth needs no ride: `clamp_scroll`'s follow-end rule already adds
/// a growth delta on the next frame, so riding it here would count the
/// same rows twice and throw the view upward. Saturates at the live
/// bottom; `after >= before` holds. Pure so the viewport tests pin it
/// without a terminal.
pub fn anchor_scroll(scroll: u16, before: usize, after: usize) -> u16 {
    let shed = before.saturating_sub(after).min(u16::MAX as usize) as u16;
    scroll.saturating_sub(shed)
}

use lca_tui::engine::text::{get_active_background_ansi, truncate_to_width, visible_width};

use super::chat::Chat;
use crate::theme::Role;
use crate::transcript::EntryHit;
use crate::widget_lines;

/// One frame's virtual scrollbar (gh #35): where its thumb sits on the
/// transcript window's right margin.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ScrollbarGeometry {
    /// The column the scrollbar paints (the window's rightmost).
    pub column: u16,
    /// The track's height: how many top rows of the frame carry it
    /// (the transcript window - the selection needs to know which rows
    /// the adornment is on to keep it out of a copy).
    pub rows: u16,
    /// First thumb row within the track, 0-based.
    pub thumb_top: u16,
    /// Thumb height in rows.
    pub thumb_height: u16,
}

/// Crop every kitty image block that straddles either edge of the window
/// `[start, end)` (gh #324 gap 3).
///
/// Returns the document with those blocks' header rows rewritten into placements for
/// the visible band. Blocks fully inside the window are untouched, so a frame that
/// crops nothing emits exactly the bytes it did before.
///
/// `pixel_heights` maps a document row to the picture's true pixel height, for blocks
/// whose header row is present; a header that has scrolled above the window has no
/// entry and the crop falls back to the grid-derived height, which is a cell row
/// imprecise and still far better than drawing the whole picture for a one-row band.
/// A block the window had to crop: its document row and its rewritten line.
pub(crate) struct CroppedBlock {
    /// The document row whose line changed.
    pub(crate) row: usize,
    /// The placement it now carries.
    pub(crate) line: String,
}

/// Crop every kitty image block that straddles either edge of the window
/// `[start, end)` (gh #324 gap 3).
///
/// Returns **only the blocks whose line changed**, so a frame that crops nothing
/// allocates nothing. The caller applies them in place; an earlier version returned a
/// copy of the whole document, which cost a clone per frame and measurably slowed a
/// real-terminal row on a long transcript.
pub(crate) fn crop_image_blocks(
    transcript: &[String],
    pixel_heights: &std::collections::HashMap<usize, u32>,
    start: usize,
    end: usize,
) -> Vec<CroppedBlock> {
    let mut out = Vec::new();
    for (row, rows) in pixel_heights
        .keys()
        .filter_map(|row| {
            lca_tui::widgets::image::kitty_reserved_rows(transcript.get(*row)?)
                .map(|rows| (*row, rows))
        })
        .filter(|(row, rows)| {
            lca_tui::widgets::image::clip_band(*row, *rows, start, end)
                .is_some_and(|(hidden, visible)| hidden != 0 || visible != *rows)
        })
    {
        let Some((hidden, visible)) = lca_tui::widgets::image::clip_band(row, rows, start, end)
        else {
            continue;
        };
        let Some(cropped) = lca_tui::widgets::image::crop_kitty_line_px(
            &transcript[row],
            hidden,
            visible,
            pixel_heights.get(&row).copied(),
        ) else {
            continue;
        };
        // Where the placement has to go: the sequence lives on the header, so a
        // top-clipped block's placement moves onto its first **visible** row or the
        // slice cuts it away and the band shows nothing.
        if hidden > 0 && row < start {
            out.push(CroppedBlock {
                row,
                line: String::new(),
            });
            out.push(CroppedBlock {
                row: start.min(transcript.len().saturating_sub(1)),
                line: cropped,
            });
        } else {
            out.push(CroppedBlock { row, line: cropped });
        }
    }
    out
}

/// The scrollbar for a transcript of `content` rows in a `window`-row
/// window scrolled `from_bottom` rows up, at `width` - pi's own math
/// (`getScrollbarGeometry`): thumb height `round(track^2 / content)`
/// floored at 2, thumb offset `round(scrollTop / maxScrollTop * range)`
/// with `scrollTop` measured from the top of the content. `None` when
/// the transcript fits its window: nothing to position, so nothing to
/// draw (the hard rule's simplest case).
pub fn scrollbar_geometry(
    content: usize,
    window: usize,
    from_bottom: usize,
    width: u16,
) -> Option<ScrollbarGeometry> {
    if window == 0 || content <= window || width == 0 {
        return None;
    }
    let track = window as f64;
    let thumb_height = (2f64.min(track))
        .max((track * track / content as f64).round())
        .min(track) as u16;
    let max_scroll_top = (content - window) as f64;
    let scroll_top = max_scroll_top - from_bottom.min(content - window) as f64;
    let range = track - thumb_height as f64;
    let thumb_top = if max_scroll_top <= 0.0 {
        0
    } else {
        (scroll_top / max_scroll_top * range).round() as u16
    };
    Some(ScrollbarGeometry {
        column: width - 1,
        rows: window as u16,
        thumb_top,
        thumb_height,
    })
}

/// The scrollbar with pi's display modes (gh #82): `hidden` paints
/// nothing, `always` paints a full-track bar even when the transcript
/// fits, anything else is pi's auto geometry. One rule for the paint
/// side and the hit-test side, so they can never disagree.
pub fn scrollbar_geometry_mode(
    content: usize,
    window: usize,
    from_bottom: usize,
    width: u16,
    mode: &str,
) -> Option<ScrollbarGeometry> {
    if mode == "hidden" {
        return None;
    }
    match scrollbar_geometry(content, window, from_bottom, width) {
        Some(geometry) => Some(geometry),
        None if mode == "always" && window > 0 && width > 0 => Some(ScrollbarGeometry {
            column: width - 1,
            rows: window as u16,
            thumb_top: 0,
            thumb_height: window as u16,
        }),
        None => None,
    }
}

impl Chat {
    /// The document in two sections (gh #35): what scrolls - the
    /// transcript plus the extension status rows above the dock - and
    /// what does not: the dock (a blank row, the separator, the notice,
    /// the queued messages, the popup, the editor, the footer).
    pub(crate) fn sections(&self, width: u16) -> (Vec<String>, Vec<String>) {
        self.sections_for_protocol(width, lca_tui::widgets::image::detect_image_protocol())
    }

    /// [`Self::sections`] for an explicit image protocol (gh #324 gap 3).
    ///
    /// The protocol is a parameter for the same reason the transcript's is (gap 1):
    /// the kitty path is the one under test, and a box whose tmux has no graphics can
    /// only assert it by naming it. `sections` keeps the detected protocol, so the
    /// product path is unchanged.
    pub(crate) fn sections_for_protocol(
        &self,
        width: u16,
        protocol: lca_tui::widgets::image::ImageProtocol,
    ) -> (Vec<String>, Vec<String>) {
        // The crop is applied **before** the placement cache, because that cache
        // rewrites a header into a no-payload `a=p` form (gap 1) and a cropped header
        // *is* a placement - cropping afterwards would have nothing left to parse, and
        // cropping first means one rewrite per frame rather than two.
        let mut transcript = self.transcript.render_for_protocol_at(
            width,
            &self.theme,
            protocol,
            crate::transcript::RowStage::BeforePlacements,
        );
        // Gh #375 gap 3: **the prompt marker stops here.**
        //
        // The rows above still carry it, because `user_offsets` resolves a jump against
        // those exact rows and the image crop parses their columns. From this line on
        // the data is paint: a marker left in would cost a cell of the first content row
        // and, in plain mode, be the only escape byte in the frame - which is what the
        // `plain_mode_never_paints_color` row caught the moment the marker existed.
        crate::prompt_marker::strip_markers_in_place(&mut transcript);

        // The `footer` region rides with the fixed part of the frame: it is
        // status, not history.
        //
        // Gh #407 §4.4: the **region** is capped at three lines, not three
        // lines per extension - the catalog's row cap is what the dock's
        // layout arithmetic reserved, so two extensions cannot grow the dock
        // by composing. Registry order decides who fills it first, and the
        // cap is the host's (a guest cannot spend more rows by returning
        // more). Each line is cut to the frame width here, for the same
        // reason: a long row is elided, never wrapped into a second one.
        //
        // Gh #409 §4.1b: the plan HUD is host chrome in the same fixed
        // region, and it goes first - while a plan is active its rows are what
        // the reader is tracking. The combined cap is still the region's three
        // rows (slice 7), not three for each producer.
        let mut footer_rows = self.plan_hud_lines(width);
        // Gh #409 §4.2: the delegate fleet rides the same fixed footer region
        // after the plan HUD (host chrome) and before extension rows; the
        // combined take(3) below is still the region's cap.
        footer_rows.extend(self.fleet_lines(width));
        if let Some(render) = &self.world.options.render_regions {
            footer_rows.extend(render("footer").into_iter().flat_map(|(_name, tree)| {
                widget_lines(
                    &tree.nodes,
                    &crate::ext_widgets::widget_ctx(
                        &self.theme,
                        "footer",
                        width as usize,
                        &self.world.ext_scroll,
                    ),
                )
                .into_iter()
                .map(|line| truncate_to_width(&(self.theme.dim)(&line), width as usize, "…", false))
            }));
        }
        transcript.extend(footer_rows.into_iter().take(3));

        let mut dock = Vec::new();

        // Air above the dock; the separator row itself moved down to
        // cap the editor frame (gh #249), so spinner and dashes hug
        // the text they belong to instead of floating over notices.
        dock.push(String::new());
        // Gh #388: the border is a live mode signal. A leading `!` is
        // bashMode green, `!!` is dim (the same context boundary the
        // transcript card names), and anything else carries the thinking
        // heat ramp. Live because this reads the editor's text every frame.
        let trimmed = self.editor.text();
        let trimmed = trimmed.trim_start();
        let border = if trimmed.starts_with("!!") {
            self.theme.role(Role::Dim)
        } else if trimmed.starts_with('!') {
            self.theme.role(Role::BashMode)
        } else {
            crate::separator::separator_border(&self.theme, self.thinking_level().as_deref())
        };
        // (Separator air above; the top cap moved down to hug the
        // editor, gh #249.)

        // The search readout (gh #239, FR-UI-12): editor chrome
        // rendered from state — the query and match count live here,
        // never in history, and the catch-all notice row is gone.
        // Gh #371 bug 3: while it owns the keyboard its caret rides at the
        // insertion point; the match count follows the caret so the caret is
        // always on the last typed character.
        if let Some(query) = &self.search {
            let counts = if query.is_empty() {
                String::new()
            } else if self.search_matches.is_empty() {
                format!(
                    "  {}",
                    crate::empty_states::empty_state(
                        crate::empty_states::EmptySurface::TranscriptSearchNoMatches
                    )
                )
            } else {
                format!(
                    "  [{}/{}]",
                    self.search_index + 1,
                    self.search_matches.len()
                )
            };
            dock.push((self.theme.dim)(
                &self
                    .caret_row("  /", query, "", crate::chat_focus::Field::TranscriptSearch)
                    .replace(
                        lca_tui::engine::core::CURSOR_MARKER,
                        &format!("{}{counts}", lca_tui::engine::core::CURSOR_MARKER),
                    ),
            ));
        }

        // The pending-messages band (ADR-0038): queued commands show as
        // commands, never as messages (composer-polish fold-in). Gh #401:
        // the labels and the dequeue hint are pi's
        // (`updatePendingMessagesDisplay`), and a message parked by a
        // compaction sits in the same band, so one dock tells the whole
        // story of what is waiting.
        for pending in self.pending.iter().chain(self.compaction_queued.iter()) {
            if pending.is_command {
                dock.push((self.theme.dim)(&format!(
                    "  ⏳ [command] {}",
                    pending.text
                )));
                continue;
            }
            let mark = match pending.mode {
                lca_protocol::SubmitMode::Steer => "Steering",
                lca_protocol::SubmitMode::FollowUp => "Follow-up",
            };
            dock.push((self.theme.dim)(&format!("  ⏳ {mark}: {}", pending.text)));
        }
        // Gh #397 slice 2: a mid-write or removed custom theme file leaves the
        // last valid palette painted and says so here, without touching the
        // transcript; the next valid save clears it.
        if let Some(notice) = &self.theme_watch_notice {
            let row = format!("  {notice}");
            dock.push((self.theme.warn)(&truncate_to_width(
                &row,
                width as usize,
                "…",
                false,
            )));
        }
        let queued = self.pending.len() + self.compaction_queued.len();
        if queued > 0 {
            // The key comes from the live registry, so a rebound dequeue
            // still tells the truth (the rule /hotkeys follows).
            let key = self.keybindings.primary_key("app.message.dequeue");
            if key.is_empty() {
                dock.push((self.theme.dim)(&format!("  {queued} queued")));
            } else {
                dock.push((self.theme.dim)(&format!(
                    "  ↳ {key} to edit all queued messages"
                )));
            }
        }

        // The autocomplete popup, when open (gh #175): the window rows
        // only, the selected row in `SelectedBg` over the full width, and
        // a dim scroll hint when offers overflow the window.
        if let Some((start, _)) = self.editor.popup_window() {
            let selected = self.editor.suggestion_index();
            for (k, row) in self.editor.render_popup(width).iter().enumerate() {
                if start + k == selected {
                    let cell = truncate_to_width(row, width as usize, "", false);
                    let pad = (width as usize).saturating_sub(visible_width(&cell));
                    let padded = format!("{cell}{}", " ".repeat(pad));
                    dock.push((self.theme.bg(Role::SelectedBg))(&(self
                        .theme
                        .role(Role::Text))(
                        &padded
                    )));
                } else if self.editor.suggestion_is_dim(start + k) {
                    // Gh #408 rule 5: a failure/timeout row is dim, so it reads as
                    // news rather than as a choosable offer.
                    dock.push((self.theme.dim)((row).as_str()));
                } else {
                    dock.push(row.clone());
                }
            }
            if let Some(hint) = self.editor.popup_hint() {
                dock.push((self.theme.dim)(&hint));
            }
        }

        // The editor frame (gh #249): pi's rounded-corner input box
        // hugging the text. The top cap rounds the separator row (the
        // working spinner and retry countdown ride it exactly as
        // before); the text spans the full width with a 1-cell pad
        // and no `>` marker, so terminal selection copies code
        // cleanly; the bottom cap closes plain. No side pipes, by the
        // same copying rule.
        // Gh #388 gap 1: the editor shows a bounded window, so a long prompt
        // cannot push the composer's frame off the screen - and the cap is
        // what makes the `↑ N more` badge have something to report. pi's rule
        // (`editor.ts` layout): 30% of the terminal's rows, never fewer than
        // five.
        let (visible, hidden_above, hidden_below) = self.editor_view();
        dock.push(
            self.separator
                .render_top_with(width, &self.theme, &border, hidden_above),
        );
        // The editor widget already pads by `padding_x` and paints
        // its own caret inside, so the dock adds exactly the frame's
        // cell; the marker rides inside, so geometry follows it.
        //
        // Gh #371 bug 3: the marker belongs to whoever owns the keyboard, and
        // while an overlay or the transcript search holds it the composer is
        // the *inactive* field. Its marker is stripped here, after the rows are
        // composed, rather than by not drawing the caret at all - the painted
        // caret is what a reader uses to find their place in the buffer they
        // are coming back to (ADR-0037), and the plain theme has no marker to
        // strip. `keyboard_owner` is the same predicate the overlay fields
        // read, so the frame can carry neither two markers nor none.
        let composer_owns = self.keyboard_owner() == crate::chat_focus::Focus::Composer;
        let inner_width = width.saturating_sub(1);
        let editor_rows = self.editor.render(inner_width);
        let composer = self.composer_rows(
            inner_width as usize,
            visible,
            hidden_above,
            composer_owns,
            &editor_rows,
        );
        self.composer_painted.set(Some((width, composer.len())));
        for row in composer {
            dock.push(format!(" {row}"));
        }
        dock.push(
            self.separator
                .render_bottom_with(width, &border, hidden_below),
        );

        // The footer.
        dock.extend(self.footer_lines(width));
        // gh #209: in scrollback mode the tab row pins below the
        // footer - dock rows never enter the scrollback, so the bar
        // cannot drift up. Fullscreen paints it on row 0 instead
        // (viewport below), so it never doubles here.
        if !self.screen_mode {
            dock.extend(self.tab_bar_main(width));
        }
        (transcript, dock)
    }

    /// Render the whole document (transcript + dock) at a width.
    ///
    /// Gh #373 gap 5: the document itself carries no overlays, but the *stack* is
    /// derived here too so a caller that reads `layers` immediately after a render
    /// (every test does, and the mouse path can) is not reading a stale order. The
    /// derive is a pure function of the surface fields, so asking it twice a frame
    /// costs a handful of `Option` tests and cannot disagree with itself.
    pub fn render(&self, width: u16) -> Vec<String> {
        let (mut out, dock) = self.sections(width);
        out.extend(dock);
        out
    }

    /// The popup's viewport rows (gh #175): `(top, len)` covering the
    /// suggestion rows plus the scroll hint, or `None` when the popup
    /// is closed. Alt-screen only: the main screen never captures the
    /// mouse, so there is nothing to hit-test.
    pub fn popup_rect(&self, width: u16, height: u16) -> Option<(u16, u16)> {
        if !self.screen_mode {
            return None;
        }
        let rows = self.editor.render_popup(width).len();
        if rows == 0 {
            return None;
        }
        let hint = usize::from(self.editor.popup_hint().is_some());
        let editor =
            self.painted_composer_rows(width, self.editor.render(width.saturating_sub(1)).len());
        let footer = self.footer_lines(width).len();
        // Gh #249: the popup floats above the editor frame; both
        // caps sit between it and the footer, so both join the block
        // (the top cap rides directly under the popup).
        let block = rows + hint + editor + footer + 2;
        let top = (height as usize).saturating_sub(block);
        Some((top as u16, (rows + hint) as u16))
    }

    /// How many editor rows are visible, and how many are hidden above and
    /// below that window (gh #388 gap 1).
    ///
    /// `(visible, above, below)`. The window follows the caret: pi's
    /// `editor.ts` scrolls the offset so the cursor's row is always inside,
    /// then clamps to the buffer. Without the follow, growing a prompt at the
    /// bottom would scroll away the line being typed.
    ///
    /// The height comes from [`UiState::size`](crate::UiState), not from a
    /// parameter: `sections` is called *by* `transcript_window`, so threading
    /// height through it would be a cycle. The size is the live terminal size,
    /// recorded by `resize`, so it is the same fact either way.
    pub(crate) fn editor_view(&self) -> (usize, usize, usize) {
        // pi's rule: 30% of the terminal's rows, never fewer than five.
        let visible = self.editor_row_budget();
        let rendered = self.editor.render(self.world.size.0.saturating_sub(1));
        let total = rendered.len();
        if total <= visible {
            return (total, 0, 0);
        }
        // Follow the caret: the row carrying the marker, if it is inside the
        // rendered set at all.
        let caret = rendered
            .iter()
            .position(|row| row.contains(lca_tui::engine::core::CURSOR_MARKER))
            .unwrap_or(0);
        // The offset that keeps the caret visible with the least movement.
        let above = caret.saturating_sub(visible.saturating_sub(1));
        let above = above.min(total.saturating_sub(visible));
        (visible, above, total.saturating_sub(above + visible))
    }

    /// The editor's viewport rows (gh #165): `(top, len)` covering the
    /// editor text rows above the footer (the gh #249 frame caps sit
    /// directly outside and focus through [`Self::place_editor_caret`]).
    /// Alt-screen only: the main screen never captures the mouse, so
    /// there is nothing to hit-test.
    pub fn editor_rect(&self, width: u16, height: u16) -> Option<(u16, u16)> {
        if !self.screen_mode {
            return None;
        }
        // Gh #388 gap 1: the *visible* window, not every rendered row. The
        // frame paints `visible` rows, so a hit-test built from `total` would
        // address rows the frame never drew - the gh #331 lesson in the other
        // direction.
        let (visible, _, _) = self.editor_view();
        let editor = self.painted_composer_rows(width, visible).max(1);
        let footer = self.footer_lines(width).len().max(1);
        // Gh #249: one row down for the frame's top cap.
        let top = (height as usize).saturating_sub(footer + editor + 1);
        Some((top as u16, editor as u16))
    }

    /// Handle a click at viewport cell `(col, row)` (gh #11): the
    /// viewport row maps to a transcript content row through the same
    /// window math [`Self::viewport`] slices by. A reasoning-run row
    /// toggles that run (FR-UI-22's per-run rule, by entry index rather
    /// than newest); the jump indicator's row asks for the live bottom.
    /// The scrollbar adornment is not content and never toggles.
    pub fn click_at(
        &mut self,
        col: u16,
        row: u16,
        scroll: u16,
        width: u16,
        height: u16,
    ) -> ClickOutcome {
        if !self.screen_mode {
            return ClickOutcome::Ignored;
        }
        let (transcript, _dock) = self.sections(width);
        let window = self.transcript_window(width, height);
        // Gh #331: the tab bar owns the top `tab_top` rows, so a frame row is a
        // *transcript* row only after that many are taken off. Everything below -
        // the popup check, the steppers, the jump indicator, the entry hit - then
        // works in transcript rows, which is the coordinate system `window` is
        // measured in. Stated once, here, rather than as a `+1` at each reader: an
        // offset added in one place and subtracted in another is this same bug
        // wearing a different name.
        let tab_rows = self.tab_top(width);
        if row < tab_rows {
            // The bar's own gesture runs before this (gh #209's `handle_tab_mouse`);
            // a click here is chrome, not a transcript row.
            return ClickOutcome::Ignored;
        }
        let row = row - tab_rows;
        // gh #175: a click on a popup row applies that offer (pi's
        // select-list click-to-confirm); the scroll hint is not an offer.
        if window == 0 || row as usize >= window {
            if let Some((top, _)) = self.popup_rect(width, height) {
                let rows = self.editor.render_popup(width).len();
                let offset = row.saturating_sub(top) as usize;
                if row >= top && offset < rows {
                    let (start, _) = self.editor.popup_window().unwrap_or((0, 0));
                    self.editor.select_suggestion(start + offset);
                    self.editor.accept_suggestion();
                    return ClickOutcome::SuggestionAccepted;
                }
            }
            return ClickOutcome::Ignored;
        }
        let content = transcript.len();
        let from_bottom = (scroll as usize).min(content.saturating_sub(window));
        // Gh #173: the scrollbar's stepper cells own their hits - ▲/▼
        // step between prompts, and the bottom stepper wins its cell
        // over the jump indicator (which stops before the scrollbar).
        if let Some(geometry) = self.scrollbar_for_frame(width, height, scroll)
            && col == geometry.column
        {
            if row == 0 {
                return ClickOutcome::PreviousPrompt;
            }
            if row as usize + 1 == window {
                return ClickOutcome::NextPrompt;
            }
            return ClickOutcome::Ignored;
        }
        // The bonus half of gh #11 on the same map: the jump indicator
        // sits on the window's last row while scrolled away from live.
        if from_bottom > 0 && row as usize + 1 == window {
            return ClickOutcome::JumpBottom;
        }
        let end = content.saturating_sub(from_bottom);
        let start = end.saturating_sub(window);
        match self
            .transcript
            .entry_at_row(width, &self.theme, start + row as usize)
        {
            Some(EntryHit::Thinking(index)) if self.transcript.toggle_entry_thinking(index) => {
                ClickOutcome::ThinkingToggled
            }
            Some(EntryHit::ToolHeader(index) | EntryHit::ToolBody(index))
                if self.transcript.toggle_entry_tool(index) =>
            {
                ClickOutcome::ToolToggled
            }
            Some(EntryHit::MetaCard(index)) if self.transcript.toggle_entry_meta(index) => {
                ClickOutcome::ToolToggled
            }
            _ => ClickOutcome::Ignored,
        }
    }

    /// The transcript's line count at this width (gh #35): scroll and
    /// the prompt jump are both measured against the transcript, not the
    /// dock under it.
    pub(super) fn transcript_len(&self, width: u16) -> usize {
        self.transcript.render(width, &self.theme).len()
    }

    /// Rows the picker keeps clear at the viewport bottom (gh #16): the
    /// editor plus the footer - the composer the picker anchors above,
    /// overlaying the notice area when present. Gh #249: the frame's
    /// two caps ride with the editor rows.
    pub(super) fn composer_height(&self, width: u16) -> usize {
        let editor = self
            .painted_composer_rows(width, self.editor.render(width.saturating_sub(1)).len())
            .max(1);
        let footer = self.footer_lines(width).len().max(1);
        editor + footer + 2
    }

    /// The transcript window for a frame: how many rows the transcript paints into.
    ///
    /// **This is the one place that turns a terminal height into a transcript
    /// window** (gh #331). The renderer, the click hit-test, the scroll clamp, the
    /// scrollbar, the tooltip and the drawer tab all read it, so the four symptoms
    /// that issue filed - clicks a row off, a top stepper that never fired, a scroll
    /// extent one short, a tooltip firing a row low - cannot drift apart again. They
    /// were four copies of this subtraction, and three of them had forgotten the tab
    /// bar: patching each would have left the fifth copy to be written next time.
    ///
    /// The subtraction is `height - dock - tab rows`, and the tab term comes from
    /// [`Self::tab_top`], which answers `0` off fullscreen. That is deliberate: the
    /// scrollback renderer has no tab bar above the transcript (it is the dock's last
    /// row there, already inside `dock`), so subtracting it again would introduce the
    /// mirror of this bug in the default renderer.
    pub(crate) fn transcript_window(&self, width: u16, height: u16) -> usize {
        let (_, dock) = self.sections(width);
        height
            .saturating_sub(dock.len() as u16)
            .saturating_sub(self.tab_top(width)) as usize
    }

    /// The transcript window's height for this frame (gh #35, gh #331): the same
    /// number [`Self::transcript_window`] gives, and nothing else.
    pub(super) fn window_height(&self, width: u16, height: u16) -> usize {
        self.transcript_window(width, height)
    }

    /// The viewport the renderer paints.
    ///
    /// Fullscreen (gh #35) splits the frame: a fixed bottom dock - the
    /// blank row, separator, notice, queue, popup, editor, and footer -
    /// and a transcript window of `height - dock_height` rows that alone
    /// slices by `scroll` (bottom-anchored, clamped so a scroll past the
    /// start shows the start). The window is padded, so the dock pins to
    /// the bottom whatever the transcript's length; the virtual
    /// scrollbar paints onto the window's right margin while the
    /// transcript overflows it, and the jump indicator sits on the
    /// window's last row while scrolled away from the live bottom.
    ///
    /// Main-screen mode is untouched: the whole document, composed
    /// bottom-anchored (FR-UI-24 - its append contract is the other
    /// renderer's point).
    ///
    /// Fullscreen mode also records the document it cut the window from, for the
    /// exit handoff (gh #374 gap 1); [`Self::take_document`] is how the host gets
    /// it. One composition serves both, so the frame and the dump cannot disagree
    /// and neither is rendered twice.
    /// Re-query the search when the document or the geometry changed under it
    /// (gh #376 fix F1).
    ///
    /// This is the **one seam both renderers pass through** and it already receives
    /// `(width, height)`, so a resize, a tab switch and a `/fullscreen` flip all land
    /// here rather than needing three write sites (the SIGWINCH branch in `run.rs` is
    /// one of three ways the geometry can change). Before this, `refresh_search` ran
    /// only from a keystroke, so a resize painted the **old width's columns** on the
    /// new rows until the reader typed (measured: spans `["rtup", "elp. LC"]`).
    ///
    /// `Mode::Retain` keeps the selection by match **key**, so the refresh itself does
    /// not move the reader; the key comparison inside makes an unchanged frame free.
    fn refresh_search_for_frame(&mut self, width: u16) {
        if self.search.is_none() {
            return;
        }
        let rows = self.transcript_len(width);
        self.refresh_search_for_geometry(rows, width);
    }

    /// The frame the renderer paints.
    ///
    /// `&mut self` since gh #376 fix F1: this is the seam an open search re-queries
    /// through when the geometry changed under it. The refresh keeps the selection by
    /// match key, so the borrow does not move the reader.
    pub fn viewport(&mut self, width: u16, height: u16, scroll: u16) -> Vec<String> {
        self.viewport_for_protocol(
            width,
            height,
            scroll,
            lca_tui::widgets::image::detect_image_protocol(),
        )
    }

    /// [`Self::viewport`] for an explicit image protocol (gh #324 gap 3).
    ///
    /// Named for the same reason `sections_for_protocol` is: the crop is a
    /// kitty placement concern, and only a caller that names the protocol can assert
    /// it on a terminal without graphics. The product path is `viewport`, unchanged.
    pub fn viewport_for_protocol(
        &mut self,
        width: u16,
        height: u16,
        scroll: u16,
        protocol: lca_tui::widgets::image::ImageProtocol,
    ) -> Vec<String> {
        // Gh #376 fix F1: re-query when the document or the geometry moved under an
        // open search. Here because this is the one function **both renderers** pass
        // through; the SIGWINCH branch in `run.rs` is only one of the three ways the
        // geometry can change.
        self.refresh_search_for_frame(width);
        if !self.screen_mode {
            let mut lines = self.render(width);
            self.compose_overlays_bottom_anchored(&mut lines, width, height);
            // Gh #376 gap 4: the scrollback screen paints the **whole document**, so the
            // search's row base is 0 and the highlight belongs here - `compose_overlays`
            // is not reached when nothing is overlaid.
            self.set_search_base(0);
            self.paint_search_rows(&mut lines);
            self.paint_toasts_at_bottom(&mut lines, width, height);
            return lines;
        }
        let (transcript, dock) = self.sections_for_protocol(width, protocol);
        // Gh #374 gap 1: record the whole document on the way past, so the alt
        // screen's exit hands back everything the user could scroll through -
        // without a second `sections` walk (which measured 9.2 ms per frame on a
        // 300-entry transcript). What is recorded is the transcript's every row,
        // then the dock: no scrollbar (the scrollback has the terminal's own, and
        // an app-painted one would leave a column of the preserved transcript
        // unselectable), no tab bar (it names a screen the scrollback does not
        // have), no overlays, toasts or tooltip (transient screen state must not
        // become permanent history), and no trailing air.
        let document = {
            let mut document = transcript.clone();
            document.extend(dock.iter().cloned());
            // No trailing blank rows: the dock ends with air that spaces the
            // frame's bottom edge, and in a scrollback it would push the returning
            // shell prompt a line or two below the transcript for no reason. The
            // trim is on the document only - the frame keeps its padding, because
            // there it holds the dock against the bottom.
            while document
                .last()
                .is_some_and(|row| lca_tui::engine::text::visible_width(row) == 0)
            {
                document.pop();
            }
            document
        };
        *self.document.borrow_mut() = document;

        // gh #209: the tab bar owns row 0; the transcript window shrinks past it.
        // Gh #331: the shrinkage is `transcript_window`'s job now, so the frame and
        // the hit-test cannot compute two different heights.
        let tab_rows = self.tab_bar_alt(width);
        let window = self.transcript_window(width, height);
        let content = transcript.len();
        let from_bottom = (scroll as usize).min(content.saturating_sub(window));
        let end = content - from_bottom;
        let start = end.saturating_sub(window);
        // Gh #376 gap 4: the paint below is handed a **window slice** (`lines`), while
        // a match's segments are **document** rows. Recording the window's first
        // document row here - in the one function both renderers pass through - is how
        // the two coordinates meet without either side re-deriving the other.
        self.set_search_base(start);
        // Gh #324 gap 3: an image block that straddles an edge of this window is
        // **cropped to the visible band** before the slice is taken, because after
        // the slice the block is a fragment - its header may be gone entirely (top
        // clip) or the tail of its reserve may be gone (bottom clip), and neither is
        // recoverable. The crop is a *placement* for the texture the terminal already
        // holds: the id is unchanged (gap 1 hashes payload and scale, deliberately not
        // the crop) and no base64 is re-sent, so scrolling past an image is cheap.
        //
        // It runs on the transcript's `BeforePlacements` stage so the header is still
        // an `a=T` block to parse; the crop's own output is a placement, so the final
        // stage has nothing left to rewrite for a cropped block.
        let image_heights = self.transcript.image_blocks(width);
        // The common case is "no image straddles an edge", so the crop returns an empty
        // vector rather than a copy of the document: a per-frame clone of a 400-row
        // transcript was measurable (and made a real-terminal row flaky under load).
        let cropped_blocks = crop_image_blocks(&transcript, &image_heights, start, end);
        let mut transcript = transcript;
        for block in cropped_blocks {
            transcript[block.row] = block.line;
        }
        if protocol == lca_tui::widgets::image::ImageProtocol::Kitty {
            self.transcript.apply_placements(&mut transcript);
        }
        let mut lines: Vec<String> = transcript[start..end].to_vec();
        // Pad the window so the dock sits at the bottom of the frame no
        // matter how short the transcript is.
        lines.resize(window, String::new());

        // The scrollbar (pi's geometry) on the window's right margin: it
        // takes a column from the window's width, thumb over track,
        // with stepper cells capping the track (gh #173). The mode
        // shares one rule with the hit-test side (gh #82).
        let geometry = scrollbar_geometry_mode(
            content,
            window,
            from_bottom,
            width,
            self.display_tuning().fullscreen_scrollbar.as_str(),
        );
        if let Some(geometry) = geometry {
            let content_width = geometry.column as usize;
            for (row, line) in lines.iter_mut().take(window).enumerate() {
                let thumb = (geometry.thumb_top..geometry.thumb_top + geometry.thumb_height)
                    .contains(&(row as u16));
                let stepper = if row == 0 {
                    Some("▲")
                } else if row + 1 == window {
                    Some("▼")
                } else {
                    None
                };
                // Gh #164: a hovered or dragged thumb paints solid
                // (pi's active `"█"` over the idle `"┃"`).
                let active = thumb && (self.scrollbar_hover || self.scroll_drag.is_some());
                let glyph = stepper.unwrap_or(if active {
                    "█"
                } else if thumb {
                    "┃"
                } else {
                    "│"
                });
                let role = if thumb && stepper.is_none() {
                    Role::ScrollbarThumb
                } else {
                    Role::ScrollbarTrack
                };
                // Gh #375 gap 2: the cell must keep the **block's** background.
                // Truncating, padding and appending the glyph discarded it, so on a
                // shaded user band or a code block the rightmost column rendered in
                // the terminal default - a 1-cell hole down the right edge of every
                // coloured block. pi's `replaceScrollbarCell` resets and re-applies
                // the background that was active at that cell; the scrollbar keeps
                // the foreground and the glyph, the block keeps its background.
                let mut cell = truncate_to_width(line, content_width, "", false);
                let pad = content_width.saturating_sub(visible_width(&cell));
                cell.push_str(&" ".repeat(pad));
                // Measure *after* padding: the padding is what carries the band to
                // the bar's column, and it is the part that used to reset.
                // Measured on the **source line's** prefix at the bar's column, the
                // way pi measures its target cell: the truncation above emits its own
                // reset, so measuring the truncated string would always answer "no
                // background" - which is precisely the defect being fixed.
                let background = get_active_background_ansi(
                    &lca_tui::engine::text::slice_by_column(line, 0, content_width, false),
                );
                // A reset first, so no foreground, decoration or hyperlink from the
                // block reaches the glyph, then the block's background back on.
                cell.push_str("\x1b[0m");
                cell.push_str(&background);
                cell.push_str(&self.theme.role(role)(glyph));
                // Close the background the cell reopened, so the next row starts
                // from the same state as before the fix.
                if !background.is_empty() {
                    cell.push_str("\x1b[49m");
                }
                *line = cell;
            }
        }

        // The jump indicator (pi's shape): on the window's last row,
        // centered, its right edge stopping before the scrollbar, and
        // naming the key that returns to the live bottom.
        if from_bottom > 0 && window > 0 {
            // Gh #410: the live manager, so a rebind reaches the jump pill.
            let label = format!(
                " ↓ Jump to latest message · {} ",
                self.keybindings.display_keys("tui.altScreen.bottom")
            );
            let avail = (width as usize).saturating_sub(u16::from(geometry.is_some()) as usize);
            let label = truncate_to_width(&label, avail, "", false);
            let label_width = visible_width(&label);
            let column = avail.saturating_sub(label_width) / 2;
            let row = &mut lines[window - 1];
            let styled = (self.theme.bg(Role::SelectedBg))(&(self.theme.role(Role::Text))(&label));
            // gh #238: the jump label splices at the seam, so transcript
            // italics cannot reach it and its band cannot leak right.
            *row = crate::render::splice_segment(row, column, label_width, &styled);
        }

        // gh #209: row 0 carries the tabs (painted after the
        // scrollbar/jump math, which counts transcript rows).
        let mut framed = tab_rows;
        framed.extend(lines);
        framed.extend(dock);
        let mut lines = framed;
        // Gh #373 gap 5: pad for a keyboard-owning layer, asked the same way the key
        // and mouse paths ask. The old pair of predicates could be false while a third
        // layer (a wizard) was drawing, which left the overlay composited over an
        // unpadded document.
        if self.top_layer().is_some() || self.picker_raised() {
            lines.resize(height as usize, String::new());
        }
        self.compose_overlays(&mut lines, width, height);
        // Gh #239: toasts float above the transcript but below the
        // tooltip — visible during pickers, never hiding the cursor's
        // own hint.
        self.paint_toasts(&mut lines, width);
        // Gh #210: the tooltip rides over everything, last.
        self.paint_tooltip(&mut lines);
        lines
    }

    /// Take the document the last [`viewport`](Self::viewport) composed (gh #374
    /// gap 1): the rows the fullscreen exit must hand back to the scrollback.
    /// Empty before the first frame.
    ///
    /// Taken rather than borrowed because the host moves it straight into the
    /// renderer. Taken rather than recomposed because a second `sections` walk
    /// measured **9.2 ms per frame** on a 300-entry transcript at 100 columns -
    /// more than half a 60 Hz frame budget, spent redoing what the frame call had
    /// just done.
    pub fn take_document(&self) -> Vec<String> {
        std::mem::take(&mut self.document.borrow_mut())
    }

    /// Float the toast stack top-right (gh #239): one accent line
    /// per toast at **screen** rows 1.., right-aligned, spliced over the
    /// transcript beneath (ANSI-aware, like the dialog seams). Row 0 stays
    /// the tab bar's. No toast steals a transcript row — the text underneath
    /// simply shows again when they fade.
    ///
    /// **The parameter is a screen slice, always** (gh #372 bug 1). The name
    /// said `viewport` and every caller in fullscreen mode passed one, but the
    /// scrollback path passed the whole session document — hundreds of rows —
    /// so `i + 1` spliced the toast into **document row 1**, far above the
    /// visible window. That index then sat below `prev_viewport_top`, the
    /// renderer classified it as an out-of-viewport change, and it called
    /// `full_render(true)` → `\x1b[2J\x1b[H\x1b[3J`: the screen *and the
    /// scrollback* were destroyed every time a toast appeared or expired, and
    /// the toast itself was never visible.
    ///
    /// So the contract is the type, not a convention: a slice whose length is
    /// the frame height, whose index 0 is the tab-bar row. Callers that hold a
    /// document must slice the window out first — [`Self::paint_toasts_at_bottom`]
    /// is that seam, and it mirrors `compose_overlays_bottom_anchored`, which
    /// had already been doing this correctly (§5 of the cycle report).
    pub(crate) fn paint_toasts(&self, screen: &mut [String], width: u16) {
        use lca_tui::engine::text::{slice_by_column, truncate_to_width, visible_width};
        let max_w = (width as usize).saturating_sub(4).min(60);
        for (i, toast) in self.toasts.iter().enumerate() {
            let Some(row) = screen.get_mut(i + 1) else {
                break;
            };
            let cell =
                (self.theme.accent)(&truncate_to_width(&toast.text, max_w, "\u{2026}", false));
            let col = (width as usize).saturating_sub(visible_width(&cell) + 2);
            let before = slice_by_column(row, 0, col, false);
            let pad = " ".repeat(col.saturating_sub(visible_width(&before)));
            *row = format!(
                "{before}{pad}{}  {cell}",
                lca_tui::engine::core::SEGMENT_RESET,
            );
        }
    }

    /// Paint the toasts into a **document** by slicing the frame's bottom
    /// `height` rows out of it first (gh #372 bug 1).
    ///
    /// This is the scrollback counterpart to [`Self::paint_toasts`], and it
    /// exists so the document/ screen distinction is one call, not a
    /// subtraction at each site. `compose_overlays_bottom_anchored` already
    /// used exactly this rule for the modals two lines earlier, which is why
    /// toasts were the only overlay that could reach document row 1.
    ///
    /// A document shorter than the frame gets no toast: `render` pads the
    /// document itself, and inventing rows here would put the toast above the
    /// content the user is reading.
    pub(crate) fn paint_toasts_at_bottom(&self, lines: &mut [String], width: u16, height: u16) {
        let height = height as usize;
        if lines.len() <= height {
            self.paint_toasts(lines, width);
            return;
        }
        let start = lines.len() - height;
        self.paint_toasts(&mut lines[start..], width);
    }

    /// The viewport cells of the footer's `[YOLO]` badge (gh #244),
    /// if it painted: `(row, first_col, one_past_last_col)`. Lives
    /// beside `sections` (the one dock-layout rule) so the hover
    /// cannot drift from the paint: the footer block ends the dock
    /// (tabs pin below it in scrollback only), and the badge rides
    /// the block's first line.
    pub(crate) fn yolo_badge_cells(&self, width: u16, height: u16) -> Option<(u16, u16, u16)> {
        if !self.screen_mode || !self.footer.yolo {
            return None;
        }
        let footer = self.footer_lines(width);
        let (_, dock) = self.sections(width);
        let tabs = if self.screen_mode {
            0
        } else {
            self.tab_bar_main(width).len()
        };
        let row = (height as usize)
            .saturating_sub(dock.len())
            .saturating_add(dock.len().saturating_sub(tabs).saturating_sub(footer.len()));
        let stripped: Vec<String> = footer
            .iter()
            .map(|line| lca_tui::engine::text::strip_terminal_sequences(line))
            .collect();
        let at = stripped.first()?.find("[YOLO]")?;
        let start = lca_tui::engine::text::visible_width(&stripped[0][..at]) as u16;
        Some((
            row as u16,
            start,
            start.saturating_add("[YOLO]".len() as u16),
        ))
    }
    /// rows - the transcript length against the rows it paints into.
    /// The scrollbar geometry, the drag math, and the hit-test all read
    /// this one rule, so they can never disagree.
    pub(crate) fn scroll_extent(&self, width: u16, height: u16) -> (usize, usize) {
        // Gh #331: the window is `transcript_window`'s, not a second opinion about it.
        let (transcript, _dock) = self.sections(width);
        (transcript.len(), self.transcript_window(width, height))
    }

    /// The scrollbar `viewport` paints for this frame (gh #35): the same
    /// inputs and the same pure geometry, so the render side paints it
    /// here and the input side can keep it out of a copy - one rule, two
    /// readers, no drift.
    pub fn scrollbar_for_frame(
        &self,
        width: u16,
        height: u16,
        scroll: u16,
    ) -> Option<ScrollbarGeometry> {
        if !self.screen_mode {
            return None;
        }
        // Gh #82: `hidden` paints nothing; `always` paints a full-track
        // bar even when the transcript fits; `auto` is pi's geometry.
        let (content, window) = self.scroll_extent(width, height);
        let from_bottom = (scroll as usize).min(content.saturating_sub(window));
        scrollbar_geometry_mode(
            content,
            window,
            from_bottom,
            width,
            self.display_tuning().fullscreen_scrollbar.as_str(),
        )
    }

    /// One frame's scroll adjustment (gh #35): clamp to what the
    /// transcript can show, and hold the reader's place the way pi's
    /// ScrollView does. Scroll is measured from the live bottom, so
    /// `0` follows every new line (pi's `followingEnd`); away from the
    /// bottom the offset grows with the transcript, which keeps the same
    /// lines on screen while a turn streams (pi's top-anchored hold,
    /// expressed in bottom coordinates). A width change re-wraps the
    /// transcript, so the growth it reports is not new output - the
    /// clamp applies and the offset does not move.
    pub fn clamp_scroll(&mut self, scroll: u16, width: u16, height: u16) -> u16 {
        // Gh #375 gap 3: a jump that is still pinned **owns** the position across a
        // geometry change. `take_jump_scroll` re-resolved it this frame - which is why
        // this size can differ from the pin's - and the growth-hold below would
        // otherwise add the re-wrap's line delta on top and drag the prompt off the top
        // row by exactly the lines the rewrap added. A reader who has scrolled since
        // still wins: any scroll but the pin's own value means the position is theirs.
        if let Some(pin) = self.pinned_jump
            && (pin.width != width || pin.height != height)
        {
            let row = self.resolve_jump_row(pin.target, width).unwrap_or(0);
            let pinned = self.scroll_pinning(row, width, height);
            self.last_transcript_len = Some(self.transcript_len(width));
            self.last_render_width = width;
            self.pinned_jump = Some(crate::chat_jump::PinnedJump {
                width,
                height,
                ..pin
            });
            if scroll == pinned {
                return scroll;
            }
        }
        // Gh #331: the ceiling is `content - window`, and the window already has the
        // tab row taken out of it. Computing it here as `height - dock` made the
        // maximum one row short, so the last line could never reach the top.
        let content = self.transcript_len(width);
        let window = self.transcript_window(width, height);
        let max = content.saturating_sub(window) as u16;
        // Growth only counts as new output when the width did not move: a
        // re-wrap changes the line count without adding a word.
        let delta = match self.last_transcript_len {
            Some(previous) if self.last_render_width == width => {
                content.saturating_sub(previous) as u16
            }
            _ => 0,
        };
        self.last_transcript_len = Some(content);
        self.last_render_width = width;
        // Gh #376 fix F4: **the search holds the match's rows, not a scroll number.**
        //
        // The shipped shape held the reveal's scroll and returned it unchanged, which kept
        // the *number* and lost the *row*: a document that grew past the window pushed the
        // match off the top in five streamed lines while "locked" (measured). pi's
        // `disableFollow` (`scroll-view.ts:131`) suppresses follow-at-the-end rather than
        // pinning a coordinate, and `tui-alt-screen.ts:655` re-reveals only when the match
        // is outside the window. So: while the hold is armed, keep the selected match
        // inside `[top, top + window)`, moving the scroll the least that does it (a third
        // of the window down, pi's reveal lead, when it is above); a match already inside
        // the window leaves the incoming scroll alone, which is what keeps an idle search
        // free and a live-bottom match following.
        if let Some((first_row, last_row)) = self.frame().follow {
            let top_now = content
                .saturating_sub(window)
                .saturating_sub(scroll as usize);
            let visible_end = top_now + window;
            if first_row >= top_now && last_row < visible_end {
                return scroll.min(max);
            }
            let moved = if first_row < top_now {
                let lead = window / 3;
                let top = first_row.saturating_sub(lead);
                content.saturating_sub(window).saturating_sub(top)
            } else {
                content
                    .saturating_sub(window)
                    .saturating_sub(top_now + last_row + 1 - window)
            };
            return moved.min(max as usize) as u16;
        }
        if scroll == 0 {
            return 0;
        }
        scroll.saturating_add(delta).min(max)
    }
}
