//! Extension pointer routing (gh #172): clicks and the wheel over the
//! modal and panel regions, split from `chat.rs` for the workspace's
//! 1,200-line file ceiling.
//!
//! Input (keys and clicks alike) goes to the first extension registered
//! for the region - the interactor's rule, mirrored here. The footer and
//! status-line regions stay display-only: their rows pack native and
//! extension statuses together, so a cell cannot name one owner.

use super::chat::Chat;
use super::chat_pickers::TRUST_OPTIONS;
use super::ext_widgets::{ButtonHit, widget_render};
use super::render::{TOOLTIP_MAX_WIDTH, paint_tooltip, tooltip_lines, tooltip_place};
use crate::chat_extman::ExtensionManager;
use crate::chat_hub::ExtensionHub;
use crate::chat_mcp::McpManager;
use crate::chat_pickers::SteppedWizard;
use crate::chat_pickers::{
    ForkPicker, GrantPicker, ModelPicker, ScopedModelsPicker, SettingsPicker, ThemePicker,
    ThinkingPicker, TrustPicker,
};
use crate::chat_tree::TreePicker;
use crate::overlays::ExtensionModal;
use crate::resume::ResumePicker;
use crate::state::DialogModal;
use crate::transcript::EntryHit;
use lca_tui::engine::core::{OverlayOptions, Rect, SizeValue, resolve_overlay_layout};
use lca_tui::engine::text::visible_width;
use std::time::Instant;

/// What a click did: swallowed by chrome with no owner, or an input for
/// the region's extension.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ExtClick {
    /// Chrome with no owner (a dialog, a frame row): eaten, unreported.
    Swallowed,
    /// An input for the region, through the interactor.
    Event(String, lca_protocol::UiInput),
}

impl Chat {
    /// Route one extension input from real pointer input (gh #172):
    /// through the same interactor keys use, applying the effect.
    /// `false` means nothing is registered for the region.
    pub fn send_ext_input(&mut self, region: &str, input: &lca_protocol::UiInput) -> bool {
        let routed = self
            .world
            .options
            .ui_events
            .clone()
            .and_then(|interactor| interactor(region, input));
        match routed {
            Some((_, effect)) => {
                self.apply_effect(effect);
                true
            }
            None => false,
        }
    }

    /// Map a viewport click to an extension input (gh #172): the modal
    /// first, then the panel. `None` is not an extension cell (the
    /// transcript owns it); `Swallowed` is chrome with no owner. The
    /// main screen never captures the mouse, so it never maps.
    pub fn click_extension(
        &mut self,
        col: u16,
        row: u16,
        width: u16,
        height: u16,
    ) -> Option<ExtClick> {
        if !self.screen_mode {
            return None;
        }
        // A host dialog owns the screen outright (gh #124): clicks land
        // on host chrome, never on an extension.
        if self.world.overlays.has::<DialogModal>() {
            return Some(ExtClick::Swallowed);
        }
        if self.world.overlays.has::<ExtensionModal>()
            && let Some(hit) = self.click_modal(col, row, width, height)
        {
            return Some(hit);
        }
        if self.panel_shown(width, height)
            && let Some(hit) = self.click_panel(col, row, width)
        {
            return Some(hit);
        }
        None
    }

    /// The extension modal's concatenated body plus its viewport rect:
    /// the same layout rule the composer paints with, so clicks land
    /// where the rows drew.
    fn modal_layout(&self, width: u16) -> Option<(Vec<String>, Vec<ButtonHit>)> {
        let trees = self
            .world
            .options
            .render_regions
            .as_ref()
            .map(|render| render("modal"))
            .unwrap_or_default();
        if trees.is_empty() {
            return None;
        }
        let mut lines = Vec::new();
        let mut hits = Vec::new();
        for (_name, tree) in &trees {
            let ctx = crate::ext_widgets::widget_ctx(
                &self.theme,
                "modal",
                width as usize,
                &self.world.ext_scroll,
            );
            let (mut tree_lines, mut tree_hits) = widget_render(&tree.nodes, &ctx);
            let base = lines.len();
            for hit in tree_hits.iter_mut() {
                hit.line += base;
            }
            lines.append(&mut tree_lines);
            hits.append(&mut tree_hits);
        }
        Some((lines, hits))
    }

    /// The modal's viewport rectangle, recomputed with the composer's
    /// own options and content height.
    fn modal_rect(body_len: usize, width: u16, height: u16) -> lca_tui::engine::core::Rect {
        let options = OverlayOptions {
            width: Some(SizeValue::Percent(80)),
            min_width: Some(24),
            max_height: Some(SizeValue::Abs(height)),
            margin: 2,
            ..Default::default()
        };
        lca_tui::engine::core::resolve_overlay_layout(
            &options,
            width,
            height,
            body_len.saturating_add(2) as u16,
        )
    }

