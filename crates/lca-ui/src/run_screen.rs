//! The runtime renderer switch (FR-UI-21, gh #374 gap 7): state preserved
//! across `/fullscreen` and the scroll-position mapping between the two
//! renderers.

use lca_tui::engine::alt_screen::AltScreenRenderer;
use lca_tui::engine::main_screen::MainScreenRenderer;
use lca_tui::engine::terminal::Terminal;

use crate::chat::Chat;
use crate::run::Screen;

pub(crate) fn switch_screen(
    screen: &mut Screen,
    fullscreen: bool,
    term: &mut dyn Terminal,
    chat: &mut Chat,
) {
    let was_fullscreen = screen.is_fullscreen();
    if was_fullscreen == fullscreen {
        return;
    }
    // Gh #638 §2: a gesture cannot survive the screen it was measured on. The grab
    // offset is a row against the renderer that was on screen, and the other
    // renderer has a different scrollbar, scroll offset and (main screen) no
    // app-owned selection at all, so the honest state is "the drag ended". The
    // renderers are replaced wholesale below, which is the repaint half: a fresh
    // renderer has no bookkeeping to move the cursor against.
    chat.abandon_pointer_gesture();
    let (width, height) = chat.world.size;
    // The alt-screen window is measured in the alt layout even though
    // `chat.screen_mode` already names the new mode by the time the loop calls
    // this (the `/fullscreen` command flips it before the next iteration).
    let saved_mode = chat.screen_mode;
    chat.screen_mode = true;
    let (content, window) = chat.scroll_extent(width, height);
    chat.screen_mode = saved_mode;
    let old_scroll = screen.scroll();
    let had_selection = matches!(screen, Screen::Alt(r) if r.selection.is_active());
    let main_anchor = match screen {
        Screen::Main(main) => Some((
            main.anchor_top(),
            main.anchor_follows_bottom(),
            main.anchor_offset_from_bottom(),
        )),
        Screen::Alt(_) => None,
    };
    match (was_fullscreen, fullscreen) {
        (true, false) => {
            // Gh #374: the alt viewport's top document row becomes the main-screen
            // anchor. At scroll 0 the anchor still records the live-bottom row but
            // follows it, so a later return pins to the new bottom.
            let max_top = content.saturating_sub(window);
            let top = max_top.saturating_sub(old_scroll as usize);
            screen.leave(term, true);
            let mut main = MainScreenRenderer::new();
            main.set_viewport_anchor(top, old_scroll == 0, old_scroll);
            *screen = Screen::Main(main);
            chat.last_scroll = 0;
        }
        (false, true) => {
            // Gh #374: main -> alt pins to the live bottom unless the main screen
            // was handed an anchor that was scrolled up, in which case the offset
            // from the bottom is preserved.
            let mapped = match main_anchor {
                Some((Some(_), false, offset)) => {
                    let max = content.saturating_sub(window).min(u16::MAX as usize) as u16;
                    offset.min(max)
                }
                _ => 0,
            };
            let mut alt = AltScreenRenderer::new();
            alt.scroll = mapped;
            alt.enter(term);
            *screen = Screen::Alt(alt);
            chat.last_scroll = mapped;
        }
        _ => {}
    }
    if had_selection {
        chat.say("selection cleared (screen mode changed)".to_string());
    }
}

/// The fullscreen-exit notice (gh #82): the resume hint names the
/// live session; anything else (or no id, or a volatile `--no-session` run,
/// gh #675) stays quiet. Pure for the row that pins it.
pub(crate) fn exit_hint(
    tuning: &crate::state::DisplayTuning,
    session_id: &str,
    volatile: bool,
) -> Option<String> {
    if volatile {
        return None;
    }
    if tuning.fullscreen_exit_output.as_str() == "resume-hint" && !session_id.is_empty() {
        Some(format!(
            "session continues in scrollback - resume with: {}",
            crate::resume_command::resume_command(session_id, None)
        ))
    } else {
        None
    }
}
