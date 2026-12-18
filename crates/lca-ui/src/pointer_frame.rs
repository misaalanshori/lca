//! The recorded last-frame pointer geometry and the one precedence table the
//! mouse path routes by (gh #374).
//!
//! Hit-testing used to call `sections`, `entry_at_row` and `widget_render`
//! again at click time, so the frame the reader saw and the frame the click
//! was resolved against could drift. The viewport records every hit-testable
//! region once as it paints; [`PointerFrame::target_at`] resolves a cell in
//! the pinned order: drag capture -> chrome -> editor caret rows -> extension
//! cells -> transcript toggles -> OSC 8 links -> selection. No click path
//! re-renders to resolve a coordinate.

use lca_tui::engine::core::Rect;
use lca_tui::widgets::tabs::TabHit;

use crate::chat_render::ScrollbarGeometry;
use crate::ext_widgets::ButtonHit;
use crate::transcript::EntryHit;

/// The seven rungs of the pinned pointer precedence (read by the regression
/// row that pins the order).
#[allow(dead_code)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PointerRoute {
    /// An in-flight drag (scrollbar or selection press) owns the pointer.
    DragCapture,
    /// Top overlay, tab bar, drawer tab, scrollbar cell.
    Chrome,
    /// The composer's caret rows.
    Editor,
    /// An extension modal or side-panel cell.
    Extension,
    /// A transcript toggle, jump indicator, or popup offer.
    Toggle,
    /// An OSC 8 hyperlink.
    Link,
    /// Empty content: the renderer's text selection.
    Selection,
}

/// What a pointer cell resolves to, in precedence order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum PointerTarget {
    /// Drag capture owns the gesture.
    DragCapture,
    /// A modal/picker/overlay consumes the pointer (chrome tier).
    Overlay,
    /// A tab-bar cell.
    Tab(TabHit),
    /// The drawer tab.
    Drawer,
    /// The scrollbar's up stepper.
    ScrollbarUp,
    /// The scrollbar's down stepper.
    ScrollbarDown,
    /// The scrollbar track (drag only; clicks ignore it).
    ScrollbarTrack,
    /// The composer caret rows.
    Editor,
    /// An extension modal or panel cell.
    Extension,
    /// A popup suggestion row (the item index in the popup window).
    Suggestion(usize),
    /// A transcript toggle row.
    Toggle(EntryHit),
    /// The jump-to-latest indicator.
    JumpBottom,
    /// An OSC 8 link.
    Link(String),
    /// Nothing above: renderer selection.
    Selection,
}

impl PointerTarget {
    /// The rung this target belongs to.
    #[allow(dead_code)]
    #[must_use]
    pub(crate) fn route(&self) -> PointerRoute {
        match self {
            PointerTarget::DragCapture => PointerRoute::DragCapture,
            PointerTarget::Overlay
            | PointerTarget::Tab(_)
            | PointerTarget::Drawer
            | PointerTarget::ScrollbarUp
            | PointerTarget::ScrollbarDown
            | PointerTarget::ScrollbarTrack => PointerRoute::Chrome,
            PointerTarget::Editor => PointerRoute::Editor,
            PointerTarget::Extension => PointerRoute::Extension,
            PointerTarget::Suggestion(_) | PointerTarget::Toggle(_) | PointerTarget::JumpBottom => {
                PointerRoute::Toggle
            }
            PointerTarget::Link(_) => PointerRoute::Link,
            PointerTarget::Selection => PointerRoute::Selection,
        }
    }
}

/// One OSC 8 link span on a painted row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct LinkHit {
    /// Screen row.
    pub row: u16,
    /// First visible column, inclusive.
    pub start: u16,
    /// One past the last visible column.
    pub end: u16,
    /// The link URL.
    pub url: String,
}

/// A popup suggestion row span.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct PopupHit {
    /// First screen row of the popup.
    pub top: u16,
    /// Number of suggestion rows (the hint row is not clickable).
    pub rows: u16,
    /// The first item index painted in the popup window.
    pub start: usize,
}

/// The painted extension modal's hit geometry.
#[derive(Debug, Clone)]
pub(crate) struct ModalHitBox {
    /// The painted box.
    pub rect: Rect,
    /// For each content row (inside the top/bottom rules), the original body
    /// line index before wrapping.
    pub row_lines: Vec<usize>,
    /// Button rectangles in original body-line coordinates.
    pub hits: Vec<ButtonHit>,
}