    /// Hit-test the modal box: the title and bottom frames swallow, a
    /// button span names its widget, any other content cell reports
    /// relative coordinates (unwrapped line, content origin).
    fn click_modal(&mut self, col: u16, row: u16, width: u16, height: u16) -> Option<ExtClick> {
        let (body, hits) = self.modal_layout(width)?;
        // Gh #373 gap 3: **two passes, the same shape the painter uses.** The rect first
        // needs `inner` to wrap against, so it is resolved once from a minimal height to
        // read the width; the wrapped rows are then counted and the rect resolved again.
        // Sizing from `body.len()` (the unwrapped count) made the hit box smaller than
        // the painted box - a click on a wrapped row was rejected as "outside" - which is
        // the disagreement this row exists to remove, not just to move.
        let inner = (Self::modal_rect(1, width, height).width as usize).saturating_sub(4);
        let wrapped_rows: usize = body.iter().map(|line| wrap_count(line, inner).max(1)).sum();
        // The painter trims a body that cannot fit, so the rect's content count must be
        // the *clamped* one or the two disagree again in the tall case.
        let budget =
            (Self::modal_rect(usize::MAX, width, height).height as usize).saturating_sub(2);
        let rect = Self::modal_rect(wrapped_rows.min(budget), width, height);
        let (col, row) = (col as usize, row as usize);
        let (rcol, rrow) = (rect.col as usize, rect.row as usize);
        if col < rcol || col >= rcol + rect.width as usize {
            return None;
        }
        if row < rrow || row >= rrow + rect.height as usize {
            return None;
        }
        // Row 0 is the title frame, the last row the bottom frame.
        let content = row - rrow;
        if content == 0 || content >= rect.height as usize - 1 {
            return Some(ExtClick::Swallowed);
        }
        // Content rows: `│ {wrapped} │` - two frame columns, then the
        // wrapped segments of each body line in order.
        let mut wrapped: Vec<usize> = Vec::with_capacity(body.len() + 1);
        let mut rows = 0;
        for line in &body {
            wrapped.push(rows);
            rows += wrap_count(line, inner).max(1);
        }
        wrapped.push(rows);
        let line_index = wrapped
            .iter()
            .rposition(|start| *start < content)
            .unwrap_or(0);
        let rel_col = col.saturating_sub(rcol + 2);
        let rel_row = line_index;
        let input = match hits
            .iter()
            .find(|hit| hit.line == line_index && rel_col >= hit.col_start && rel_col < hit.col_end)
        {
            Some(hit) => lca_protocol::UiInput::ClickWidget { id: hit.id.clone() },
            None => lca_protocol::UiInput::Click {
                col: rel_col as u32,
                row: rel_row as u32,
            },
        };
        self.send_ext_input("modal", &input);
        Some(ExtClick::Event("modal".to_string(), input))
    }

    /// Hit-test the panel: the right columns, one row per line. A
    /// button span names its widget, any other panel cell reports
    /// relative coordinates.
    pub(crate) fn click_panel(&mut self, col: u16, row: u16, width: u16) -> Option<ExtClick> {
        let panel_w = 40usize.min(width as usize / 2);
        let origin = (width as usize).saturating_sub(panel_w);
        let (col, row) = (col as usize, row as usize);
        // gh #237: the `│ ` border owns the panel's first two cells;
        // widget columns start past it, where the painter put them.
        if col < origin + 2 {
            return None;
        }
        let col = col - origin - 2;
        let trees = self
            .world
            .options
            .render_regions
            .as_ref()
            .map(|render| render("panel"))
            .unwrap_or_default();
        let mut line = 0;
        for (_name, tree) in &trees {
            let ctx = crate::ext_widgets::widget_ctx(
                &self.theme,
                "panel",
                width as usize,
                &self.world.ext_scroll,
            );
            let (lines, hits) = widget_render(&tree.nodes, &ctx);
            if row >= line && row < line + lines.len() {
                let rel_row = row - line;
                let rel_col = col;
                let input = match hits.iter().find(|hit| {
                    hit.line == rel_row && rel_col >= hit.col_start && rel_col < hit.col_end
                }) {
                    Some(hit) => lca_protocol::UiInput::ClickWidget { id: hit.id.clone() },
                    None => lca_protocol::UiInput::Click {
                        col: rel_col as u32,
                        row: rel_row as u32,
                    },
                };
                self.send_ext_input("panel", &input);
                return Some(ExtClick::Event("panel".to_string(), input));
            }
            line += lines.len();
        }
        // Inside the panel columns but past the last line: chrome.
        Some(ExtClick::Swallowed)
    }

    /// Roll the wheel over an extension region (gh #172): the region's
    /// scroll offset moves and a `Scroll` input rides the interactor, so
    /// scroll containers glide and the extension hears the gesture too.
    /// `true` means the wheel was consumed.
    pub fn wheel_extension(
        &mut self,
        col: u16,
        row: u16,
        width: u16,
        height: u16,
        delta: i32,
    ) -> bool {
        if !self.screen_mode {
            return false;
        }
        // The dialog's own select scrolls its highlight (gh #124): the
        // wheel is keys the loop never saw.
        if self.world.overlays.has::<DialogModal>() {
            if matches!(
                self.world
                    .overlays
                    .get::<DialogModal>()
                    .map(|modal| &modal.exchange.dialog),
                // A questionnaire's active tab scrolls its own option list the
                // same way (gh #407): the wheel is keys the loop never saw.
                Some(lca_protocol::UiDialog::Select { .. })
                    | Some(lca_protocol::UiDialog::Questionnaire { .. })
            ) {
                let key = if delta > 0 { "down" } else { "up" };
                crate::dialogs::handle_dialog(self, "", Some(key));
            }
            return true;
        }
        if self.world.overlays.has::<ExtensionModal>() {
            self.bump_scroll("modal", delta);
            self.send_ext_input("modal", &lca_protocol::UiInput::Scroll { delta });
            return true;
        }
        if self.panel_shown(width, height) {
            let panel_w = 40usize.min(width as usize / 2);
            if (col as usize) >= (width as usize).saturating_sub(panel_w) {
                let _ = row;
                self.bump_scroll("panel", delta);
                self.send_ext_input("panel", &lca_protocol::UiInput::Scroll { delta });
                return true;
            }
        }
        false
    }

