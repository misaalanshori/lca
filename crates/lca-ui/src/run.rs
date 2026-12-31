//! The interactive loop on the engine: raw input flows through the engine's
//! parser into the chat's pi pipeline; the chat composes line strings and
//! the active renderer diffs them. The interactive path never goes through
//! a second input crate (ADR-0037).
//!
//! Two renderers coexist (FR-UI-21): the fullscreen (alt-screen) renderer
//! owns selection and is the default, and the main-screen renderer leaves
//! the terminal's own scrollback and selection in charge. `/fullscreen`
//! swaps them at runtime.

use std::sync::Arc;

use lca_tui::engine::alt_screen::AltScreenRenderer;
use lca_tui::engine::handoff::HandoffKind;
use lca_tui::engine::keybindings::KeybindingsManager;
use lca_tui::engine::main_screen::MainScreenRenderer;
use lca_tui::engine::terminal::Terminal;

use crate::chat::Chat;

use crate::chat_hub::ExtensionHub;
use crate::chat_mouse::PickerHit;
use crate::chat_poll::{poll_login, poll_pending_models, tick_permission};
use crate::run_mouse::handle_mouse_event;
use crate::run_terminal::restart_reader;
use crate::state::{Action, TurnRunner, UiOptions};

/// The active screen renderer.
pub(crate) enum Screen {
    /// Fullscreen with app-owned selection.
    Alt(AltScreenRenderer),
    /// The terminal's own scrollback and selection.
    Main(MainScreenRenderer),
}

use crate::copy_ladder::{CopyReport, copy_through_both_paths, copy_through_ladder};
use crate::run_copy::show_copy_report;

impl Screen {
    pub(crate) fn is_fullscreen(&self) -> bool {
        matches!(self, Screen::Alt(_))
    }

    pub(crate) fn enter(&mut self, term: &mut dyn Terminal) {
        if let Screen::Alt(r) = self {
            r.enter(term);
        }
    }

    /// The teardown contract. `preserve = false` is an exit: both
    /// renderers park the cursor on a fresh line below what they rendered
    /// so the returning shell prompt cannot overwrite it (gh #33).
    /// `preserve = true` is a mid-run handoff - the external editor and the
    /// fullscreen switch - and leaves the terminal exactly as it was.
    pub(crate) fn leave(&mut self, term: &mut dyn Terminal, preserve: bool) {
        match self {
            Screen::Alt(r) => r.leave(term, preserve),
            Screen::Main(r) if !preserve => r.finish(term),
            Screen::Main(_) => {}
        }
    }

    pub(crate) fn scroll(&self) -> u16 {
        match self {
            Screen::Alt(r) => r.scroll,
            Screen::Main(_) => 0,
        }
    }

    /// Paint the frame. `document` is the whole session as rows - the alt screen
    /// keeps it for the exit handoff (gh #374 gap 1); the main screen ignores it,
    /// because its append contract already wrote every row as it went.
    fn render(
        &mut self,
        term: &mut dyn Terminal,
        lines: Vec<String>,
        document: Vec<String>,
        width: u16,
        height: u16,
    ) -> Option<(u16, u16)> {
        match self {
            Screen::Alt(r) => {
                r.set_document(document);
                r.render_lines(term, lines, width, height)
            }
            Screen::Main(r) => r.render(term, lines, width, height),
        }
    }

    fn handle_mouse(&mut self, data: &str) -> bool {
        match self {
            Screen::Alt(r) => {
                r.set_right_click_paste_allowed(
                    lca_tui::engine::alt_screen::right_click_paste_allowed(
                        cfg!(windows),
                        std::env::var("TERM_PROGRAM").ok().as_deref(),
                    ),
                );
                r.handle_input(data)
            }
            Screen::Main(_) => false,
        }
    }

    /// Take a right-button paste request (gh #374 gap 4).
    pub(crate) fn take_right_click_paste(&mut self) -> bool {
        match self {
            Screen::Alt(r) => r.take_right_click_paste(),
            Screen::Main(_) => false,
        }
    }

    /// Whether the pointer hovers the fullscreen scrollbar (gh #164).
    ///
    /// The reader half of [`AltScreenRenderer::set_scrollbar_hover`], so a row can
    /// assert that a gesture really reached the renderer rather than being
    /// swallowed: `FOCUS_OUT` drops the hover, and nothing else on the input path
    /// writes it without a motion event.
    #[cfg(test)]
    pub(crate) fn scrollbar_hovered(&self) -> bool {
        matches!(self, Screen::Alt(r) if r.scrollbar_hovered())
    }

    /// Whether a selection gesture still holds the pointer (gh #374).
    pub(crate) fn selection_dragging(&self) -> bool {
        matches!(self, Screen::Alt(r) if r.selection_dragging())
    }

    /// Whether a scrollbar drag holds the pointer (gh #374).
    pub(crate) fn scrollbar_dragging(&self) -> bool {
        matches!(self, Screen::Alt(r) if r.scrollbar_dragging())
    }

    pub(crate) fn copy_on_select(&self) -> bool {
        matches!(self, Screen::Alt(r) if r.copy_on_select)
    }

    pub(crate) fn selected_text(&self) -> String {
        match self {
            Screen::Alt(r) => r.selected_text(),
            Screen::Main(_) => String::new(),
        }
    }

    fn take_clicked_link(&mut self) -> Option<String> {
        match self {
            Screen::Alt(r) => r.take_clicked_link(),
            Screen::Main(_) => None,
        }
    }

    /// The cell a completed single click landed on, if any (gh #11).
    /// Alt-screen only: the main screen never captures the mouse.
    fn take_clicked_cell(&mut self) -> Option<(u16, u16)> {
        match self {
            Screen::Alt(r) => r.take_clicked_cell(),
            Screen::Main(_) => None,
        }
    }

    pub(crate) fn set_scrollbar(&mut self, scrollbar: Option<(u16, u16)>) {
        if let Screen::Alt(r) = self {
            r.set_scrollbar(scrollbar);
        }
    }

    pub(crate) fn set_scroll(&mut self, scroll: u16) {
        if let Screen::Alt(r) = self {
            r.scroll = scroll;
        }
    }

