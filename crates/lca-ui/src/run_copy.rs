//! Copy-feedback plumbing for the interface loop (gh #374 gap 4): the
//! renderer flash pill in fullscreen, toasts in the scrollback renderer, and
//! the one OSC 52 write shared by both renderers.

use lca_tui::engine::terminal::Terminal;

use crate::chat::Chat;
use crate::copy_ladder::CopyReport;
use crate::run::Screen;

impl Screen {
    /// Write one OSC 52 copy to the terminal (the one engine owner of the
    /// base64 encoding). Available in both renderers: `/copy` emits OSC 52 to
    /// stdout beside the native write so SSH/tmux sessions fill the local
    /// clipboard (gh #374).
    pub(crate) fn copy_osc52(&self, term: &mut dyn Terminal, text: &str) {
        lca_tui::engine::alt_screen::write_osc52(term, text);
    }

    /// Queue a transient fullscreen flash pill; the main screen has no
    /// renderer-owned pill, so callers toast there instead.
    pub(crate) fn flash(&mut self, text: impl Into<String>, duration_ms: u64) {
        if let Screen::Alt(r) = self {
            r.flash(text, duration_ms);
        }
    }

    /// Drop expired fullscreen flashes; returns whether any disappeared.
    pub(crate) fn tick_flashes(&mut self, now: std::time::Instant) -> bool {
        match self {
            Screen::Alt(r) => r.tick_flashes(now),
            Screen::Main(_) => false,
        }
    }
}

/// Show one copy outcome: a renderer-owned flash pill in fullscreen, and a
/// toast in the scrollback renderer where there is no pill (gh #374 gap 4).
pub(crate) fn show_copy_report(
    chat: &mut Chat,
    screen: &mut Screen,
    report: &CopyReport,
    notice: String,
) {
    if screen.is_fullscreen() {
        screen.flash(notice, report.duration_ms());
    } else if report.is_error() {
        chat.toast_error(notice);
    } else {
        chat.toast_success(notice);
    }
}