    /// Move one region's scroll offset, clamped at zero (the viewport
    /// clamps the top: an offset past the content shows the tail).
    fn bump_scroll(&mut self, region: &str, delta: i32) {
        let offset = self.world.ext_scroll.entry(region.to_string()).or_insert(0);
        if delta > 0 {
            *offset = offset.saturating_add(delta as usize);
        } else {
            *offset = offset.saturating_sub((-delta) as usize);
        }
    }
}

/// How many terminal rows one box-content line wraps to (gh #178's
/// wrap, without the link pass: links never change the row count).
fn wrap_count(line: &str, inner: usize) -> usize {
    lca_tui::engine::text::wrap_text_with_ansi(line, inner.max(1)).len()
}

// Gh #164: the scrollbar half of pointer routing. The renderer owns
// text selection, so a drag must never reach it; the geometry lives
// here with the frame, so the hit-test, the drag math, and the paint
// share one rule (pi splits the same work between `tui-alt-screen.ts`
// and `layout.ts` because pi's renderer owns its geometry - LCA's
// does not, hence the interface side).

/// What a press on the scrollbar column means (gh #164): the stepper
/// cells keep their prompt-jump clicks (gh #173), a track row starts a
/// drag, anything else misses.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScrollbarHit {
    /// A track row: starts a scrollbar drag.
    Track,
    /// A stepper cell (▲/▼): keeps its click.
    Stepper,
    /// Not on the scrollbar.
    Miss,
}

impl Chat {
    /// Hit-test the scrollbar column for this frame (gh #164): pure
    /// over the same geometry the frame paints. Alt-screen only, like
    /// every other click path.
    pub fn scrollbar_hit(
        &self,
        col: u16,
        row: u16,
        width: u16,
        height: u16,
        scroll: u16,
    ) -> ScrollbarHit {
        if !self.screen_mode {
            return ScrollbarHit::Miss;
        }
        let Some(geometry) = self.scrollbar_for_frame(width, height, scroll) else {
            return ScrollbarHit::Miss;
        };
        // gh #209: the tab bar owns the top rows (its own hit
        // test runs first); transcript rows sit below it.
        let tab = self.tab_top(width);
        if row < tab {
            return ScrollbarHit::Miss;
        }
        let row = row - tab;
        if col != geometry.column || row >= geometry.rows {
            return ScrollbarHit::Miss;
        }
        if row == 0 || row + 1 >= geometry.rows {
            return ScrollbarHit::Stepper;
        }
        ScrollbarHit::Track
    }

    /// Refresh the scrollbar hover flag from a pointer cell (gh #164):
    /// pi re-evaluates hover on every mouse event, so a drag release
    /// off the track does not leave a stale solid thumb behind.
    pub fn refresh_scrollbar_hover(
        &mut self,
        col: u16,
        row: u16,
        width: u16,
        height: u16,
        scroll: u16,
    ) {
        self.scrollbar_hover =
            self.scrollbar_hit(col, row, width, height, scroll) == ScrollbarHit::Track;
    }

    /// Map a drag pointer row to a scroll offset (gh #164, pi's
    /// `scrollScrollbarToPointer`): the thumb slides so the grab point
    /// follows the pointer, clamped to the track, with scroll measured
    /// from the live bottom. `None` when no scrollbar paints.
    pub fn scrollbar_drag_scroll(
        &self,
        width: u16,
        height: u16,
        scroll: u16,
        pointer_row: u16,
        grab: u16,
    ) -> Option<u16> {
        if !self.screen_mode {
            return None;
        }
        let geometry = self.scrollbar_for_frame(width, height, scroll)?;
        let (content, window) = self.scroll_extent(width, height);
        if content <= window || window == 0 {
            return None;
        }
        let max = content.saturating_sub(window);
        let travel = geometry.rows.saturating_sub(geometry.thumb_height) as f64;
        // gh #209: the drag maps pointer rows to track rows below
        // the tab bar.
        let pointer_row = pointer_row.saturating_sub(self.tab_top(width));
        let offset = f64::from(pointer_row.saturating_sub(grab)).clamp(0.0, travel);
        let top = if travel <= 0.0 {
            0.0
        } else {
            (offset / travel * max as f64).round()
        };
        u16::try_from(max.saturating_sub(top as usize)).ok()
    }
}

impl Chat {
    /// Whether a drawer tab shows this frame (gh #207): an open panel
    /// always carries its ▶, a closed one shows ◀ only when an
    /// extension actually registered for the panel region.
    pub fn has_panel(&self) -> bool {
        if self.world.panel_open {
            return true;
        }
        self.world
            .options
            .render_regions
            .as_ref()
            .is_some_and(|render| !render("panel").is_empty())
    }

    /// The drawer tab's cell (gh #207, bottom-pinned by gh #237):
    /// `(col, row)` on the transcript window's bottom row - one cell
    /// left of the scrollbar when closed, the panel edge when open.
    /// `None` with no panel region (zero clutter) or off fullscreen.
    pub fn drawer_rect(&self, width: u16, height: u16) -> Option<(u16, u16)> {
        if !self.screen_mode || !self.has_panel() || width == 0 || height == 0 {
            return None;
        }
        // gh #209: below the fullscreen tab bar when it shows.
        let row = (self.window_height(width, height) as u16)
            .saturating_sub(1)
            .saturating_add(self.tab_top(width));
        let col = if self.world.panel_open && self.panel_shown(width, height) {
            width.saturating_sub(super::render::panel_width(width) as u16)
        } else {
            width.saturating_sub(2)
        };
        Some((col, row))
    }

    /// Refresh the drawer hover flag (gh #207): the frame paints the
    /// tab in accent while set.
    pub fn refresh_drawer_hover(&mut self, col: u16, row: u16, width: u16, height: u16) {
        self.drawer_hover = self.drawer_rect(width, height) == Some((col, row));
    }