    /// Mirror the scrollbar hover flag into the renderer (gh #164).
    pub(crate) fn set_scrollbar_hover(&mut self, hover: bool) {
        if let Screen::Alt(r) = self {
            r.set_scrollbar_hover(hover);
        }
    }

    /// Begin a scrollbar drag: the renderer drops selection so the
    /// gesture scrolls instead (gh #164).
    pub(crate) fn begin_scrollbar_drag(&mut self) {
        if let Screen::Alt(r) = self {
            r.begin_scrollbar_drag();
        }
    }

    /// End a scrollbar drag (gh #164).
    pub(crate) fn end_scrollbar_drag(&mut self) {
        if let Screen::Alt(r) = self {
            r.end_scrollbar_drag();
        }
    }

    /// Drop any selection (gh #167).
    pub(crate) fn clear_selection(&mut self) {
        if let Screen::Alt(r) = self {
            r.clear_selection();
        }
    }

    pub(crate) fn tick_auto_scroll(&mut self) -> bool {
        match self {
            Screen::Alt(r) => r.tick_auto_scroll(),
            Screen::Main(_) => false,
        }
    }
}

pub(crate) use crate::run_screen::switch_screen;

/// What one input event decided about the loop.
enum InputResult {
    /// Keep running.
    Continue,
    /// Keep running without requesting a frame: a pointer motion that changed
    /// no visual state (gh #374).
    Quiet,
    /// Leave the interface.
    Exit,
}

/// The notice for an OSC-8 link click (S7): "opened", or "cannot open
/// (reason)" when the opener reported one, else the bare fallback.
fn link_notice(url: &str, outcome: Option<Result<(), String>>) -> String {
    match outcome {
        Some(Ok(())) => format!("opened {url}"),
        Some(Err(reason)) => format!("cannot open {url}: {reason}"),
        None => format!("cannot open {url}"),
    }
}