impl ModalHitBox {
    /// Build the modal hit box from the same body, hits, and layout options
    /// the painter uses (gh #373 gap 3: wrap first, then size).
    pub(crate) fn from_body(
        body: &[String],
        hits: Vec<ButtonHit>,
        width: u16,
        height: u16,
    ) -> Self {
        use lca_tui::engine::core::{OverlayOptions, SizeValue, resolve_overlay_layout};
        let options = OverlayOptions {
            width: Some(SizeValue::Percent(80)),
            min_width: Some(24),
            max_height: Some(SizeValue::Abs(height)),
            margin: 2,
            ..Default::default()
        };
        let rect_for = |body_len: usize| {
            resolve_overlay_layout(&options, width, height, body_len.saturating_add(2) as u16)
        };
        let inner = (rect_for(1).width as usize).saturating_sub(4).max(1);
        let mut row_lines = Vec::new();
        for (index, line) in body.iter().enumerate() {
            let wrapped = lca_tui::engine::text::wrap_text_with_ansi(line, inner)
                .len()
                .max(1);
            for _ in 0..wrapped {
                row_lines.push(index);
            }
        }
        let budget = (rect_for(usize::MAX).height as usize).saturating_sub(2);
        row_lines.truncate(budget);
        let rect = rect_for(row_lines.len());
        ModalHitBox {
            rect,
            row_lines,
            hits,
        }
    }
}

/// One painted extension panel's hit geometry.
#[derive(Debug, Clone)]
pub(crate) struct PanelHitBox {
    /// First column the panel paints.
    pub origin_col: u16,
    /// Panel width.
    pub width: u16,
    /// Number of painted content lines.
    pub rows: u16,
    /// Button rectangles in panel line coordinates.
    pub hits: Vec<ButtonHit>,
}

/// Everything a click may hit, recorded from the last painted frame.
#[derive(Debug, Clone, Default)]
pub(crate) struct PointerFrame {
    /// The size the frame was painted at.
    pub size: (u16, u16),
    /// Rows above the transcript (the tab bar).
    pub tab_rows: u16,
    /// Tab-bar cells `(row, start, end, hit)`.
    pub tab_hits: Vec<(u16, u16, u16, TabHit)>,
    /// The painted scrollbar geometry, if any.
    pub scrollbar: Option<ScrollbarGeometry>,
    /// The drawer tab cell, if any.
    pub drawer: Option<(u16, u16)>,
    /// The composer caret rows `(top, len)`, if any.
    pub editor: Option<(u16, u16)>,
    /// The transcript hit map's visible toggle rows `(screen_row, hit)`.
    pub toggles: Vec<(u16, EntryHit)>,
    /// The painted jump indicator row, if any.
    pub jump_row: Option<u16>,
    /// The popup suggestion rows, if any.
    pub popup: Option<PopupHit>,
    /// OSC 8 link spans on the painted rows.
    pub links: Vec<LinkHit>,
    /// The extension modal geometry, if painted.
    pub ext_modal: Option<ModalHitBox>,
    /// The extension panel geometry, if painted.
    pub ext_panel: Option<PanelHitBox>,
}

impl PointerFrame {
    /// An empty frame for `(width, height)`.
    pub(crate) fn new(width: u16, height: u16) -> Self {
        Self {
            size: (width, height),
            ..Default::default()
        }
    }

    /// The tab-bar cell at `(col, row)`, from the recorded geometry.
    pub(crate) fn tab_hit(&self, col: u16, row: u16) -> Option<TabHit> {
        self.tab_hits
            .iter()
            .find_map(|(cell_row, start, end, hit)| {
                (*cell_row == row && col >= *start && col < *end).then_some(*hit)
            })
    }

    /// Whether the cell lands on the scrollbar track/steps.
    fn scrollbar_at(&self, col: u16, row: u16) -> Option<(u16, u16)> {
        let geometry = self.scrollbar?;
        if col != geometry.column {
            return None;
        }
        let local = row.checked_sub(self.tab_rows)?;
        (local < geometry.rows).then_some((local, geometry.rows))
    }