    /// Click the drawer tab (gh #207): the same flip as Alt+X.
    /// Returns false off the tab.
    pub fn click_drawer(&mut self, col: u16, row: u16, width: u16, height: u16) -> bool {
        if self.drawer_rect(width, height) != Some((col, row)) {
            return false;
        }
        self.world.panel_open = !self.world.panel_open;
        true
    }

    /// Click-to-focus the composer (gh #165, pi's click-to-focus
    /// routing): a click inside the editor rows dismisses any open
    /// picker and places the caret under the pointer for immediate
    /// typing. Returns false outside the editor rows.
    pub fn place_editor_caret(&mut self, col: u16, row: u16, width: u16, height: u16) -> bool {
        let Some((top, len)) = self.editor_rect(width, height) else {
            return false;
        };
        // The frame caps focus the editor too (gh #249): the top cap
        // lands on the first text row, the bottom cap on the last.
        if row + 1 < top || row > top.saturating_add(len) {
            return false;
        }
        if self.picker_open() {
            // Pi's click-to-focus: the click belongs to the composer,
            // so the picker takes the Escape path (a theme preview
            // restores, like a keyboard cancel).
            let _ = self.handle_picker_key("", Some("escape"));
        }
        // The dock paints one pad cell before the editor text (gh
        // #249; the editor maps the rest past its own `padding_x`).
        let local_col = col.saturating_sub(1) as usize;
        let local_row = row.saturating_sub(top).min(len.saturating_sub(1)) as usize;
        self.editor.handle_click(local_col, local_row);
        true
    }
}

// Gh #167: the picker half of pointer routing. Every picker draws
// through `picker_overlay` (bottom-anchored above the composer), so one
// layout rule maps them all: the box rect from the picker's body length,
// then body rows to items. Complex bodies (grants groups, settings
// sections) come from the picker's own `mouse_rows` walk, which mirrors
// its compose arm.

/// What a pointer cell means against the open picker (gh #167).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PickerHit {
    /// An item row, in the picker's item space: highlight on hover,
    /// confirm on click.
    Item(usize),
    /// Box chrome (frame, headers, hints, dividers, position rows):
    /// eats presses, selects nothing.
    Chrome,
    /// Outside the box: dismiss without confirming.
    Backdrop,
}

/// What a picker release decided (gh #386 gap 2).
///
/// The abort carries the value it restored so a caller (and a row) can assert the
/// restore happened without reading the picker's field - the restored value is the
/// `selected` the frame now paints.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReleaseOutcome {
    /// The release landed on the pressed item: confirm it.
    Confirm,
    /// The release landed elsewhere: the selection was put back to `restore`.
    Abort {
        /// The selection the press replaced, now restored.
        restore: usize,
    },
}

impl Chat {
    /// The open picker's painted box and per-body-row item map (gh
    /// #167): `Some(index)` rows highlight and confirm, `None` rows are
    /// chrome. `None` when no picker is open. Body rows are assumed
    /// unwrapped - a picker row past ~90 cells wraps, and its
    /// continuation hits as the next row.
    ///
    /// The map is sliced to the painted rolling window (gh #226): the
    /// painter stored `(start, end)` on the last frame, so the hit test
    /// reads back what is drawn. The rect re-resolves over the windowed
    /// content through the same options the painter uses.
    pub(crate) fn picker_layout(
        &self,
        width: u16,
        height: u16,
    ) -> Option<(Rect, Vec<Option<usize>>)> {
        if !self.screen_mode {
            return None;
        }
        let map: Vec<Option<usize>> = if let Some(picker) = self.world.overlays.get::<TreePicker>()
        {
            std::iter::repeat_n(None, 2)
                .chain((0..picker.visible_len()).map(Some))
                .collect()
        } else if let Some(picker) = self.world.overlays.get::<ResumePicker>() {
            let mut map = vec![None, None];
            if picker.matches.is_empty() {
                map.push(None);
            } else {
                map.extend((0..picker.matches.len()).map(Some));
            }
            map
        } else if let Some(picker) = self.world.overlays.get::<ForkPicker>() {
            std::iter::repeat_n(None, 2)
                .chain((0..picker.messages.len()).flat_map(|index| [Some(index); 3]))
                .collect()
        } else if let Some(picker) = self.world.overlays.get::<ScopedModelsPicker>() {
            std::iter::repeat_n(None, 2)
                .chain((0..picker.rows.len()).map(Some))
                .collect()
        } else if let Some(picker) = self.world.overlays.get::<GrantPicker>() {
            picker.mouse_rows()
        } else if let Some(picker) = self.world.overlays.get::<ThemePicker>() {
            let _ = picker;
            std::iter::repeat_n(None, 2)
                .chain((0..self.theme_names.len()).map(Some))
                .collect()
        } else if let Some(picker) = self.world.overlays.get::<TrustPicker>() {
            let _ = picker;
            std::iter::repeat_n(None, 4)
                .chain((0..TRUST_OPTIONS.len()).map(Some))
                .collect()
        } else if let Some(picker) = self.world.overlays.get::<ThinkingPicker>() {
            std::iter::repeat_n(None, 2)
                .chain((0..picker.offered.len() + 1).map(Some))
                .collect()
        } else if let Some(picker) = self.world.overlays.get::<SettingsPicker>() {
            // A `VisibleIdx` is already the drawn position; the shared map is
            // `usize` because nine other pickers carry their own item space.
            picker
                .mouse_rows()
                .into_iter()
                .map(|item| item.map(|at| at.0))
                .collect()
        } else if let Some(picker) = self.world.overlays.get::<ModelPicker>() {
            let mut map = vec![None, None];
            if picker.matches.is_empty() {
                map.push(None);
            } else {
                map.extend((0..picker.matches.len()).map(Some));
                // Pi's `(1/126)` position row rides under the items.
                map.push(None);
            }
            map
        } else {
            // Gh #636 §2: the five panel-shaped pickers. Before this they had no
            // hit-box at all, so **any** click inside the box fell through to
            // `handle_picker_key("", "escape")` - cancelling MCP OAuth sign-in,
            // closing the `/extensions` hub, or dropping the install consent - and
            // then leaked on to the transcript. `items` names the row that a click
            // acts on; the rest of the box is chrome.
            let hit_box = self.panel_hit_box()?;
            let mut map = vec![None; hit_box.len];
            for (row, item) in hit_box.items {
                if let Some(slot) = map.get_mut(row) {
                    *slot = Some(item);
                }
            }
            map
        };
        // The same options `overlay_box_picker` paints with, so the
        // hit box and the painted box are one rule.
        let above = self.composer_height(width);
        let options = super::render::picker_overlay_options(height, above);
        let (start, end, content) = self.picker_window.get();
        let start = start.min(map.len());
        let end = end.clamp(start, map.len());
        // The painter's own content height when this frame drew the
        // window, else the full list (the painter's arithmetic for an
        // unwindowed box).
        let content = if content == 0 {
            u16::try_from(map.len().saturating_add(3)).unwrap_or(u16::MAX)
        } else {
            content
        };
        let rect = resolve_overlay_layout(&options, width, height, content);
        Some((rect, map[start..end].to_vec()))
    }