/// Handle one raw input event (R16): capability replies, mouse, and keys.
///
/// The pointer half lives in [`run_mouse`] (split out for the 1,200-line
/// ceiling); this function is the keyboard half plus the dispatch into it.
#[allow(clippy::too_many_arguments)]
fn handle_input(
    data: &str,
    chat: &mut Chat,
    screen: &mut Screen,
    terminal: &mut dyn Terminal,
    input_tx: &std::sync::mpsc::Sender<String>,
    resize_tx: &std::sync::mpsc::Sender<()>,
    // Gh #400: when startup adopted the terminal, the loop reads the early
    // receiver, not the channel `input_tx` feeds. The `$EDITOR` path stops and
    // restarts the terminal, so it has to re-point at whichever stream the loop
    // is actually draining or the session goes deaf after the editor exits.
    early_receiver: Option<&crate::run_early_input::EarlyStream>,
    cancel_flag: &Option<lca_tools::CancelFlag>,
    aborted: &mut bool,
) -> InputResult {
    // Gh #372: the global debug chord fires before every other handler and any
    // focused component, with the active renderer's live metrics.
    if chat.handle_debug_chord(data, Some(screen.debug_metrics())) {
        return InputResult::Continue;
    }
    // Terminal capability replies (R10 + gh #379 gap 1): the OSC 11 background,
    // the DSR colour-scheme report, and the `DA1` sentinel that closes the query.
    // `theme_query::handle_reply` owns the dispatch and the lifecycle, so the
    // apply path and the composer guard share one recogniser.
    if crate::theme_query::handle_reply(chat, data) {
        return InputResult::Continue;
    }
    // Focus reports (gh #374 gap 2): the alt screen consumes them so a finished
    // selection survives `Alt+Tab` while an interrupted gesture does not.
    //
    // This has to sit **outside** the SGR gate below, and that gate is exactly
    // why the bug was invisible: `screen.handle_mouse` is only called for input
    // starting with `\x1b[<`, and `\x1b[O` does not, so the renderer's focus arm
    // was unreachable. The guard alone would have been dead code (#377/#379's
    // failure mode), so the dispatch and the `?1004h` request both land here.
    //
    // The host also own half the gesture state: `Chat::scroll_drag` is the
    // scrollbar grab offset, which no renderer reset can reach.
    if data == lca_tui::engine::alt_screen::FOCUS_OUT
        || data == lca_tui::engine::alt_screen::FOCUS_IN
    {
        screen.handle_mouse(data);
        if data == lca_tui::engine::alt_screen::FOCUS_OUT {
            // Gh #638 §2: one place drops the pointer gesture, shared with a
            // handoff - both are "the release event is not coming".
            chat.abandon_pointer_gesture();
        }
        return InputResult::Continue;
    }
    // Mouse (selection, wheel) is the renderer's - except wheel motion
    // over the autocomplete popup, which scrolls the offers (gh #175,
    // pi's select-list wheel path), and motion and clicks over
    // extension regions, which the host maps first (gh #172).
    if data.starts_with("\x1b[<") {
        // Gh #164: the keystone normalizes first. Press/motion/release
        // route through the dispatch below; the wheel keeps its existing
        // path (shift-jump, extension regions, the popup, transcript).
        let parsed = lca_tui::engine::alt_screen::parse_sgr_mouse(data);
        // Gh #374: a hover motion that changes no visual state must not cost
        // a frame. Snapshot the hover-only visual fields before dispatch.
        let hover_motion = parsed.is_some_and(|mouse| {
            mouse.bits & 32 != 0 && mouse.bits & 3 == 3 && mouse.bits & 64 == 0
        });
        let before_hover = hover_motion.then(|| {
            (
                chat.scrollbar_hover,
                chat.drawer_hover,
                chat.tooltip.clone(),
            )
        });
        if let Some(sgr) = parsed {
            let event =
                lca_tui::engine::core::MouseEvent::from_sgr(sgr.bits, sgr.x, sgr.y, sgr.press);
            if handle_mouse_event(event, chat, screen) {
                return InputResult::Continue;
            }
        }
        if let Some(mouse) = lca_tui::engine::alt_screen::parse_sgr_mouse(data)
            && mouse.bits & 64 != 0
        {
            // Gh #210: a wheel moves content under a still pointer, so
            // any tooltip (and its clock) goes.
            chat.dismiss_tooltip();
            // Gh #173: Shift+wheel steps between prompts (the loop pins
            // the target); a plain wheel scrolls, as before.
            if let Some(delta) = crate::run_selection::shift_wheel_jump(&mouse) {
                chat.jump_prompt(delta);
                return InputResult::Continue;
            }
            let (width, height) = chat.world.size;
            let delta = if mouse.bits & 3 == 0 { -1 } else { 1 };
            let (col, row) = (mouse.x.saturating_sub(1), mouse.y.saturating_sub(1));
            // A wheel over an extension region scrolls it (gh #172):
            // scroll containers glide, dialog selects move, and the
            // gesture never reaches the transcript behind a modal.
            if chat.wheel_extension(col, row, width, height, delta) {
                return InputResult::Continue;
            }
            // Gh #167: a wheel inside the picker box walks the
            // selection (pi's select-list wheel path), never the
            // transcript behind it. One shared seam with the
            // keyboard paging (gh #226).
            if let Some(hit) = chat.picker_hit(col, row, width, height)
                && !matches!(hit, PickerHit::Backdrop)
            {
                chat.wheel_picker(delta.clamp(-1, 1) as i8);
                return InputResult::Continue;
            }
            let row = mouse.y.saturating_sub(1);
            if let Some((top, len)) = chat.popup_rect(width, height)
                && row >= top
                && row < top.saturating_add(len)
            {
                chat.editor.move_suggestion(delta);
                return InputResult::Continue;
            }
        }
        screen.handle_mouse(data);
        // Gh #374 gap 4: a right-button press on a Windows-shaped terminal is a
        // paste, read through the one clipboard path (#406) and reported honestly
        // when it finds nothing to paste.
        if screen.take_right_click_paste() {
            input_helpers::paste_from_clipboard(chat);
            return InputResult::Continue;
        }
        // gh #11: a completed single click hit-tests the transcript
        // before selection claims it. A toggled run drops the row's link
        // with it (the click chose the run, not the link); anything
        // else falls through to the link and copy paths below.
        // Extension cells map first (gh #172): a mapped click never
        // reaches the transcript, and a swallowed one eats the link
        // behind the chrome with it.
        if let Some((col, row)) = screen.take_clicked_cell() {
            input_helpers::dispatch_click_target(chat, screen, terminal, data, col, row);
            return InputResult::Continue;
        }
        input_helpers::finish_mouse_event(chat, screen, terminal, data);
        if let Some((scrollbar, drawer, tooltip)) = before_hover
            && (scrollbar, drawer, tooltip)
                == (
                    chat.scrollbar_hover,
                    chat.drawer_hover,
                    chat.tooltip.clone(),
                )
        {
            return InputResult::Quiet;
        }
        return InputResult::Continue;
    }
    // Gh #375: the fullscreen viewport's prompt jumps and search-open key
    // (the table has declared `tui.altScreen.previousPrompt`/`nextPrompt`/
    // `search`; wire them through the same viewport gate as scrolling).
    if let Some(delta) = chat.viewport_prompt_jump(data) {
        chat.jump_prompt(delta);
        return InputResult::Continue;
    }
    if chat.viewport_search_key(data) {
        chat.open_search();
        return InputResult::Continue;
    }
    // Gh #375: `tui.input.copy` copies an app-owned selection when one is
    // live, without falling through to the editor's Ctrl+C clear.
    if chat.keybindings.matches(data, "tui.input.copy") {
        let selection = screen.selected_text();
        if !selection.trim().is_empty() {
            let report = {
                let mut send = |chunk: &str| screen.copy_osc52(terminal, chunk);
                copy_through_ladder(
                    &selection,
                    chat.world.options.hooks.copy_to_clipboard.as_ref(),
                    matches!(screen, Screen::Alt(_)).then(|| &mut send as &mut dyn FnMut(&str)),
                )
            };
            show_copy_report(chat, screen, &report, report.notice());
            return InputResult::Continue;
        }
    }
    // gh #9 / pi 1.0.0's `app.message.copy` (Ctrl+X): a selection
    // copies itself, else Chat names the target - the sign-in URL on a
    // waiting login screen, the last assistant message otherwise. The
    // key still reaches `handle_key` below, so the Ctrl+X Ctrl+E chord
    // keeps arming on the same press (FR-UI-15).
    if chat.message_copy_key(data) {
        let selection = screen.selected_text();
        // Gh #200: on the OAuth waiting screen the target is the
        // sign-in URL itself, and a verified native copy says so.
        let from_wait = selection.trim().is_empty() && chat.world.overlays.has::<String>();
        // Gh #398 gap 1: the MCP sign-in screen shows the other wrapped
        // authorization URL, and it gets the same in-place confirmation.
        let from_mcp = selection.trim().is_empty()
            && !chat.world.overlays.has::<String>()
            && chat.mcp_sign_in_url().is_some();
        let target = if selection.trim().is_empty() {
            chat.message_copy_text()
        } else {
            Some(selection)
        };
        if let Some(text) = target {
            let report = {
                let mut send = |chunk: &str| screen.copy_osc52(terminal, chunk);
                copy_through_ladder(
                    &text,
                    chat.world.options.hooks.copy_to_clipboard.as_ref(),
                    matches!(screen, Screen::Alt(_)).then(|| &mut send as &mut dyn FnMut(&str)),
                )
            };
            // Gh #398 gap 1: on the waiting screen the confirmation also shows
            // **in place**, where the hint was - a reader who pressed the key
            // should not have to hunt for a toast in the corner. The toast stays
            // for the non-URL targets and for the OSC 52 fallback's honesty.
            if from_wait || from_mcp {
                chat.note_url_copied(report != CopyReport::Failed);
            }
            // Gh #374 gap 4: the dwell follows the report, so a success fades
            // sooner than a caveat or a failure. An unverified copy is not a
            // success - it takes the error window because its caveat has to be
            // read.
            let notice = match report {
                CopyReport::Native if from_wait || from_mcp => {
                    "\u{2713} Copied sign-in URL to clipboard".to_string()
                }
                ref report => report.notice(),
            };
            if from_wait || from_mcp {
                if report.is_error() {
                    chat.toast_error(notice);
                } else {
                    chat.toast_success(notice);
                }
            } else {
                show_copy_report(chat, screen, &report, notice);
            }
        }
    }
    // Gh #35 + gh #375 gap 4: the fullscreen viewport's own scroll keys.
    // `Ctrl+End` returns it to the live bottom and `Ctrl+Home` to the transcript's
    // top; both leave the caret alone, because plain `Home`/`End` now belong to the
    // editor unconditionally (pi's split). Gh #375 gap 5 adds paging. What each
    // target means lives in `scroll_target`, so the arithmetic has one home.
    if let Some(target) = chat.viewport_scroll(data) {
        let (content, window) = chat.scroll_extent(terminal.columns(), terminal.rows());
        screen.set_scroll(crate::chat_keys::scroll_target(
            target,
            screen.scroll(),
            content,
            window,
        ));
        return InputResult::Continue;
    }
    match chat.handle_key(data) {
        Action::Continue => {}
        Action::Submit => {}
        Action::CancelTurn => {
            *aborted = true;
            // Gh #407 §4.4: a cancelled turn **aborts** the questions it was
            // waiting on. The key path already did it (a question that took the
            // cancel chord aborts itself before returning `CancelTurn`), so this
            // is the same `abort` for every other source of the signal - and it is
            // idempotent, because the claim is the `take`. Without it a cancelled
            // turn's prompt stayed on screen with its countdown running, and the
            // expiry could still record an auto-approval for work nobody wanted.
            let _ = crate::overlays::abort(chat);
            if let Some(cancel) = &cancel_flag {
                cancel.cancel();
            }
        }
        Action::ExternalEditor => {
            if let Some(editor) = chat.world.options.hooks.external_editor.clone() {
                // Gh #398 gap 5: an open host dialog's multi-line editor is the
                // target when one owns the screen; otherwise the composer keeps
                // its expanded-text handoff path (gh #381).
                let dialog_editor_open = chat
                    .world
                    .overlays
                    .get::<crate::state::DialogModal>()
                    .is_some_and(|modal| modal.modal_editor.is_some());
                let text = if dialog_editor_open {
                    chat.external_editor_text()
                } else {
                    chat.editor.expanded_text()
                };
                // Gh #636 §3: a handoff pauses the permission countdown - the
                // loop is about to stop, and the clock must not bill the child's
                // time when it comes back.
                chat.pause_permission_countdown();
                // Gh #638 §2: the guard owns the terminal until it is dropped, and
                // its `Drop` is the restore - so a child that exits non-zero, one
                // that fails to spawn, and a panic in its wait all come back to a
                // working terminal. The away shows the cursor, releases the mouse,
                // and the return repaints instead of moving the cursor up.
                let mut handoff = screen.hand_off(terminal, HandoffKind::ExternalEditor);
                chat.abandon_pointer_gesture();
                handoff.terminal().stop();
                let edited = editor(&text);
                // A restarted reader must feed the stream the loop actually
                // reads (gh #121): the early channel when the terminal was
                // adopted, `input_tx` otherwise.
                restart_reader(handoff.terminal(), input_tx, resize_tx, early_receiver);
                drop(handoff);
                chat.note_handoff(HandoffKind::ExternalEditor);
                if let Some(edited) = edited {
                    if dialog_editor_open {
                        chat.apply_external_editor_text(&edited);
                    } else {
                        chat.editor.set_text(&edited);
                    }
                }
            }
        }
        Action::InteractiveShell(command) => {
            // Gh #407 pattern 3: the same handoff `$EDITOR` uses, because it is
            // the same problem - a child that needs the terminal the interface is
            // holding. Stop, run with inherited stdio, restart, re-render. Doing
            // it a second way here is how the two drift.
            if let Some(run) = chat.world.options.hooks.run_interactive.clone() {
                // Gh #636 §3: the same pause as `$EDITOR` (gh #407 pattern 3).
                chat.pause_permission_countdown();
                // Gh #638 §2: the same guard, one handoff path (gh #407's lesson:
                // a second way here is how the two drift).
                let mut handoff = screen.hand_off(terminal, HandoffKind::InteractiveCommand);
                chat.abandon_pointer_gesture();
                handoff.terminal().stop();
                let outcome = run(&command);
                restart_reader(handoff.terminal(), input_tx, resize_tx, early_receiver);
                drop(handoff);
                chat.note_handoff(HandoffKind::InteractiveCommand);
                chat.finish_interactive_shell(outcome);
            } else {
                chat.say("this host cannot hand the terminal to a command".to_string());
            }
        }
        Action::Suspend => {
            // Gh #403 gap 4: on a platform with no job control the frame is not
            // touched at all - tearing it down to attempt a suspend that cannot
            // happen would be a visible fault for no gain - and the refusal is a
            // notice, not an error, because nothing failed.
            let supported = lca_tui::engine::signals::suspend_supported();
            if let Some(notice) = crate::run_terminal::suspend_refusal(supported) {
                chat.say(notice);
                return InputResult::Continue;
            }
            // Gh #636 §3: a suspend is the third handoff - the process stops,
            // so the countdown must not spend the time it was away.
            chat.pause_permission_countdown();
            crate::run_terminal::suspend(
                screen,
                terminal,
                input_tx,
                resize_tx,
                early_receiver,
                supported,
            );
            chat.mark_terminal_handoff();
        }
        Action::CopyText(text) => {
            let report = {
                let mut send = |chunk: &str| screen.copy_osc52(terminal, chunk);
                copy_through_both_paths(
                    &text,
                    chat.world.options.hooks.copy_to_clipboard.as_ref(),
                    Some(&mut send),
                )
            };
            let notice = report.notice();
            show_copy_report(chat, screen, &report, notice);
        }
        Action::Exit => return InputResult::Exit,
    }
    InputResult::Continue
}