    /// Whether the cell lands on an extension modal or panel region.
    fn extension_at(&self, col: u16, row: u16) -> bool {
        if let Some(modal) = &self.ext_modal {
            let rect = modal.rect;
            if col >= rect.col
                && col < rect.col.saturating_add(rect.width)
                && row >= rect.row
                && row < rect.row.saturating_add(rect.height)
            {
                return true;
            }
        }
        if let Some(panel) = &self.ext_panel
            && col >= panel.origin_col
            && col < panel.origin_col.saturating_add(panel.width)
        {
            return true;
        }
        false
    }

    /// The recorded toggle hit for a screen row.
    fn toggle_at(&self, row: u16) -> Option<EntryHit> {
        self.toggles
            .iter()
            .find_map(|(cell_row, hit)| (*cell_row == row).then_some(*hit))
    }

    /// The recorded link whose span covers `(col, row)`.
    fn link_at(&self, col: u16, row: u16) -> Option<String> {
        self.links
            .iter()
            .find(|link| link.row == row && col >= link.start && col < link.end)
            .map(|link| link.url.clone())
    }

    /// Resolve one cell in the pinned precedence order.
    ///
    /// `drag_capture` is true while a scrollbar or selection gesture owns the
    /// pointer; `overlay` is true when a modal/picker layer owns the pointer.
    #[must_use]
    pub(crate) fn target_at(
        &self,
        col: u16,
        row: u16,
        drag_capture: bool,
        overlay: bool,
    ) -> PointerTarget {
        if drag_capture {
            return PointerTarget::DragCapture;
        }
        if overlay {
            return PointerTarget::Overlay;
        }
        if let Some(hit) = self.tab_hit(col, row) {
            return PointerTarget::Tab(hit);
        }
        if self.drawer == Some((col, row)) {
            return PointerTarget::Drawer;
        }
        if let Some((local, rows)) = self.scrollbar_at(col, row) {
            if local == 0 {
                return PointerTarget::ScrollbarUp;
            }
            if local + 1 >= rows {
                return PointerTarget::ScrollbarDown;
            }
            return PointerTarget::ScrollbarTrack;
        }
        if let Some((top, len)) = self.editor
            && row >= top
            && row < top.saturating_add(len)
        {
            return PointerTarget::Editor;
        }
        if self.extension_at(col, row) {
            return PointerTarget::Extension;
        }
        if let Some(popup) = self.popup
            && row >= popup.top
            && row < popup.top.saturating_add(popup.rows)
        {
            return PointerTarget::Suggestion(popup.start + (row - popup.top) as usize);
        }
        if self.jump_row == Some(row) {
            return PointerTarget::JumpBottom;
        }
        if let Some(hit) = self.toggle_at(row) {
            return PointerTarget::Toggle(hit);
        }
        if let Some(url) = self.link_at(col, row) {
            return PointerTarget::Link(url);
        }
        PointerTarget::Selection
    }
}

impl crate::chat::Chat {
    /// Record one painted frame's pointer geometry (gh #374).
    #[allow(clippy::too_many_arguments)] // the viewport already holds these locals
    pub(crate) fn record_pointer_geometry(
        &self,
        width: u16,
        height: u16,
        lines: &[String],
        geometry: Option<ScrollbarGeometry>,
        tab_rows: u16,
        window: usize,
        from_bottom: usize,
        start: usize,
    ) {
        let mut frame = self.pointer_frame.borrow_mut();
        frame.tab_rows = tab_rows;
        frame.tab_hits = self.recorded_tab_hits(width);
        frame.scrollbar = geometry;
        frame.drawer = self.drawer_rect(width, height);
        frame.editor = self.editor_rect(width, height);
        frame.jump_row = (from_bottom > 0 && window > 0)
            .then(|| tab_rows.saturating_add(window as u16).saturating_sub(1));
        let hit_map = self.transcript.document_hit_map(width);
        for visible_row in 0..window {
            if let Some(doc_row) = start.checked_add(visible_row)
                && let Some(Some(hit)) = hit_map.get(doc_row)
            {
                frame
                    .toggles
                    .push((tab_rows.saturating_add(visible_row as u16), *hit));
            }
        }
        if let Some((top, len)) = self.popup_rect(width, height) {
            let hint = u16::from(self.editor.popup_hint().is_some());
            let rows = len.saturating_sub(hint);
            if rows > 0 {
                let start_index = self
                    .editor
                    .popup_window()
                    .map(|(start, _)| start)
                    .unwrap_or(0);
                frame.popup = Some(PopupHit {
                    top,
                    rows,
                    start: start_index,
                });
            }
        }
        for (row, line) in lines.iter().enumerate().take(height as usize) {
            for (start, end, url) in lca_tui::engine::text::osc8_link_spans(line) {
                frame.links.push(LinkHit {
                    row: row as u16,
                    start,
                    end,
                    url,
                });
            }
        }
    }