    /// Map a viewport cell to the open picker (gh #167): items
    /// highlight and confirm, chrome eats the gesture, the backdrop
    /// dismisses. `None` when no picker is open.
    pub fn picker_hit(&self, col: u16, row: u16, width: u16, height: u16) -> Option<PickerHit> {
        let (rect, map) = self.picker_layout(width, height)?;
        // The painted rows: title + body + bottom frame, clipped to the
        // viewport exactly like `overlay_box_placed` clips them.
        let painted = (map.len().saturating_add(3)).min(height as usize);
        let bottom = (rect.row as usize).saturating_add(painted);
        if col < rect.col
            || col >= rect.col.saturating_add(rect.width)
            || row < rect.row
            || (row as usize) >= bottom
        {
            return Some(PickerHit::Backdrop);
        }
        if row == rect.row {
            return Some(PickerHit::Chrome);
        }
        match map.get((row - rect.row - 1) as usize) {
            Some(Some(item)) => Some(PickerHit::Item(*item)),
            _ => Some(PickerHit::Chrome),
        }
    }

    /// A mouse **move** over a picker (gh #386 gap 2): does nothing.
    ///
    /// pi's rule, verbatim from `select-list.ts::handleMouse`:
    ///
    /// ```text
    /// // Hover must not change selection: the visible range is centered on it.
    /// ```
    ///
    /// This is a deliberate no-op and it is the whole fix. The rolling window is
    /// `selected - max_visible/2` (`render.rs::picker_window`), so writing
    /// `selected` on a move re-centered the window under a stationary cursor: the
    /// row beneath the pointer changed, that produced another move, and the list
    /// walked itself to the end. Merely resting the pointer over `/model` was
    /// enough.
    ///
    /// **Keeping the write and freezing the window is not a fix**, it is a worse
    /// bug: the highlight would sit still while `selected` silently moved, so the
    /// next `Enter` would confirm a row the user never pointed at. Move must not
    /// touch `selected` at all.
    ///
    /// `item` is accepted so the signature matches the other three arms of the
    /// table - every input kind takes the item it landed on, and one of them
    /// deliberately ignores it.
    pub fn picker_hover(&mut self, item: usize) {
        let _ = item;
    }

    /// The **press** arm of the table (gh #386 gap 2): previews the pressed item
    /// and remembers what it replaced.
    ///
    /// pi's `mousePressedIndex` arm: pressing selects immediately, so the user sees
    /// what a release would confirm. `picker_press` records the pair, which is what
    /// makes the preview reversible. `None` is a press on chrome - it previews
    /// nothing but still owns the gesture, so a release on it aborts like any other.
    ///
    /// The remembered value is the second half of the tuple and the reason a
    /// drag-off can restore: [`Self::picker_release_item`] puts it back.
    pub fn picker_press_item(&mut self, item: Option<usize>) {
        let prior = self.picker_selected();
        self.picker_press = Some((item, prior));
        if let Some(item) = item {
            self.select_picker_item(item);
        }
    }

    /// [`Self::picker_press_item`] for an item that is definitely a row.
    pub fn picker_press(&mut self, item: usize) {
        self.picker_press_item(Some(item));
    }

    /// The release half of the table (gh #386 gap 2): **confirm** if it landed on
    /// the pressed item, otherwise **abort and restore** the selection the press
    /// replaced.
    ///
    /// This is the piece that gets forgotten, and it is why the press remembers the
    /// prior value. A drag-off that left the preview standing would mean the next
    /// `Enter` confirmed a row nobody chose.
    pub fn picker_release(&mut self, item: usize) -> ReleaseOutcome {
        self.picker_release_item(Some(item))
    }

    /// [`Self::picker_release`] for a cell that may be chrome or the backdrop.
    pub fn picker_release_item(&mut self, item: Option<usize>) -> ReleaseOutcome {
        let Some((pressed, prior)) = self.picker_press.take() else {
            // No press owns this release (an orphan event): nothing to confirm and
            // nothing to restore.
            return ReleaseOutcome::Abort {
                restore: self.picker_selected(),
            };
        };
        if item.is_some() && item == pressed {
            return ReleaseOutcome::Confirm;
        }
        // Abort: put the selection back where the user left it.
        self.select_picker_item(prior);
        ReleaseOutcome::Abort { restore: prior }
    }