/// Run the interface until the user exits, returning the process exit code.
///
/// **Infallible, and the signature says so** (gh #575). It used to return
/// `anyhow::Result<i32>` with a doc block promising "an error when the terminal
/// cannot be driven" - a path that never existed: the 371-line body has no `?`
/// and no `Err(`, and every exit is an `Ok`. Two consequences were wrong:
///
/// - `lca-cli` carried an `Err(err) => INTERNAL` arm for it that could not fire,
///   which is how a "is the terminal broken?" branch survived unreviewed;
/// - `lca-srdd`'s rule is that "a library never returns a boxed opaque error",
///   and `lca-ui` is a library - so this was the crate's only `anyhow` use.
///
/// A terminal that cannot enter raw mode is **not** a failure of this function:
/// it is a *degraded* terminal, and `run_terminal_cooked` reports it as a
/// startup notice while the interface keeps working. Nothing else in the loop
/// can fail, so `i32` is the honest type.
///
/// The `tui::run` seam in `lca-cli` still returns `Result` because *its own*
/// setup (a session that cannot open, a temp dir that cannot be made) can fail
/// before this is called; the binary is where `anyhow` is allowed.
#[must_use]
pub fn run(mut options: UiOptions, runner: TurnRunner) -> i32 {
    // gh #66: the user's key overrides replace defaults (an empty list
    // disables); anything the registry never defined, any conflict, or a
    // load failure is reported loud on the startup notice - a typo keeps
    // defaults, never silently nothing.
    // Gh #405 gap 3: the **host** picks the family, so a Windows build and a Linux
    // build under WSL get pi's remapped table while macOS and plain Linux keep the
    // canonical one. `KeybindingsManager::new()` stays Unix on purpose - a fixture or
    // an embedder that never mentions a family must not inherit the runner's
    // platform.
    let keybindings = Arc::new(KeybindingsManager::with_user_bindings_for(
        std::mem::take(&mut options.keybinding_overrides),
        lca_tui::engine::keybindings::HostFamily::current(),
    ));
    let keybinding_notice = crate::run_keybindings::keybinding_problems(
        options.keybinding_error.clone(),
        &keybindings.unknown_actions(),
        keybindings.invalid_keys(),
        keybindings.conflicts(),
    );
    // One permission-prompt channel for the session, not one per turn
    // (gh #31 review): the host's endpoint consent asks outside a turn
    // too - when `/model` discovers an ungranted endpoint - and the
    // modal can only appear if this receiver is still being drained.
    // Gh #370 flaw 1: the wake channel every producer signals (see `run_wake`).
    let (waker, wakes) = crate::run_wake::Wakes::new();
    let (prompt_tx, prompt_rx) = crate::run_wake::forwarded_channel(4, waker.clone());
    *options
        .prompt_slot
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(prompt_tx.clone());
    // The dialog channel (gh #124): same session-lifetime shape as the
    // prompt above - a tool asking mid-turn and a command asking
    // between turns both reach the same drain.
    let (dialog_tx, dialog_rx) = crate::run_wake::forwarded_channel(4, waker.clone());
    *options
        .dialog_slot
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(dialog_tx.clone());
    // #109: positional CLI messages arrive exactly as if typed — the
    // first paints its user band and runs when the loop reaches
    // `TurnState::start`, the rest queue as follow-ups (their bands
    // appear at flush, with the marker, like any queued message).
    let mut initial_messages = std::mem::take(&mut options.initial_messages);
    let mut chat = Chat::new(options, keybindings);
    // The `!`/`!!` path reaches its waker through `UiState`.
    chat.world.waker = Some(waker.clone());
    // Gh #110: bare `-r` opens the session picker over the fresh
    // session instead of starting on it. Gh #636 §2: unless the folder-trust
    // question is up, in which case it queues behind the answer.
    if chat.world.options.open_resume_picker {
        chat.open_resume_picker_or_defer();
    }
    // gh #66: a bad keybindings file is loud from the first frame.
    if let Some(notice) = keybinding_notice {
        chat.say(notice);
    }
    if !initial_messages.is_empty() {
        let first = initial_messages.remove(0);
        // Gh #636 §2: a launch prompt is the user's own words, but it still
        // waits for the trust answer - otherwise the question is answered
        // under a turn nobody can see it through.
        chat.start_launch_prompts(first, initial_messages);
    }
    // Gh #400 (type-while-loading): the host may have taken the terminal
    // before the expensive startup load, so raw mode and the reader were live
    // while extensions registered. Adopt that terminal and replay what it
    // buffered, in arrival order, through this loop's own handler - one
    // interpretation path, so an early key means exactly what a late one does.
    //
    // Without an early terminal (a test, an embedder), start one here: the old
    // shape, unchanged.
    let (input_tx, input_rx) = std::sync::mpsc::channel::<String>();
    let (resize_tx, resize_rx) = std::sync::mpsc::channel::<()>();
    // Gh #400: adopt the terminal startup claimed before the load, replaying
    // what it buffered - or start one here when nothing was claimed (a test, an
    // embedder). See `run_early_input::AdoptedTerminal::take`.
    let adopted = crate::run_early_input::AdoptedTerminal::take(
        chat.world.options.early_input.take(),
        &input_tx,
        &resize_tx,
    );
    let startup_keys = adopted.startup_keys;
    let early_input = adopted.receiver;
    let mut terminal = adopted.terminal;
    let mut screen = if chat.screen_mode {
        let mut alt = AltScreenRenderer::new();
        alt.enter(&mut terminal);
        Screen::Alt(alt)
    } else {
        Screen::Main(MainScreenRenderer::new())
    };
    crate::run_selection::apply_screen_tuning(&mut screen, &chat.display_tuning());
    let startup_title = crate::ambient::idle_title(
        &chat.world.options.workspace.to_string_lossy(),
        chat.visible_session_id().as_deref(),
    );
    terminal.set_title(&startup_title);
    chat.world.resize(terminal.columns(), terminal.rows());
    // R10 + gh #379 gap 1 + gh #324 gap 2: ask for the cell size, then the
    // background and the colour-scheme preference, then close with a `DA1`
    // sentinel. Terminals answer `DA1` whether or not they understand `OSC 11` and
    // answer in order, so its arrival proves the replies before it are answered or
    // absent - which is what lets the theme stop listening instead of waiting out a
    // timeout on a terminal that ignores colours. The sentinel is **last** by
    // construction, and `startup_query` composes the cell query in front of it so a
    // call site cannot get that order backwards.
    terminal.write(&lca_tui::engine::colors::startup_query());
    // Gh #593: say it once, at startup, if this terminal refused raw mode.
    //
    // The check runs **after** `start` has been called (the adopted terminal
    // started before the load), so the reason is final by here. It is a notice
    // and not an `Err`: every keybinding below still works as a *binding*, but
    // the keys themselves arrive through the shell's line discipline, so the
    // honest thing is to tell the user which half is degraded rather than to
    // refuse a terminal that can still show a frame.
    if let Some(notice) = crate::run_terminal_cooked::cooked_input_notice(&terminal) {
        chat.say(notice);
    }

    let mut turns = TurnState::new(prompt_tx, prompt_rx, dialog_rx, waker.clone());
    turns.title_last = Some(startup_title);
    // Gh #400: keystrokes that arrived during the load are the first thing the
    // editor sees, in the order they were typed.
    for data in &startup_keys {
        chat.handle_key(data);
    }
    // Gh #370 flaw 3: two tiers, one render decision. `dirty` is gone as a bare flag and
    // lives on the clock, which decides *when* a frame is allowed - it is still the only
    // thing that decides *whether* one is needed, so there is no second paint path.
    let mut frames = crate::run_wake::FrameClock::new();
    // Gh #407 §4.4: the ambient imports are **delivery**, so the loop installs
    // two one-bit latches instead of trusting the guest with a repaint. The
    // first request in a window wakes the loop; every later one in the same
    // tick is absorbed by the latch, and the loop asks the frame scheduler
    // once - ten `request-redraw()` calls are one frame, never ten. With no
    // interface the slot stays empty and the import is a no-op (headless).
    let redraw = std::sync::Arc::new(crate::run_wake::Latch::default());
    let close_modal = std::sync::Arc::new(crate::run_wake::Latch::default());
    {
        let ui_host = chat.world.options.ui_host.clone();
        let latch = redraw.clone();
        let wake = waker.clone();
        ui_host.install_redraw(std::sync::Arc::new(move || {
            if latch.set() {
                wake.wake();
            }
        }));
        let latch = close_modal.clone();
        let wake = waker.clone();
        ui_host.install_close_modal(std::sync::Arc::new(move || {
            if latch.set() {
                wake.wake();
            }
        }));
    }
    // The very first frame is not paced and not part of either tier: the loop has painted
    // nothing, so the terminal (and an adopted early terminal, which may already have had
    // keys replayed into it) needs a first full paint before any input arrives.
    let mut first_frame = true;
    // Gh #403 gap 1: the transcript generation this loop has already
    // accounted for. The seam below resets the selection whenever the
    // *whole transcript was replaced*, which is the one state change that
    // makes a selection address text that no longer exists. Appends (a
    // streaming delta), resizes, and marker repaints leave the earlier rows
    // exactly where they were, so the user's selection over them is still
    // valid and survives - that direction is pinned by tests too, because a
    // reset that fires too often is the mirror-image bug.
    let mut seen_generation = chat.transcript.generation();

    let result = 'main: loop {
        // Gh #403 gap 4: a terminal that is gone ends the loop with the documented
        // code. Checked every iteration because the `SIGHUP` handler can only set an
        // atomic and the tick is the floor for sources with no producer - one tick of
        // latency at worst, never a hang.
        if crate::run_terminal::hangup_requested(&terminal) {
            break 'main lca_tui::engine::signals::EXIT_CODE;
        }
        // Gh #407 §4.4: a guest's async work asked for a frame, or to close the
        // modal it opened. Both are one-bit latches, so a burst coalesces into
        // this iteration's single frame request.
        if redraw.take() {
            frames.request_stream();
        }
        if close_modal.take() {
            chat.world
                .overlays
                .clear::<crate::overlays::ExtensionModal>();
            frames.request_stream();
        }
        // Turn lifecycle (R16: `TurnState` owns the running turn).
        if turns.reap(&mut chat) {
            frames.request_stream();
        }
        // Gh #135: apply queued session-control actions before starting a turn,
        // so a submitted prompt starts on this iteration and an abort reaches
        // the running turn before the next drain.
        if crate::session_control::drain(&mut chat, &mut turns) {
            frames.request_stream();
        }
        if turns.start(&mut chat, &runner) {
            frames.request_stream();
        }
        if turns.drain(&mut chat) {
            frames.request_stream();
        }
        if tick_permission(&mut chat) {
            frames.request_stream();
        }
        // Gh #395 slice 3: the `/resume` stream fills in while the picker is
        // open. One poll per iteration drains every arrived batch, so a burst is
        // one repaint.
        if chat.poll_resume_stream() {
            frames.request_stream();
        }
        // R4: a background login/identity step reports back here, so a slow
        // OAuth callback never blocks the loop.
        if poll_login(&mut chat) {
            frames.request_stream();
        }
        // Gh #224: a dialog-capable command's plan lands here, after the loop
        // answered whatever question it asked off-thread.
        if chat.poll_dialog_command() {
            frames.request_stream();
        }
        // ...and the endpoint consent's second step: rows the host
        // discovered once the grant landed open the picker here (gh #31).
        if poll_pending_models(&mut chat) {
            frames.request_stream();
        }
        // ...and a background catalog discovery: `/model` opened
        // instantly and the rows fill the loader here (gh #232).
        if chat.poll_model_refresh() {
            frames.request_stream();
        }
        // ...and so does a background `/compact`: the summarization call
        // runs on its own thread and the interface keeps painting. Its settle
        // feeds `turns.last_ok` so the badge rests `done`/`error` (gh #369).
        if turns.poll_compact(&mut chat) {
            frames.request_stream();
        }
        // ...and a branch summary started from `/tree` (gh #601): one provider
        // call on a host thread, polled here so the separator can say
        // `Summarizing branch` for its whole duration.
        if chat.poll_branch_summary() {
            frames.request_stream();
        }
        // ...and a `/bug` summary started from the mode screen (gh #411): the
        // model call runs on a host thread so the wait screen keeps painting.
        if chat.poll_bug_summary() {
            frames.request_stream();
        }
        // Gh #397 slice 2: a saved custom theme file repaints without a restart.
        if chat.poll_theme_watch() {
            frames.request_stream();
        }
        // ...and a background `/mcp login`: the browser flow outlives
        // the command that started it.
        if crate::chat_mcp::poll_mcp(&mut chat) {
            frames.request_stream();
        }
        // ...and the `/extensions` hub: catalog rows land through
        // the loader, install results post as notices (#227).
        if let Some(hub) = chat.world.overlays.get_mut::<ExtensionHub>() {
            if hub.poll_hub() {
                frames.request_stream();
            }
            // Taken here, said after the borrow ends: a degraded fetch (a
            // catalog unreachable) has to reach the user rather than leave an
            // empty hub reading as "no extensions exist".
            let degraded = hub.take_notice();
            if hub.tick() {
                frames.request_stream();
            }
            if let Some(notice) = degraded {
                chat.say(notice);
                frames.request_stream();
            }
        }
        if chat.poll_install() {
            frames.request_stream();
        }

        // Edge auto-scroll while a selection drag sits on a viewport edge
        // (R6).
        if screen.tick_auto_scroll() {
            frames.request_stream();
        }

        // The screen mode can change at runtime (FR-UI-21).
        if screen.is_fullscreen() != chat.screen_mode {
            let was_fullscreen = screen.is_fullscreen();
            switch_screen(&mut screen, chat.screen_mode, &mut terminal, &mut chat);
            crate::run_selection::apply_screen_tuning(&mut screen, &chat.display_tuning());
            // Gh #82: leaving fullscreen can name the resume command.
            if was_fullscreen && !chat.screen_mode {
                let tuning = chat.display_tuning();
                let id = chat
                    .world
                    .options
                    .hooks
                    .current_session_id
                    .as_ref()
                    .map(|session| session())
                    .unwrap_or_default();
                let volatile = chat.world.options.hooks.volatile;
                if let Some(hint) = crate::run_screen::exit_hint(&tuning, &id, volatile) {
                    chat.say(hint);
                }
            }
            frames.request_stream();
        }

        // Gh #403 gap 1: one seam for every path that replaces the
        // transcript - a `/resume` switch, a `/tree` branch jump, a fork, a
        // clone, and `/import` all land on `replay_records`, which is the
        // only place that clears the transcript and therefore the only place
        // that bumps the generation. Putting the reset here rather than at
        // those four call sites is deliberate: four call sites is how the
        // fifth gets missed.
        let generation =
            crate::run_selection::reset_selection_if_replaced(&mut screen, &chat, seen_generation);
        if generation != seen_generation {
            seen_generation = generation;
            frames.request_stream();
        }

        // The separator's spinner animates while a turn runs (R2): one
        // frame per cadence, never while idle.
        if chat.tick() {
            frames.request_stream();
        }
        // A display tunable changed in `/settings` (including
        // `terminal.clear_on_shrink`) reaches the active screen on this pass,
        // without waiting for a restart or a `/fullscreen` switch.
        crate::run_selection::apply_screen_tuning(&mut screen, &chat.display_tuning());
        // Fullscreen copy flashes fade on the same tick (gh #374 gap 4).
        if screen.tick_flashes(std::time::Instant::now()) {
            frames.request_stream();
        }

        // Gh #213/#369: the tab badge and the taskbar spinner follow the
        // lifecycle (turn, compaction, shell), on change only.
        turns.sync_program_status(&chat, &mut terminal);
        // Gh #369: the OSC 9;4 keepalive rides this loop's 50 ms tick rather
        // than a new thread; it writes only while the indicator is armed.
        terminal.tick_progress();

        // Gh #370 flaw 3: the clock decides **whether and when**. Input (tier 2) always
        // releases; a stream delta (tier 1) releases at most once per
        // `MIN_RENDER_INTERVAL`, and a delta that arrives inside that window coalesces
        // into the frame already queued rather than being dropped.
        let now = std::time::Instant::now();
        if first_frame || frames.render(now) {
            let width = terminal.columns();
            let height = terminal.rows();
            if let Some(scroll) = chat.take_jump_scroll(width, height) {
                screen.set_scroll(scroll);
            }
            // Gh #376 gap 3: a search reveal asks for its own scroll - a third of the
            // window above the match - and sets the follow lock so the next stream
            // delta cannot take it away. Taken after the jump so a prompt jump still
            // wins when both are pending (it is the stronger intent: the reader asked
            // to be *placed*).
            if !chat.search_matches.is_empty()
                && let Some(scroll) = chat.take_search_scroll()
            {
                screen.set_scroll(scroll);
            }
            // gh #35: hold the reader's place across new output (pi's
            // follow-end rule in bottom coordinates), clamp to what the
            // transcript can show, and tell the renderer where the
            // scrollbar was painted - the render side and the copy side
            // read the same geometry, so the adornment can never leak
            // into a selection.
            let scroll = chat.clamp_scroll(screen.scroll(), width, height);
            screen.set_scroll(scroll);
            screen.set_scrollbar(
                chat.scrollbar_for_frame(width, height, scroll)
                    .map(|geometry| (geometry.column, geometry.rows)),
            );
            let viewport = chat.viewport(width, height, screen.scroll());
            // Gh #168: snapshot the visible rows this frame paints for the host's
            // screen bridge (None when no consumer is installed: no clone cost).
            let frame = chat
                .world
                .options
                .hooks
                .screen_publisher
                .as_ref()
                .map(|_| crate::screen_frame::capture_frame(width, height, &viewport));
            // Gh #374 gap 1: the alt screen also receives the **document** -
            // everything above the `height`-row window - so its exit hands back the
            // whole session, not the visible slice. It rides out of the `viewport`
            // call above rather than being recomposed; the scrollback renderer
            // ignores it (its append contract already wrote every row).
            let document = chat.take_document();
            screen.render(&mut terminal, viewport, document, width, height);
            if let Some(publish) = chat.world.options.hooks.screen_publisher.as_ref()
                && let Some(frame) = frame
            {
                publish(frame);
            }
            chat.note_debug_frame(screen.debug_metrics());
            // gh #209: mirror the live scroll for per-tab restores.
            chat.last_scroll = screen.scroll();
            frames.mark_rendered(now);
            first_frame = false;
            // Gh #397 §4.3: the frame that shows a settings choice is **out**, so
            // the file work happens now - after the paint, never before it, or the
            // row would wait on the disk (and a write that hangs would freeze the
            // interface before the choice was ever shown). A failure corrects the
            // row and says why, which is the one case that wants another frame -
            // and the request has to come *after* `mark_rendered`, which clears
            // both frame flags (a request before it is a request erased).
            if chat.flush_pending_settings() {
                frames.request_stream();
            }
        }

        // Input (gh #400): when startup adopted a terminal that was already
        // reading, its receiver *is* the input channel - the same reader thread
        // keeps filling it, so there is one stream and no handover gap.
        // Gh #370 flaw 1: block on every source, not stdin alone. Input is taken
        // first, non-blocking, so a keystroke is never queued behind a producer; only
        // when there is none does the loop sleep - at most one tick - on the wake.
        //
        // Gh #370 flaw 2: take **every** event that has already arrived before painting
        // once. A fullscreen drag emits dozens of SGR `Move` sequences per second, and
        // popping one per iteration made every cell of the drag cost a complete repaint.
        // The drain is bounded (see `input_helpers::drain_input`) and every drained event
        // is still handled in order - keystrokes are never coalesced away, and a drag's
        // intermediate positions are observable to the gesture, so they are handled too.
        let mut input = match early_input.as_ref() {
            Some(early) => input_helpers::drain_input(&mut || early.try_recv()),
            None => input_helpers::drain_input(&mut || input_rx.try_recv().ok()),
        };
        crate::screen_frame::append_injected(
            &mut input,
            chat.world.options.hooks.key_injector.as_ref(),
        );
        let woke = if input.is_empty() {
            // Gh #370 flaw 3: a queued tier-1 frame waits at most its remaining budget, so
            // a stream holds ~60 FPS instead of dropping to the tick's 20. With nothing
            // requested this is the plain tick - never shorter, because waking to check a
            // deadline that cannot exist is a spin (the 200 ms guard).
            wakes.wait_for(frames.next_wait(std::time::Instant::now()))
        } else {
            crate::run_wake::Woke::Input
        };
        if input.is_empty() {
            // Nothing typed: a producer woke us, or the tick elapsed (gh #210's
            // hover tooltip clock runs on both).
            if woke != crate::run_wake::Woke::Input {
                let (width, height) = chat.world.size;
                if chat.poll_tooltip(width, height, screen.scroll(), std::time::Instant::now()) {
                    frames.request_stream();
                }
            }
        } else {
            // Every drained event is handled, in arrival order, before one paint. `Exit`
            // stops at the event that asked for it: the events behind it were typed after
            // the quit, and replaying them into a loop that is ending would be wrong.
            let mut exit = false;
            let mut needs_frame = false;
            for data in input.drain(..) {
                match handle_input(
                    &data,
                    &mut chat,
                    &mut screen,
                    &mut terminal,
                    &input_tx,
                    &resize_tx,
                    early_input.as_ref(),
                    &turns.cancel,
                    &mut turns.aborted,
                ) {
                    InputResult::Exit => {
                        exit = true;
                        break;
                    }
                    InputResult::Continue => needs_frame = true,
                    InputResult::Quiet => {}
                }
            }
            if exit {
                break 'main 0;
            }
            // Tier 2: input preempts the pace. It is never paced, because the throttle
            // exists to bound a stream nobody typed into. A quiet hover motion asks
            // for no frame at all (gh #374).
            if needs_frame {
                frames.request_immediate();
            }
        }
        // Gh #369: a handoff (`$EDITOR`, `!` shell child, suspend) stopped and
        // restarted the terminal, which wrote `state=clear`; forget the cached
        // badge state so the next sync re-emits the live one.
        turns.apply_terminal_handoff(&mut chat);

        // Resize.
        if resize_rx.try_recv().is_ok() {
            chat.world.resize(terminal.columns(), terminal.rows());
            // A resize is tier 2: the next pass paints at the new geometry rather than up
            // to an interval later at the old one.
            frames.request_immediate();
        }
    };

    turns.shutdown(&mut chat);
    // Gh #369: an exit mid-turn restores the idle title instead of leaving a
    // spinner in the terminal tab.
    turns.restore_idle_title(&chat, &mut terminal);
    // Gh #407 §4.7: the interface is going away, so every lease dies with it: a
    // guest's async work that resolves after this finds no generation to match,
    // which is the exit arm of "revoked on session switch, /reload or exit".
    chat.world.options.ui_host.begin_session();
    // Gh #397 slice 2: the theme watcher's lease dies with the interface too.
    chat.stop_theme_watch();
    // Gh #403 gap 4: **dispose before touching the terminal.** The writes below are
    // gated at `raw_write`, so this is about not *trying*: a dead fd must not be left
    // to `drain_input` (which would spin on `POLLHUP` for its full window) and the
    // exit dump has nowhere to go. `terminal.stop` still runs - it joins the reader
    // thread - and skips its own writes on a hung-up terminal.
    if !crate::run_terminal::hangup_requested(&terminal) {
        screen.leave(&mut terminal, false);
        terminal.drain_input(1000, 50);
    }
    terminal.stop();
    result
}

