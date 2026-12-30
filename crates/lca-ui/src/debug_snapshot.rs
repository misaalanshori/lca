//! The global debug chord's live-state snapshot (gh #372).
//!
//! `tui.onDebug` (Shift+Ctrl+D by default) is checked before any focused
//! component sees the key, so it works from the editor, an overlay or a picker.
//! It writes one JSON file naming the focus owner, every raised overlay and
//! live donor, and the viewport/cursor metrics the active renderer recorded.
//! Nothing secret is included: only kinds, counts and coordinates.

use std::path::PathBuf;

use serde_json::{Value, json};

use super::chat::Chat;
use super::overlays::{FocusTarget, OVERLAYS, OverlayKind};
use super::run::Screen;
use lca_tui::engine::alt_screen::AltScreenMetrics;
use lca_tui::engine::main_screen::MainScreenMetrics;

/// One frame's renderer metrics, captured by the loop for the debug chord
/// (gh #372).
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct FrameMetrics {
    /// Whether the alt-screen renderer was active.
    pub(crate) fullscreen: bool,
    /// Terminal width of the frame.
    pub(crate) width: u16,
    /// Terminal height of the frame.
    pub(crate) height: u16,
    /// Current scroll offset from the live bottom.
    pub(crate) scroll: u16,
    /// Main-screen bookkeeping, when the main renderer is active.
    pub(crate) main: Option<MainScreenMetrics>,
    /// Alt-screen bookkeeping, when the alt renderer is active.
    pub(crate) alt: Option<AltScreenMetrics>,
}

impl crate::run::Screen {
    /// Capture the active renderer's metrics for the debug snapshot (gh #372).
    pub(crate) fn debug_metrics(&self) -> FrameMetrics {
        match self {
            Screen::Main(renderer) => {
                let metrics = renderer.metrics();
                FrameMetrics {
                    fullscreen: false,
                    width: metrics.width,
                    height: metrics.height,
                    scroll: 0,
                    main: Some(metrics),
                    alt: None,
                }
            }
            Screen::Alt(renderer) => {
                let metrics = renderer.metrics();
                FrameMetrics {
                    fullscreen: true,
                    width: metrics.width,
                    height: metrics.height,
                    scroll: metrics.scroll,
                    main: None,
                    alt: Some(metrics),
                }
            }
        }
    }
}

impl Chat {
    /// The file the global debug chord writes (gh #372):
    /// `~/.lca/logs/tui-state.json`, unless overridden with
    /// [`Self::set_debug_snapshot_path`].
    #[must_use]
    pub fn debug_snapshot_path(&self) -> PathBuf {
        self.debug_snapshot_path
            .clone()
            .unwrap_or_else(default_snapshot_path)
    }

    /// Override the debug chord's snapshot file (gh #372). `None` restores the
    /// default under the user's `~/.lca/logs`.
    pub fn set_debug_snapshot_path(&mut self, path: Option<PathBuf>) {
        self.debug_snapshot_path = path;
    }

    /// Remember the active renderer's metrics for the next debug snapshot.
    pub(crate) fn note_debug_frame(&self, frame: FrameMetrics) {
        self.debug_frame.set(Some(frame));
    }

    /// Handle the global debug chord before any focused component sees the key
    /// (gh #372). Returns whether the key was consumed.
    pub(crate) fn handle_debug_chord(&mut self, data: &str, frame: Option<FrameMetrics>) -> bool {
        if !self.keybindings.matches(data, "tui.onDebug") {
            return false;
        }
        if let Some(frame) = frame {
            self.debug_frame.set(Some(frame));
        }
        let path = self.debug_snapshot_path();
        let snapshot = self.debug_snapshot_value();
        if let Err(reason) = write_snapshot(&path, &snapshot) {
            self.toast_error(format!("could not write debug snapshot: {reason}"));
        }
        true
    }