    /// The tab-bar cell hit map from the state the frame paints (pure layout,
    /// no render) for the viewport to record.
    pub(crate) fn recorded_tab_hits(&self, width: u16) -> Vec<(u16, u16, u16, TabHit)> {
        if !self.screen_mode {
            return Vec::new();
        }
        if self.tabs.len() < 2 {
            if self.world.options.hooks.new_session.is_none() {
                return Vec::new();
            }
            return vec![(0, 0, 3, TabHit::Add)];
        }
        self.tabs_widget().hit_cells(width)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn chord() -> ScrollbarGeometry {
        ScrollbarGeometry {
            column: 1,
            rows: 4,
            thumb_top: 0,
            thumb_height: 1,
        }
    }

    // Verifies: gh #374 - **the pinned precedence table.** A cell that every
    // recorded region covers resolves in the exact order: drag capture ->
    // chrome -> editor -> extension -> transcript toggle -> OSC 8 link ->
    // selection. Dropping each higher region reveals the next rung.
    #[test]
    fn pointer_routing_prefers_drag_capture_then_chrome_then_editor_then_extension_then_toggle_then_link_then_selection()
     {
        let mut frame = PointerFrame::new(20, 10);
        frame.tab_rows = 0;
        frame.tab_hits = vec![(0, 0, 4, TabHit::Tab(0))];
        frame.drawer = Some((1, 0));
        frame.scrollbar = Some(chord());
        frame.editor = Some((0, 1));
        frame.ext_modal = Some(ModalHitBox {
            rect: Rect {
                row: 0,
                col: 0,
                width: 8,
                height: 4,
                visible: true,
            },
            row_lines: vec![0, 0],
            hits: Vec::new(),
        });
        frame.toggles = vec![(0, EntryHit::Thinking(0))];
        frame.popup = Some(PopupHit {
            top: 0,
            rows: 1,
            start: 0,
        });
        frame.jump_row = Some(0);
        frame.links = vec![LinkHit {
            row: 0,
            start: 0,
            end: 4,
            url: "https://example.test".to_string(),
        }];

        let cell = (1u16, 0u16);
        assert_eq!(
            frame.target_at(cell.0, cell.1, true, false).route(),
            PointerRoute::DragCapture,
            "drag capture outranks everything"
        );
        assert_eq!(
            frame.target_at(cell.0, cell.1, false, true).route(),
            PointerRoute::Chrome,
            "an overlay is chrome tier"
        );
        assert_eq!(
            frame.target_at(cell.0, cell.1, false, false).route(),
            PointerRoute::Chrome,
            "chrome outranks editor"
        );

        frame.tab_hits.clear();
        frame.drawer = None;
        frame.scrollbar = None;
        assert_eq!(
            frame.target_at(cell.0, cell.1, false, false).route(),
            PointerRoute::Editor,
            "editor caret rows outrank extension cells"
        );

        frame.editor = None;
        assert_eq!(
            frame.target_at(cell.0, cell.1, false, false).route(),
            PointerRoute::Extension,
            "extension cells outrank transcript toggles"
        );

        frame.ext_modal = None;
        frame.ext_panel = None;
        assert_eq!(
            frame.target_at(cell.0, cell.1, false, false).route(),
            PointerRoute::Toggle,
            "transcript toggles outrank links"
        );

        frame.toggles.clear();
        frame.popup = None;
        frame.jump_row = None;
        assert_eq!(
            frame.target_at(cell.0, cell.1, false, false).route(),
            PointerRoute::Link,
            "OSC 8 links outrank selection"
        );

        frame.links.clear();
        assert_eq!(
            frame.target_at(cell.0, cell.1, false, false).route(),
            PointerRoute::Selection,
            "empty content falls to the renderer selection"
        );
    }
}