// Gh #575: the turn state and its transitions live in `run_turns.rs` (gh #593's
// notice pushed this file past the ceiling); re-exported so every path a row or
// sibling names stays `crate::run::TurnState`.
pub(crate) use crate::run_turns::TurnState;

#[path = "run_input_helpers.rs"]
pub(crate) mod input_helpers;

#[cfg(test)]
#[path = "run_batch_tests.rs"]
mod batch_tests;

#[cfg(test)]
#[path = "run_tests.rs"]
pub(crate) mod tests;

#[cfg(test)]
#[path = "run_debug_snapshot_tests.rs"]
mod debug_snapshot_tests;

#[cfg(test)]
#[path = "run_viewport_keys_tests.rs"]
mod viewport_keys_tests;

#[cfg(test)]
#[path = "run_theme_query_tests.rs"]
mod theme_query_tests;

/// Gh #590's count rows (one failed turn, one error line), split out of
/// `run_tests.rs` for gate 11's ceiling.
#[cfg(test)]
#[path = "run_590_tests.rs"]
mod turn_error_paint;

// Gh #635: the settle path's per-turn ownership rows.
#[cfg(test)]
#[path = "run_635_tests.rs"]
mod run_635_tests;

// Gh #575: `run` is infallible - the signature is the assertion.
#[cfg(test)]
#[path = "run_575_tests.rs"]
mod run_575_tests;

// Gh #369: the unified working/blocked status, keepalive, and opt-in ambient
// signals (title spinner and completion notification).
#[cfg(test)]
#[path = "run_ambient_tests.rs"]
mod run_ambient_tests;