    /// The open picker's `selected`, or `0` when none is open.
    fn picker_selected(&self) -> usize {
        // Gh #636 §3: the five panel-shaped pickers select too. They had a
        // hit-box (slice 1) but no arm here, so a press on a hub row or an
        // `/ext` row previewed nothing and the release's `Enter` acted on
        // whatever row was highlighted before the click - the wrong extension.
        if let Some(wizard) = self.world.overlays.get::<SteppedWizard>() {
            return wizard.current;
        }
        if let Some(manager) = self.world.overlays.get::<McpManager>()
            && matches!(manager.screen, crate::chat_mcp::McpScreen::List)
        {
            return manager.selected;
        }
        if let Some(manager) = self
            .world
            .overlays
            .get::<crate::chat_config::ConfigManager>()
        {
            return manager.selected;
        }
        if let Some(manager) = self.world.overlays.get::<ExtensionManager>() {
            return manager.selected;
        }
        if let Some(hub) = self.world.overlays.get::<ExtensionHub>() {
            return hub.selected;
        }
        if let Some(picker) = self.world.overlays.get::<TreePicker>() {
            picker.selected
        } else if let Some(picker) = self.world.overlays.get::<ResumePicker>() {
            picker.selected
        } else if let Some(picker) = self.world.overlays.get::<ForkPicker>() {
            picker.selected
        } else if let Some(picker) = self.world.overlays.get::<ScopedModelsPicker>() {
            picker.selected
        } else if let Some(picker) = self.world.overlays.get::<GrantPicker>() {
            picker.selected
        } else if let Some(picker) = self.world.overlays.get::<ThemePicker>() {
            picker.selected
        } else if let Some(picker) = self.world.overlays.get::<TrustPicker>() {
            picker.selected
        } else if let Some(picker) = self.world.overlays.get::<ThinkingPicker>() {
            picker.selected
        } else if let Some(picker) = self.world.overlays.get::<SettingsPicker>() {
            // The press/release contract compares *item* positions, so the
            // settings picker reports where its selection is drawn (gh #637).
            picker.selected_position().unwrap_or_default().0
        } else if let Some(picker) = self.world.overlays.get::<ModelPicker>() {
            picker.selected
        } else {
            0
        }
    }

    /// Write one item into the open picker's `selected` (gh #386 gap 2): the one
    /// place the press and the abort both go through, so a preview and a restore
    /// cannot disagree about clamping or about the theme's live preview.
    ///
    /// The per-picker `else if` chain is the reason all ten pickers inherit the
    /// table: none of them owns mouse code, they differ only in which field this
    /// writes.
    pub fn select_picker_item(&mut self, item: usize) {
        // The panel-shaped five, first: their `selected` (or the wizard's
        // `current`) is what their `Enter` acts on, so a click that does not
        // write it confirms the wrong row (gh #636 §3).
        if let Some(wizard) = self.world.overlays.get_mut::<SteppedWizard>() {
            wizard.current = item.min(wizard.steps.len().saturating_sub(1));
            return;
        }
        if let Some(manager) = self.world.overlays.get_mut::<McpManager>()
            && matches!(manager.screen, crate::chat_mcp::McpScreen::List)
        {
            manager.selected = item.min(manager.rows.len().saturating_sub(1));
            return;
        }
        if let Some(manager) = self
            .world
            .overlays
            .get_mut::<crate::chat_config::ConfigManager>()
        {
            let len = manager.data.scope(manager.scope).rows.len();
            manager.selected = item.min(len.saturating_sub(1));
            return;
        }
        if let Some(manager) = self.world.overlays.get_mut::<ExtensionManager>() {
            manager.selected = item.min(manager.rows.len().saturating_sub(1));
            return;
        }
        if let Some(hub) = self.world.overlays.get_mut::<ExtensionHub>() {
            hub.selected = item.min(hub.matches.len().saturating_sub(1));
            return;
        }
        if let Some(picker) = self.world.overlays.get_mut::<TreePicker>() {
            picker.selected = item.min(picker.visible_len().saturating_sub(1));
        } else if let Some(picker) = self.world.overlays.get_mut::<ResumePicker>() {
            // Gh #395 slice 4: a click chooses a row as much as an arrow does, so
            // it touches the selection - otherwise the next batch would snap the
            // cursor back to the top under the reader's pointer (the rule slice 3
            // stated for keys, reached by the mouse).
            picker.touch();
            picker.selected = item.min(picker.matches.len().saturating_sub(1));
        } else if let Some(picker) = self.world.overlays.get_mut::<ForkPicker>() {
            picker.selected = item.min(picker.messages.len().saturating_sub(1));
        } else if let Some(picker) = self.world.overlays.get_mut::<ScopedModelsPicker>() {
            picker.selected = item.min(picker.rows.len().saturating_sub(1));
        } else if let Some(picker) = self.world.overlays.get_mut::<GrantPicker>() {
            picker.selected = item.min(picker.entries.len().saturating_sub(1));
        } else if self.world.overlays.has::<ThemePicker>() {
            let selected = item.min(self.theme_names.len().saturating_sub(1));
            if let Some(picker) = self.world.overlays.get_mut::<ThemePicker>() {
                picker.selected = selected;
                picker.preview_side = None;
            }
            self.preview_theme_at(selected, None);
        } else if let Some(picker) = self.world.overlays.get_mut::<TrustPicker>() {
            picker.selected = item.min(TRUST_OPTIONS.len().saturating_sub(1));
        } else if let Some(picker) = self.world.overlays.get_mut::<ThinkingPicker>() {
            picker.selected = item.min(picker.offered.len());
        } else if let Some(picker) = self.world.overlays.get_mut::<SettingsPicker>() {
            // Gh #637: the item is a **drawn** position (the hit box was built
            // from the visible rows), so it goes through the one conversion.
            picker.select_visible(crate::chat_pickers::VisibleIdx(item));
        } else if let Some(picker) = self.world.overlays.get_mut::<ModelPicker>() {
            picker.selected = item.min(picker.matches.len().saturating_sub(1));
        }
    }