    /// Build the snapshot document (gh #372): focus, raised overlays and live
    /// donors, then viewport/cursor metrics from the last painted frame.
    fn debug_snapshot_value(&self) -> Value {
        let frame = self.debug_frame.get();
        let (fullscreen, width, height, scroll) = match frame {
            Some(frame) => (frame.fullscreen, frame.width, frame.height, frame.scroll),
            None => (
                self.screen_mode,
                self.world.size.0,
                self.world.size.1,
                self.last_scroll,
            ),
        };
        let focused = self.world.overlays.focused();
        let editable = self.editor.text();
        let overlays: Vec<Value> = OVERLAYS
            .iter()
            .copied()
            .filter(|kind| crate::overlays::raises(self, *kind))
            .map(|kind| {
                json!({
                    "kind": format!("{kind:?}"),
                    "layer": format!("{:?}", kind.layer()),
                    "focused": focus_matches(focused, kind),
                    "top": self.world.overlays.top_kind() == Some(kind),
                })
            })
            .collect();
        let donors = json!({
            "regions": self.world.options.render_regions.is_some(),
            "tool_cards": self.world.options.tool_cards.is_some(),
            "editor_component": self.world.options.editor_component.is_some(),
            "ui_events": self.world.options.ui_events.is_some(),
            "fleet": self.world.options.fleet.is_some(),
            "panel_open": self.world.panel_open,
            "panel_shown": self.panel_shown(width, height),
            "search_open": self.search.is_some(),
            "tabs": self.tabs.len(),
            "active_tab": self.active_tab,
            "pending_messages": self.pending.len() + self.compaction_queued.len(),
            "toasts": self.toasts.len(),
        });
        let main = frame.and_then(|frame| frame.main);
        let alt = frame.and_then(|frame| frame.alt);
        let viewport = json!({
            "mode": if fullscreen { "fullscreen" } else { "scrollback" },
            "width": width,
            "height": height,
            "scroll": scroll,
            "document_lines": self.document.borrow().len(),
            "transcript_entries": self.transcript.entries().len(),
            "main_lines": main.map(|metrics| metrics.lines),
            "alt_lines": alt.map(|metrics| metrics.lines),
            "max_lines_rendered": main.map(|metrics| metrics.max_lines_rendered),
            "previous_viewport_top": main.map(|metrics| metrics.previous_viewport_top),
        });
        let mut cursor = json!({
            "keyboard_owner": format!("{:?}", self.keyboard_owner()),
            "editor_lines": editable.split('\n').count(),
            "editor_chars": editable.chars().count(),
        });
        if let Some(metrics) = main {
            cursor["cursor_row"] = json!(metrics.cursor_row);
            cursor["hardware_cursor_row"] = json!(metrics.hardware_cursor_row);
        }
        if let Some(metrics) = alt {
            cursor["cursor_row"] = json!(metrics.last_cursor.map(|(row, _)| row));
            cursor["cursor_col"] = json!(metrics.last_cursor.map(|(_, col)| col));
            cursor["selection_active"] = json!(metrics.selection_active);
        }
        json!({
            "ts_ms": now_ms(),
            "screen": {
                "fullscreen": fullscreen,
                "width": width,
                "height": height,
                "scroll": scroll,
            },
            "focus": {
                "top_layer": self.top_layer().map(|layer| format!("{layer:?}")),
                "keyboard_owner": format!("{:?}", self.keyboard_owner()),
                "surface": format!("{focused:?}"),
                "explicit": self.world.overlays.explicit_focus().map(|target| format!("{target:?}")),
            },
            "overlays": overlays,
            "donors": donors,
            "viewport": viewport,
            "cursor": cursor,
        })
    }
}

fn focus_matches(target: FocusTarget, kind: OverlayKind) -> bool {
    match target {
        FocusTarget::Surface(owner) => owner == kind,
        FocusTarget::Field(field) => field.owner_kind() == kind,
        FocusTarget::Composer => false,
    }
}

fn default_snapshot_path() -> PathBuf {
    match crate::footer::home_dir() {
        Some(home) => PathBuf::from(home)
            .join(".lca")
            .join("logs")
            .join("tui-state.json"),
        None => lca_protocol::temp_root().join("lca-tui-state.json"),
    }
}

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .ok()
        .and_then(|elapsed| u64::try_from(elapsed.as_millis()).ok())
        .unwrap_or(0)
}

fn write_snapshot(path: &std::path::Path, snapshot: &Value) -> Result<(), String> {
    let body = serde_json::to_string_pretty(snapshot).map_err(|err| err.to_string())?;
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|err| format!("cannot create {}: {err}", parent.display()))?;
    }
    std::fs::write(path, format!("{body}\n"))
        .map_err(|err| format!("cannot write {}: {err}", path.display()))
}
