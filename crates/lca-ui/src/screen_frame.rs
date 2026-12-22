//! Gh #168: the two pure helpers the interface loop uses to feed the host's
//! screen/keys seam, kept apart so the crop/pad rule and the injected-key
//! ordering have one testable home.

use lca_tui::engine::core::CURSOR_MARKER;

use crate::state::{KeyInjector, ScreenFrame};

/// Capture the visible frame from the rows `Chat::viewport` composed.
///
/// Both renderers are normalized to one screen: the bottom `height` rows (the
/// main-screen path returns the whole document, while fullscreen already
/// passes a window), padded with blanks when the document is shorter. The
/// engine's zero-width cursor marker is stripped because the renderer strips
/// it before painting; painted SGR stays intact.
#[must_use]
pub(crate) fn capture_frame(width: u16, height: u16, viewport: &[String]) -> ScreenFrame {
    let want = usize::from(height);
    let start = viewport.len().saturating_sub(want);
    let mut lines: Vec<String> = viewport[start..]
        .iter()
        .map(|line| line.replace(CURSOR_MARKER, ""))
        .collect();
    lines.resize(want, String::new());
    lines.truncate(want);
    ScreenFrame {
        cols: width,
        rows: height,
        lines,
    }
}

/// Append any keys the host bridge queued to the events this iteration will
/// handle. Injected keys go after the already-drained terminal input and in
/// their own queue order; every one is handled by the same input ladder.
pub(crate) fn append_injected(input: &mut Vec<String>, injector: Option<&KeyInjector>) {
    if let Some(injector) = injector {
        input.extend(injector());
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

    use super::*;
    use std::sync::Arc;

    #[test]
    fn capture_frame_keeps_the_bottom_screen_sgr_pads_and_strips_the_marker() {
        let rows = vec![
            "old scrollback".to_string(),
            "\u{1b}[31mred\u{1b}[39m".to_string(),
            format!("ab{CURSOR_MARKER}cd"),
        ];
        let frame = capture_frame(80, 3, &rows);
        assert_eq!((frame.cols, frame.rows), (80, 3));
        assert_eq!(frame.lines.len(), 3);
        assert_eq!(frame.lines[1], "\u{1b}[31mred\u{1b}[39m");
        assert_eq!(frame.lines[2], "abcd");

        let short = capture_frame(80, 4, &rows[2..]);
        assert_eq!(short.lines.len(), 4);
        assert_eq!(short.lines[0], "abcd");
        assert_eq!(short.lines[1], "");
        assert_eq!(short.lines[3], "");
    }

    #[test]
    fn injected_keys_append_after_terminal_input_in_queue_order() {
        let queued = std::sync::Arc::new(std::sync::Mutex::new(vec![
            "\x1b[A".to_string(),
            "x".to_string(),
        ]));
        let hook: KeyInjector = {
            let queued = queued.clone();
            Arc::new(move || std::mem::take(&mut *queued.lock().unwrap()))
        };
        let mut input = vec!["terminal".to_string()];
        append_injected(&mut input, Some(&hook));
        assert_eq!(input, vec!["terminal", "\x1b[A", "x"]);
    }
}