    /// The **wheel** arm of the picker input table (gh #226, gh #386 gap 2): one
    /// item per physical event, the rolling window following `selected` on the next
    /// frame. Silent when no picker is open.
    ///
    /// `delta` is the event's sign, and the caller clamps it to ±1: a picker moves
    /// by *items*, not by a continuum of rows, so the transcript's `WheelAccel`
    /// must not be applied here. A trackpad momentum burst then walks the list one
    /// row per event instead of flying through it.
    ///
    /// It also **clamps rather than wraps** - `Math.max(0, Math.min(len - 1,
    /// selected + delta))` in pi - even though pi's keyboard wraps. The two input
    /// kinds differ on purpose.
    pub fn wheel_picker(&mut self, delta: i8) {
        fn step(selected: usize, max: usize, delta: i8) -> usize {
            (selected as i64 + delta as i64).clamp(0, max as i64) as usize
        }
        if let Some(picker) = self.world.overlays.get_mut::<TreePicker>() {
            picker.selected = step(
                picker.selected,
                picker.visible_len().saturating_sub(1),
                delta,
            );
        } else if let Some(picker) = self.world.overlays.get_mut::<ResumePicker>() {
            picker.touch();
            picker.selected = step(
                picker.selected,
                picker.matches.len().saturating_sub(1),
                delta,
            );
        } else if let Some(picker) = self.world.overlays.get_mut::<ForkPicker>() {
            picker.selected = step(
                picker.selected,
                picker.messages.len().saturating_sub(1),
                delta,
            );
        } else if let Some(picker) = self.world.overlays.get_mut::<ScopedModelsPicker>() {
            picker.selected = step(picker.selected, picker.rows.len().saturating_sub(1), delta);
        } else if let Some(picker) = self.world.overlays.get_mut::<GrantPicker>() {
            picker.selected = step(
                picker.selected,
                picker.entries.len().saturating_sub(1),
                delta,
            );
        } else if self.world.overlays.has::<ThemePicker>() {
            let selected = step(
                self.world
                    .overlays
                    .get::<ThemePicker>()
                    .map(|picker| picker.selected)
                    .unwrap_or(0),
                self.theme_names.len().saturating_sub(1),
                delta,
            );
            if let Some(picker) = self.world.overlays.get_mut::<ThemePicker>() {
                picker.selected = selected;
                picker.preview_side = None;
            }
            self.preview_theme_at(selected, None);
        } else if let Some(picker) = self.world.overlays.get_mut::<TrustPicker>() {
            picker.selected = step(
                picker.selected,
                TRUST_OPTIONS.len().saturating_sub(1),
                delta,
            );
        } else if let Some(picker) = self.world.overlays.get_mut::<ThinkingPicker>() {
            picker.selected = step(picker.selected, picker.offered.len(), delta);
        } else if let Some(picker) = self.world.overlays.get_mut::<SettingsPicker>() {
            picker.move_selection(isize::from(delta));
        } else if let Some(picker) = self.world.overlays.get_mut::<ModelPicker>() {
            picker.selected = step(
                picker.selected,
                picker.matches.len().saturating_sub(1),
                delta,
            );
        }
    }

    /// Confirm the highlighted item (gh #167): every picker's Enter
    /// path, except the checklist toggles its row (space) instead of
    /// saving. Silent when no picker is open.
    pub fn confirm_picker_item(&mut self) {
        if !self.picker_open() {
            return;
        }
        if self.world.overlays.has::<ScopedModelsPicker>() {
            let _ = self.handle_scoped_models_key("", Some("space"));
        } else {
            let _ = self.handle_picker_key("", Some("enter"));
        }
    }
}

// Gh #210: hover tooltips. A stationary pointer names the interactable
// under it; any motion, press, or key dismisses. The frame paints the
// stored block last, so tooltips ride over everything.

/// A tooltip waits this long on a stationary hover before showing.
const TOOLTIP_DEBOUNCE_MS: u128 = 250;

/// A shown tooltip: placed lines over the viewport.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Tooltip {
    /// The wrapped lines, for the painter.
    pub lines: Vec<String>,
    /// The viewport column.
    pub col: u16,
    /// The viewport row.
    pub row: u16,
}

impl Chat {
    /// The tooltip text for a viewport cell (gh #210): drawer, the
    /// scrollbar steppers, the jump indicator, tool headers, thinking
    /// runs. `None` for plain rows - and always off fullscreen, where
    /// no hover exists to name anything.
    pub fn tooltip_at(
        &self,
        col: u16,
        row: u16,
        width: u16,
        height: u16,
        scroll: u16,
    ) -> Option<String> {
        if !self.screen_mode {
            return None;
        }
        if self.drawer_rect(width, height) == Some((col, row)) {
            return Some("Toggle extension panel\nAlt+X".to_string());
        }
        // Gh #244: the footer's `[YOLO]` badge explains itself on hover. This is a
        // **frame** row (`yolo_badge_cells` already accounts for the tab bar the way
        // the painter does), so it is checked against the frame row, before the
        // transcript offset below.
        if let Some((badge_row, first, past_last)) = self.yolo_badge_cells(width, height)
            && row == badge_row
            && col >= first
            && col < past_last
        {
            return Some("every permission prompt auto-approved (--yolo)".to_string());
        }
        // Gh #331: everything from here down addresses the **transcript** window,
        // which starts `tab_top` rows below the frame's top. The scrollbar and the
        // drawer already subtracted that themselves, so a hover over a tool header
        // named the entry one row lower - the pointer sat on one card and the tooltip
        // described the next. One subtraction, in one place, before any transcript
        // reader; no `+1` at any of them.
        let tab_rows = self.tab_top(width);
        if row < tab_rows {
            return None;
        }
        let row = row - tab_rows;
        let geometry = self.scrollbar_for_frame(width, height, scroll);
        if let Some(geometry) = &geometry
            && col == geometry.column
            && row < geometry.rows
        {
            if row == 0 {
                return Some(format!(
                    "Previous prompt · {}",
                    self.keybindings.display_keys("app.prompt.previous")
                ));
            }
            if row + 1 >= geometry.rows {
                return Some(format!(
                    "Next prompt · {}",
                    self.keybindings.display_keys("app.prompt.next")
                ));
            }
            return None;
        }
        let (content, window) = self.scroll_extent(width, height);
        if window == 0 || row as usize >= window {
            return None;
        }
        let from_bottom = (scroll as usize).min(content.saturating_sub(window));
        // The jump indicator stops before the scrollbar (gh #173), so a
        // tooltip there would lie over the stepper: skip its column.
        if from_bottom > 0
            && row as usize + 1 == window
            && geometry
                .as_ref()
                .is_none_or(|geometry| col != geometry.column)
        {
            return Some(format!(
                "Back to latest · {}",
                self.keybindings.display_keys("tui.altScreen.bottom")
            ));
        }
        // The same window math `click_at` hit-tests by (gh #35).
        let end = content.saturating_sub(from_bottom);
        let start = end.saturating_sub(window);
        match self
            .transcript
            .entry_at_row(width, &self.theme, start + row as usize)
        {
            Some(EntryHit::Thinking(_)) => Some(format!(
                "Cycle thinking · {}",
                self.keybindings.display_keys("app.thinking.toggle")
            )),
            Some(EntryHit::ToolHeader(index) | EntryHit::ToolBody(index)) => {
                match self.transcript.tool_card_expanded(index) {
                    Some(true) => Some("Collapse output".to_string()),
                    Some(false) => Some("Expand output".to_string()),
                    None => None,
                }
            }
            Some(EntryHit::MetaCard(index)) => match self.transcript.meta_card_expanded(index) {
                Some(true) => Some("Collapse summary".to_string()),
                Some(false) => Some("Expand summary".to_string()),
                None => None,
            },
            None => None,
        }
    }

    /// Record a hover cell (gh #210): a cell with tooltip text holds a
    /// showing tooltip, anything else dismisses and rearms the clock.
    /// #229: the same tip text on a new cell repositions the open
    /// tooltip instead of freezing it (reposition, not reopen); the
    /// 250 ms debut delay is untouched.
    pub fn note_hover(&mut self, col: u16, row: u16, width: u16, height: u16, scroll: u16) {
        let now = self.tooltip_at(col, row, width, height, scroll);
        let shown = self.tooltip.as_ref().map(|tip| tip.lines.join("\n"));
        if now.is_some() && shown.as_deref() == now.as_deref() {
            if let Some(tip) = self.tooltip.as_mut() {
                let wide = tip
                    .lines
                    .iter()
                    .map(|line| visible_width(line))
                    .max()
                    .unwrap_or(0);
                let (x, y) = tooltip_place(width, height, col, row, wide, tip.lines.len());
                tip.col = x;
                tip.row = y;
            }
            return;
        }
        self.tooltip = None;
        self.hover_at = now.map(|_| (col, row, Instant::now()));
    }

    /// Dismiss any tooltip and rearm the hover clock (gh #210): keys,
    /// presses, wheels, and resizes all clear the air.
    pub fn dismiss_tooltip(&mut self) {
        self.tooltip = None;
        self.hover_at = None;
    }

    /// Show a due tooltip (gh #210): the pointer sat 250 ms over a
    /// tipped cell. Returns whether a tooltip newly showed (the loop
    /// repaints on `true`). `now` rides a parameter so tests fake time.
    pub fn poll_tooltip(&mut self, width: u16, height: u16, scroll: u16, now: Instant) -> bool {
        if self.tooltip.is_some() {
            return false;
        }
        let Some((col, row, at)) = self.hover_at else {
            return false;
        };
        if now.duration_since(at).as_millis() < TOOLTIP_DEBOUNCE_MS {
            return false;
        }
        let Some(text) = self.tooltip_at(col, row, width, height, scroll) else {
            return false;
        };
        let lines = tooltip_lines(&text, TOOLTIP_MAX_WIDTH);
        let wide = lines
            .iter()
            .map(|line| visible_width(line))
            .max()
            .unwrap_or(0);
        let (x, y) = tooltip_place(width, height, col, row, wide, lines.len());
        self.tooltip = Some(Tooltip {
            lines,
            col: x,
            row: y,
        });
        true
    }

    /// Paint a due tooltip over the frame (gh #210): last, so it rides
    /// over transcript, dock, and overlays alike.
    pub(super) fn paint_tooltip(&self, lines: &mut [String]) {
        if let Some(tip) = &self.tooltip {
            paint_tooltip(lines, tip.col, tip.row, &tip.lines, &self.theme);
        }
    }
}
