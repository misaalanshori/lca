//! The interactive chat composition, ported from pi's
//! `coding-agent/src/modes/interactive/chat-viewport.ts`
//! (`pi-tui-re/src_re/agent-components/utilities.md` §1).
//!
//! The product's frame: the transcript above, the editor dock and footer
//! below, overlays composited over the viewport. It owns the engine
//! widgets - `widgets::editor::Editor`, `Transcript`, `Footer`, `Theme` -
//! and routes raw input through the pi pipeline
//! (`parse_key` -> `KeybindingsManager` -> editor actions). There is one
//! editor and one key vocabulary (ADR-0037).

use std::sync::Arc;

use lca_protocol::Record;
// The tests reach `Usage` through this module's former import (the same
// test-side re-export as `LoginNext`/`Action` below).
#[cfg(test)]
use lca_protocol::Usage;
use lca_tui::engine::keybindings::KeybindingsManager;
use lca_tui::widgets::editor::Editor;

use crate::chat_commands::provider_for;
use crate::chat_pickers::{ModelPicker, ShellRun};
// The tests reach the picker payloads through this module's former imports
// (the same test-side re-export as `LoginNext`/`Action` below).
#[cfg(test)]
use crate::chat_pickers::{GrantPicker, ThemePicker, ThinkingPicker, TreePicker, TrustPicker};

use crate::footer::Footer;

use crate::state::{UiOptions, UiState};
// The tests reach `LoginNext` through this module's former import.
#[cfg(test)]
use crate::state::LoginNext;
// Gh #574: the tests reach `TurnEvent` and `Action` through this module's
// former imports, exactly as they reach `LoginNext` above. The library imports
// moved with the code that used them; the test glob (`super::*`) needs them
// here, and a test-side re-export is not a public-surface widening.
#[cfg(test)]
use crate::state::Action;
use crate::theme::Theme;
use crate::transcript::Transcript;
#[cfg(test)]
use lca_protocol::TurnEvent;

/// One queued message (steering, ADR-0038). Carried by `Chat`; the agent
/// semantics live in `lca-core`. A queued *command* (a slash command
/// typed mid-turn) rides the same queue in order but dispatches as a
/// command at turn end, never as model text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PendingMessage {
    /// The message text (or the command line, when `is_command`).
    pub text: String,
    /// How it was submitted while the turn ran.
    pub mode: lca_protocol::SubmitMode,
    /// A slash command queued mid-turn: it dispatches as a command at
    /// turn end (the composer-polish fold-in), never as model text.
    pub is_command: bool,
    /// The order this message joined the queue (gh #737): kept when it moves
    /// from one queue to another, so the oldest waiting prompt runs first.
    pub(crate) order: u64,
}

/// A prompt waiting for the loop to start its turn (gh #635).
///
/// The **tab** is not decoration: the loop starts turns from `TurnState::start`
/// a tick after the submit, and a follow-up drained for a background tab has to
/// start that tab's turn while a different tab is visible. Carrying the owner
/// with the text is what makes the two impossible to confuse - there is no
/// second field to forget to set.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Submitted {
    /// The prompt text.
    pub(crate) text: String,
    /// The tab whose session this turn belongs to (gh #726: its id, not a bar
    /// position).
    pub(crate) tab: crate::chat_tab_ids::TabId,
}

/// The running turn, as the tab that owns it may name it (gh #635).
///
/// The *only* way to reach a turn's steer queue. It exists so that "queue this
/// text into the running turn" cannot be written by a tab that does not own
/// that turn: [`Chat::owned_turn`] is the sole constructor and it refuses on
/// ownership, and the queue field itself is private to this module.
///
/// This is the difference between checking a rule and not being able to express
/// the violation. The shipped defect (`submit_text` reading the global
/// `turn_running`) was a check that was simply missing at one of five call
/// sites; the type removes the choice.
pub(crate) struct OwnedTurn {
    /// The queue the turn drains at each model-call boundary.
    steer: lca_protocol::SteerQueue,
}

impl OwnedTurn {
    /// Queue one message for the turn's next boundary.
    pub(crate) fn steer(&self, text: String, mode: lca_protocol::SubmitMode) {
        self.steer
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .push(lca_protocol::QueuedMessage { text, mode });
    }

    /// Drop every message queued for the next boundary (a restore hands them
    /// back to the editor, so they must not also arrive as a steer).
    pub(crate) fn clear(&self) {
        self.steer
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clear();
    }
}

/// The startup key-hint line (gh #23): pi prints
/// `escape interrupt · ctrl+c/ctrl+d clear/exit · / commands …` at
/// startup; this is our wording on pi's shape. One dim line on the
/// first frame, never a modal. Headless mode never builds a `Chat`, so
/// it never prints this (the scripting contract).
/// The interactive chat.
/// A transient toast (gh #239): a confirmation or host diagnostic
/// that floats top-right and fades after five seconds, never
/// stealing transcript rows or landing in history.
#[derive(Debug, Clone)]
pub struct Toast {
    /// The line to float.
    pub text: String,
    /// When it fades.
    pub until: std::time::Instant,
}

/// How long a toast floats: the **caveat/failure** window (gh #239, gh #374 gap 4).
///
/// pi gives its copy failures 5000 ms (`COPY_ERROR_FLASH_DURATION_MS`) against a
/// 1000 ms success default, because an error is a claim the reader acts on. A
/// success uses [`TOAST_SUCCESS_SECS`] instead.
pub const TOAST_SECS: u64 = 5;

/// How long a **success** toast floats (gh #374 gap 4): shorter, because a success
/// flash that overstays is noise while a caveat has to be read.
pub const TOAST_SUCCESS_SECS: u64 = 2;

/// How many toasts stack (older ones drop — a flood of confirmations
/// is one line, not a wall).
pub const TOAST_MAX: usize = 3;

/// The interactive chat.
pub struct Chat {
    /// The visible tab's live state (gh #635 slice 2): its transcript, its
    /// turn's queue and separator, and the session's usage totals.
    ///
    /// **One owner.** Every other tab's copy lives in `SessionTab::state`
    /// (`chat_tabs.rs`), and a switch is one `mem::swap` of this one value -
    /// never a fan-out over fields. The `Deref` impl below is what keeps every
    /// existing `chat.transcript` / `self.pending` reading the live tab's state
    /// without a "which tab?" branch at three hundred call sites, which is the
    /// property the swap exists for.
    pub(crate) live: crate::chat_tabs::TabState,
    /// The prompt editor.
    pub editor: Editor,
    /// The footer data (cwd, session).
    pub footer: Footer,
    /// The document the last `viewport` composed (gh #374 gap 1), taken by
    /// [`Chat::take_document`]: one `sections` walk serves both the frame and the
    /// fullscreen exit dump.
    pub(crate) document: std::cell::RefCell<Vec<String>>,
    /// The active renderer's last-frame metrics, for the global debug chord
    /// (gh #372). `None` before any frame is recorded.
    pub(crate) debug_frame: std::cell::Cell<Option<crate::debug_snapshot::FrameMetrics>>,
    /// Override for the debug chord's snapshot file (gh #372); `None` uses the
    /// default under `~/.lca/logs`.
    pub(crate) debug_snapshot_path: Option<std::path::PathBuf>,
    /// The last painted frame's pointer hit geometry (gh #374): hit-tests read
    /// this table and never re-render to resolve a coordinate.
    pub(crate) pointer_frame: std::cell::RefCell<crate::pointer_frame::PointerFrame>,
    /// The keybinding registry: app actions are looked up here.
    ///
    /// **Not `pub`, and that is the fix for gh #332.** It used to be `pub`, so an
    /// embedder could assign a new map and silently leave `editor` — which holds its
    /// own clone — on the old one. That is exactly the bug this cycle closed: one fact
    /// with two owners and nothing keeping them equal. Reads stay `pub(crate)` because
    /// a dozen call sites in this crate resolve actions against it; **writes** go
    /// through [`Chat::set_keybindings`], which updates the transcript's hint manager,
    /// the editor and this field together, so replacing one without the others is not
    /// expressible outside this module. [`Chat::keybindings_manager`] is the borrow an
    /// embedder gets.
    pub(crate) keybindings: Arc<KeybindingsManager>,
    /// The theme.
    pub theme: Theme,
    /// Whether a turn is running.
    pub turn_running: bool,
    /// Which tab the running turn belongs to (gh #462). A turn is started by
    /// the tab that submitted it, so this is set in `begin_turn` from
    /// [`Self::live_tab_id`]; it is what routes the stream into the right
    /// transcript once the reader has switched away, and what every per-turn
    /// object is keyed by (gh #635). An id, not a position, since gh #726.
    pub(crate) turn_tab: Option<crate::chat_tab_ids::TabId>,
    /// A session id the host must be switched to once the running turn settles
    /// (gh #462).
    ///
    /// The host's `switch_session` rewrites a shared "current session" cell
    /// that the turn worker reads on its own thread, lazily. Two tabs cannot
    /// both be that cell's answer, so a switch during a turn is deferred: the
    /// *display* moves now (each tab carries its own transcript), and the
    /// host's binding follows at settle. Moving it early would append the
    /// running turn's records to a different session's log.
    pub(crate) deferred_host_session: Option<String>,
    /// Whether a background `/compact` is summarizing (the interface stays
    /// responsive while it does; the separator says `Working`).
    pub compacting: bool,
    /// Gh #369: the settled compaction's success (`None` while nothing has
    /// settled), consumed by `TurnState::poll_compact` for the resting badge.
    pub(crate) compaction_settled: Option<bool>,
    /// Gh #369: a terminal handoff stopped and restarted the terminal, which
    /// cleared the `OSC 7501` badge; the loop forgets the cached badge state so
    /// the next tick re-emits the live state.
    pub(crate) terminal_handoff: bool,
    /// The tab that started the compaction (gh #635). Its summary card and its
    /// queue flush land on that tab: Session 0's summary used to be painted into
    /// whichever transcript the reader was looking at. An id, not a position,
    /// since gh #726.
    pub(crate) compacting_tab: Option<crate::chat_tab_ids::TabId>,
    /// Gh #601: whether a branch summary is running. Its own flag rather than
    /// reusing `compacting`, because the separator paints a different state for
    /// each (and the queue flush a compaction owes is not a summary's).
    pub summarizing_branch: bool,
    /// Gh #601: the record to branch at **once the summary finishes**.
    ///
    /// The order is the whole design: `s` means "summarize this branch, then
    /// leave", so the branch-point must be written **after** the summary call -
    /// branching first cuts the display view and leaves the verb with nothing
    /// after the navigation point (found in a real pane: the first cut of this
    /// code branched immediately and every summary then failed with
    /// `nothing to summarize`).
    pub(crate) branch_summary_target: Option<(crate::chat_tab_ids::TabId, String)>,
    /// Gh #45: the execution prompt waiting on a plan choice's `clear`
    /// compaction - released only when that compaction succeeds, so a veto
    /// leaves the plan unstarted and its reason on screen.
    pub(crate) plan_clear_prompt: Option<String>,
    /// Gh #496: whether the *current* compaction already left its transcript
    /// marker, so a duplicate `CompactionEnded` (a retried attempt) does not
    /// append a second row for one compaction. Cleared by `CompactionStarted`,
    /// which is what makes a genuine second compaction still get its own.
    pub(crate) compaction_marked: bool,
    /// The ui-world adapter (options + modals).
    pub world: UiState,
    /// Hub installs approved and waiting for their worker result (gh #664):
    /// `(name, version)` pairs so the open hub row can flip to installed once
    /// the completion notice arrives. A `Vec` so two rapid approvals cannot
    /// silently overwrite each other.
    pub(crate) pending_installs: Vec<(String, String)>,
    /// How queued follow-ups flush at turn end (gh #76): `OneAtATime`
    /// pops one per turn end (historical); `All` flushes every pending
    /// follow-up as one joined submission. Set from `queue.follow_up_mode`.
    pub follow_up_mode: lca_protocol::QueueMode,
    /// The shared queue the running turn drains at each boundary.
    ///
    /// **Private since gh #635**, and that is the fix: it used to be a `pub`
    /// field any call site could push into, so a submit in a tab that owned no
    /// turn still reached the *running* turn's queue - Tab 1's prompt delivered
    /// into Session A's conversation. The only way to obtain it now is
    /// [`Chat::owned_turn`], which answers `None` unless the live tab owns the
    /// turn; "steer another tab's turn" is not an operation this crate can
    /// express.
    current_steer: Option<lca_protocol::SteerQueue>,
    /// A submitted prompt awaiting the loop's handoff, and the tab whose
    /// session it belongs to (gh #635).
    ///
    /// The tab rides with the text because the loop starts the turn *later*
    /// than the submit, and by then the reader may have moved: a follow-up
    /// drained for Tab 0 must start Tab 0's turn even while Tab 1 is visible.
    submitted: Option<Submitted>,
    /// How that prompt was queued (ADR-0038): `None` for an ordinary
    /// submit, `steer`/`follow-up` when it was queued while a turn ran and
    /// is now flushing as this turn - the record carries the marker
    /// (`docs/session-log-format.md`).
    pub(crate) submitted_queue: Option<lca_protocol::SubmitMode>,
    /// Whether the fullscreen (alt-screen) renderer is active (FR-UI-21).
    pub screen_mode: bool,
    /// Ctrl+X seen, waiting for the chord's second key (external editor).
    pending_ctrl_x: bool,
    /// A pending viewport target, and the jump already applied (FR-UI-11, gh #173,
    /// gh #375 gap 3). An **identity**, not a coordinate: see [`crate::chat_jump`].
    pub(crate) jump_target: Option<crate::chat_jump::JumpTarget>,
    pub(crate) pinned_jump: Option<crate::chat_jump::PinnedJump>,
    /// When the last lone Escape landed (gh #132): a second one within
    /// pi's 500 ms window acts (tree/fork/none), anything else re-arms.
    pub(crate) last_escape: Option<std::time::Instant>,
    /// Whether the pointer hovers the scrollbar (gh #164): the frame
    /// paints the thumb solid while set. The loop mirrors it into the
    /// renderer and clears it whenever an overlay covers the viewport
    /// (pi's `stopScrollbarHover`).
    pub scrollbar_hover: bool,
    /// An active scrollbar drag's grab offset in rows from the thumb top
    /// (gh #164, pi's `grabOffset`): motion maps pointer Y to scroll
    /// while set, and text selection stays off.
    pub scroll_drag: Option<u16>,
    /// Settings changes waiting to be written (gh #397 §4.3): a choice shows on
    /// the next frame and the file catches up after the paint. Empty in the
    /// steady state, and drained by `flush_pending_settings`.
    pub(crate) pending_settings: Vec<crate::chat_setting_write::PendingSetting>,
    /// `/config` resource-rule writes waiting for the frame (gh #397 slice 3),
    /// drained by the same `flush_pending_settings` point.
    pub(crate) pending_config: Vec<crate::chat_config::PendingConfigWrite>,

    /// The floating toast stack (gh #239): transient confirmations and
    /// host diagnostics, newest last, fading on `tick`.
    pub toasts: Vec<Toast>,
    /// An in-progress picker press (gh #167): the pressed item **and the selection
    /// it replaced**. The second half is gh #386 gap 2 - a press previews, so a
    /// release elsewhere has to put the selection back, or the next `Enter` would
    /// confirm the preview's row. `None` means no press owns the gesture.
    pub(crate) picker_press: Option<(Option<usize>, usize)>,
    /// The painted picker window (gh #226): the `(start, end)` item
    /// range plus the content height the last frame's rolling viewport
    /// showed. The mouse hit test reads it back, so clicks land on what
    /// is actually drawn — never a recomputed guess that wrapping could
    /// desync. `(0, usize::MAX, 0)` before the first paint (the mouse
    /// falls back to the full list then).
    pub(crate) picker_window: std::cell::Cell<(usize, usize, u16)>,
    /// Whether the pointer hovers the drawer tab (gh #207): the frame
    /// paints it in accent while set.
    pub drawer_hover: bool,
    /// A shown tooltip (gh #210): placed lines the frame paints last.
    pub tooltip: Option<crate::chat_mouse::Tooltip>,
    /// The last hover cell and when it landed (gh #210): the 250 ms
    /// debounce clock. Tests set it directly to fake time.
    pub(crate) hover_at: Option<(u16, u16, std::time::Instant)>,
    /// The MCP table's version at the last tick (gh #632 §1): a change means a
    /// row landed or failed, so the `/mcp` modal's snapshot is re-read and a
    /// frame is asked for. Without it the modal kept the snapshot it opened with
    /// and read `connecting` on an idle screen.
    pub(crate) mcp_version_seen: u64,
    /// The transcript's line count at the last frame (gh #35): scroll is
    /// measured from the live bottom, so growth is what tells a new line
    /// from a re-wrap when holding the reader's place.
    pub(super) last_transcript_len: Option<usize>,
    /// The width that count was measured at (gh #35).
    pub(super) last_render_width: u16,
    /// The composer body rows the last painted frame drew, keyed by width
    /// (gh #407 §4.4): `editor_rect`, `popup_rect` and `composer_height` read
    /// the rows the frame actually painted (an override may draw a different
    /// count than the app editor) instead of re-asking the guest. `None`
    /// before the first paint, where they fall back to the app editor's rows.
    pub(crate) composer_painted: std::cell::Cell<Option<(u16, usize)>>,
    /// The size the last frame resolved overlays against (gh #373 gap 6).
    ///
    /// Kept because **input dispatch runs between frames** and must not disagree with
    /// the frame about whether an overlay is on screen. A predicate that is asked at
    /// paint time and never at key time is how an overlay hidden by a width breakpoint
    /// goes on owning the keyboard - the exact failure the option exists to prevent.
    pub(super) last_frame_size: std::cell::Cell<Option<(u16, u16)>>,
    /// The extension side panel's own visibility predicate (gh #373 gap 6).
    ///
    /// The panel is LCA's floating HUD: it takes the right 40 columns while open, so on
    /// a narrow pane it should hide itself. `None` means always show it while
    /// `panel_open` - every existing host's behaviour.
    pub(super) panel_visible: Option<Box<dyn Fn(u16, u16) -> bool>>,
    /// The screen scroll at the last frame (gh #209): the run loop
    /// mirrors it here so a tab switch can save the reader's place.
    pub(crate) last_scroll: u16,
    /// The session tabs (gh #209): one per open conversation.
    pub(crate) tabs: Vec<crate::chat_tabs::SessionTab>,
    /// The next tab number to mint (gh #726): starts at 1, never reused in a
    /// run.
    pub(crate) next_tab_id: u64,
    /// The active tab's index.
    pub(crate) active_tab: usize,
    /// The tab whose **live state** is on this struct right now (gh #635).
    ///
    /// `active_tab` is whose state the reader sees; `live_tab` is whose state
    /// the live fields (transcript, pending queue, separator, ...) actually
    /// hold. Outside [`Chat::with_tab_state`] the two are equal, and that is an
    /// invariant: a background operation is exactly the window in which they
    /// differ. Every per-turn object that needs an owner asks this field, so a
    /// queue drain running for a background tab attributes its result to that
    /// tab without being told which one it is.
    pub(crate) live_tab: usize,
    /// The next queue order to mint (gh #737): one counter across every tab's
    /// queues, so the oldest waiting prompt anywhere is known.
    pub(crate) next_queue_order: u64,
    /// The tabs viewed before the visible one, latest at the end, each at most
    /// once (gh #737): closing a tab lands on the one viewed before it.
    pub(crate) tab_history: Vec<crate::chat_tab_ids::TabId>,
    /// The open transcript search query (FR-UI-12), when any.
    pub search: Option<String>,
    /// The matches the query found, as per-row segments (gh #376 gap 1): one entry
    /// per match, so a phrase split across a wrap boundary is **one** match with two
    /// segments rather than zero matches.
    pub(crate) search_matches: Vec<crate::chat::chat_search_corpus::SearchMatch>,
    /// The current match's index into [`Self::search_matches`].
    pub(crate) search_index: usize,
    /// The current match's **identity** (`row:col:row:col`), which is what survives a
    /// reload: the match list is derived from the document every frame, so an index
    /// into it cannot be the selection (gh #376 gap 1/3).
    pub(crate) search_selected: Option<(usize, usize, usize, usize)>,
    /// The document row the search was opened from: the anchor the first match is
    /// picked at or after, so typing a query does not yank the reader to row 0
    /// (gh #376 gap 2). Cleared by the open path and by the close path, so each search
    /// anchors at where the reader is **now** rather than at the first search's row
    /// (gh #376 fix F3).
    pub(crate) search_anchor: Option<usize>,
    /// The binds the search owns: the painted window's base, the geometry its match list
    /// was computed at, and the row the selected match must keep on screen.
    ///
    /// One `Cell` rather than four siblings because these are all *frame bookkeeping* -
    /// written by the paint path, which both renderers enter through `&self` - and the
    /// overlay registry's guard derives overlay-shaped fields by their `Option<…>`
    /// type. Keeping it one cell means two members instead of four, and the registry
    /// clears it through `clear_cells!` (gh #376 fix F6).
    ///
    /// `Option`-shaped so the overlay registry can see it: `tests/regressions/333`
    /// derives overlay-shaped fields by their `Option<…>` type, and `close_overlays!`
    /// clears it with a plain `= None` (gh #376 fix F6 - the shipped shape was a
    /// `Cell<Option<u16>>` that the macro's `= None` could not touch, so a tab switch
    /// left the previous tab's follow hold armed).
    pub(crate) search_frame: Option<SearchFrame>,
    /// The scroll a reveal asked for, applied by the loop on the next frame
    /// (gh #376 gap 3).
    pub(crate) search_scroll: Option<u16>,
    /// The active theme's name (FR-UI-17).
    pub theme_name: String,
    /// The configured theme setting (`ui.theme`, S5).
    theme_setting: String,
    /// Where custom theme files resolve, in order (gh #70).
    theme_extra_dirs: Vec<std::path::PathBuf>,
    /// The picker's theme names (built-ins plus custom files).
    pub theme_names: Vec<String>,
    /// Whether the theme still follows the detected terminal scheme (R10);
    /// an explicit pick clears it. `auto` and `system` both follow (gh
    /// #10); anything else is fixed.
    theme_auto: bool,
    /// The terminal's reported background color, when it has answered
    /// (gh #10): the `system` theme rebuilds from this on every scheme
    /// or background answer.
    terminal_bg: Option<lca_tui::engine::colors::RgbColor>,
    /// The terminal's colour rung (gh #600): a property of the **session**, not of
    /// the theme, so a `/theme` switch, a preview and a scheme answer all rebuild at
    /// the same rung. Resolved once from `UiOptions::color_depth` at construction.
    color_support: crate::theme::ColorSupport,
    /// The startup colour query's lifecycle (gh #379 gap 1).
    theme_query: crate::theme_query::ThemeQuery,
    /// The theme watcher's lease host (gh #397 slice 2): private, separate
    /// from the extension UI host so a theme switch revokes the watch without
    /// touching an extension's own session generation.
    pub(crate) theme_watch_host: lca_protocol::ui::SharedUiHost,
    /// The active custom theme file watch, when armed (gh #397 slice 2).
    pub(crate) theme_watch: Option<theme_watch::ThemeWatch>,
    /// The non-destructive notice for a mid-write or removed theme file
    /// (gh #397 slice 2); cleared by the next valid save.
    pub(crate) theme_watch_notice: Option<String>,
    /// Where the launch is in its sequence (gh #636 §2). `AwaitingTrust` means
    /// the folder-trust question is unanswered and everything the launch asked
    /// for is queued behind it, so a picker cannot be opened over the question.
    pub(crate) startup: crate::startup::StartupGate,
    /// The running `!`/`!!` command, when any (R4).
    pub shell: Option<ShellRun>,
    /// The cached model catalog snapshot (gh #233): enumeration is
    /// per-provider WASM work, so dispatch reads this instead of the
    /// hook. `None` means unlisted; login, switch, grant, reload, and
    /// scope events clear it (see `invalidate_models`).
    pub(crate) model_rows_cache: Option<Vec<crate::state::ModelRow>>,
    /// When the cached catalog was fetched (gh #396): older than ten minutes
    /// triggers a background refresh on the next `/model` open.
    pub(crate) model_rows_fetched_at: Option<std::time::Instant>,
    /// A background catalog discovery's result (gh #232/#396): the picker
    /// opened instantly and this fills or refreshes it when the thread lands.
    pub(crate) model_refresh:
        Option<std::sync::mpsc::Receiver<Result<Vec<crate::state::ModelRow>, String>>>,
    /// A dialog-capable extension command running off the interface thread
    /// (gh #224): the owning tab and the channel its plan returns on. The owner
    /// is an id (gh #726), never a bar position.
    pub(crate) dialog_command: Option<(
        crate::chat_tab_ids::TabId,
        std::sync::mpsc::Receiver<Vec<lca_protocol::CommandEffect>>,
    )>,
    /// Whether a queue flush stopped because a dialog-capable command was in
    /// flight, so the rest of the queue resumes when its plan lands (gh #224).
    pub(crate) queue_parked_for_command: bool,
    /// Whether this terminal forwards `OSC 8` (gh #398 gap 1): the sign-in
    /// modal only offers a clickable label where a click can actually open
    /// the link. Defaults to the live detection; a test overrides it, because
    /// `lca-tui` caches the answer per process and a rendered frame must be
    /// reproducible.
    pub(crate) hyperlinks: bool,
    /// The startup header's two prepared states (gh #400 gaps 2 and 3), kept on the
    /// chat so the session-switch path can re-push the entry with its expand state
    /// intact - the header must outlive `/new`.
    pub(crate) startup_header: (Vec<String>, Vec<String>),
}
/// The visible tab's live state is `Chat`'s own state, read through this.
///
/// Every renderer, key handler and command already names the live tab's
/// transcript as `self.transcript` / `chat.transcript`; that is the shape the
/// swap (gh #462) exists to preserve. Deref is how the field moved **into**
/// `TabState` (in `chat_tabs.rs`) without rewriting those sites to
/// `self.live.transcript`: the access path stays, and the owner changed. A
/// field added to `TabState` is therefore reachable the same way, on the
/// visible tab, with no second declaration here.
impl std::ops::Deref for Chat {
    type Target = crate::chat_tabs::TabState;

    fn deref(&self) -> &Self::Target {
        &self.live
    }
}

impl std::ops::DerefMut for Chat {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.live
    }
}

impl Chat {
    /// Build the chat: widgets, theme, and the autocomplete chain.
    pub fn new(options: UiOptions, keybindings: Arc<KeybindingsManager>) -> Chat {
        let mut world = UiState::new(options);
        // gh #76: the follow-up flush mode rides the chat (the options
        // move into the world below, so it is read out first).
        let world_follow_up_mode = world.options.follow_up_mode;
        // The resumed session's records replay with the live rendering and
        // the trailing notices come after them, so both are taken out of the
        // options before `world` moves into the chat (FR-UI-7).
        let initial_records = std::mem::take(&mut world.options.initial_records);
        let initial_tail = std::mem::take(&mut world.options.initial_tail_lines);
        // Gh #400 gaps 2 and 3: taken before `world` moves into the chat, and kept
        // on the chat so a session switch can re-push the header entry.
        let startup_header = std::mem::take(&mut world.options.initial_header);
        let attachment_loader = world.options.hooks.load_attachment.clone();
        // Gh #373 gap 6: the host's panel breakpoint, taken before `world` moves in.
        let panel_visible: Option<Box<dyn Fn(u16, u16) -> bool>> =
            world.options.hooks.panel_visible.clone().map(
                |visible| -> Box<dyn Fn(u16, u16) -> bool> {
                    Box::new(move |cols, rows| visible(cols, rows))
                },
            );
        let thinking_visibility = world.options.thinking_visibility;
        let codeblock_border = world.options.codeblock_border;
        // S5: the configured theme resolves through the auto-pair grammar
        // (a built-in, a custom file, or `auto` following the detected
        // scheme); an invalid custom file keeps the last-good palette and
        // lands in the notice.
        let theme_setting = if world.options.plain {
            "plain".to_string()
        } else {
            world.options.theme.clone()
        };
        let theme_extra_dirs = world.options.theme_extra_dirs.clone();
        let theme_names = if world.options.themes.is_empty() {
            crate::theme::THEMES
                .iter()
                .map(|name| name.to_string())
                .collect()
        } else {
            world.options.themes.clone()
        };
        // Gh #600: the theme is built at the terminal's **detected colour rung**,
        // once, here. `xterm-256color` with `COLORTERM` unset used to get 24-bit SGR
        // it cannot render; now it gets palette indices. `ui.color = never` is
        // already folded into the ladder (`world.options.plain`), which puts it above
        // every rung.
        let support = crate::theme::ColorSupport::for_depth(world.options.color_depth);
        let session_support = support;
        let (theme, theme_notice) = crate::theme::load_all_at(
            &theme_setting,
            crate::theme::detect_scheme(),
            &theme_extra_dirs,
            support,
        );
        let theme_name = theme.name.clone();
        let theme_auto =
            !world.options.plain && matches!(theme_setting.as_str(), "" | "auto" | "system");
        let chat_head = theme_notice;
        let mut editor = Editor::new();
        editor.set_keybindings(keybindings.clone());
        editor.set_autocomplete(Arc::new(provider_for(&world.options)));
        // V2: the caret is painted into the row on colored themes; the
        // plain theme renders no escapes at all (FR-UI-5), so there the
        // hardware cursor keeps the job it already had. Gh #371 bug 3:
        // `Chat::paints_caret` is the one answer, and every overlay field
        // paints from it too, so no field can show a caret form the composer
        // would not.
        editor.set_paint_caret(theme.colored);
        let mut transcript = Transcript::new();
        transcript.set_tool_card_renderer(world.options.tool_cards.clone());
        transcript.set_fleet(world.options.fleet.clone());
        // gh #23: one key-hint line on the first frame (pi's startup shape, our
        // wording). Gh #410: it renders from the **live** keybindings each frame,
        // so a `/reload` rebind reaches the first line a user reads - it used to
        // be a pre-rendered `Raw` string and therefore baked the keys at startup.
        transcript.set_keybindings(keybindings.clone());
        // Gh #399: the owner's logo block replaces the bare hint line.
        //
        // One entry for all three `quietStartup` rungs: the **renderer** decides how
        // much to draw, so `Hidden` prints nothing, `VersionOnly` keeps the version
        // row and `Full` draws the owner's block - and a `/settings` cycle moves the
        // rung without a restart. Pushing a different entry per rung would bake the
        // choice at startup, which is the mistake #410 already taught this file not
        // to make with keys.
        // Gh #400 gaps 2 and 3 (worker 2) own the resource line and the expandable
        // table behind `ctrl+o`. When the host supplied one it is the row that names
        // the build, so the logo block drops its own version row rather than printing
        // a second one.
        let has_resources = !startup_header.0.is_empty() || !startup_header.1.is_empty();
        transcript.push_startup_header(has_resources);
        if has_resources {
            transcript.push_startup_resources(startup_header.0.clone(), startup_header.1.clone());
        }
        for line in &world.options.initial_lines {
            transcript.push_raw(line.clone());
        }
        let mut footer = Footer {
            cwd: world.options.workspace.to_string_lossy().to_string(),
            yolo: world.options.yolo,
            context_window: *world
                .options
                .context_window
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner()),
            ..Default::default()
        };
        // Gh #389 gap 2: one read here, so the first frame names the branch.
        // Every later read is the tick's, never a frame's.
        footer
            .git
            .prime(&footer.cwd.clone(), std::time::Instant::now(), None);
        let screen_mode = world.options.fullscreen;
        // Pi's folder-trust prompt: open the picker at startup only when the
        // project has something to gate and no decision yet (ADR-0039).
        let trust_prompt = world
            .options
            .hooks
            .trust_needed
            .as_ref()
            .is_some_and(|needed| needed());
        // gh #12: the host's collected pre-parse transforms, cloned out
        // before `world` moves into the chat.
        let markdown_transformers = world.options.hooks.markdown_transformers.clone();
        let mut chat = Chat {
            keybindings,
            live: crate::chat_tabs::TabState {
                transcript,
                ..Default::default()
            },
            editor,
            footer,
            theme,
            turn_running: false,
            turn_tab: None,
            deferred_host_session: None,
            compacting: false,
            compaction_settled: None,
            terminal_handoff: false,
            compacting_tab: None,
            summarizing_branch: false,
            branch_summary_target: None,
            plan_clear_prompt: None,
            compaction_marked: false,
            world,
            pending_installs: Vec::new(),
            follow_up_mode: world_follow_up_mode,
            current_steer: None,
            submitted: None,
            submitted_queue: None,
            screen_mode,
            pending_ctrl_x: false,
            jump_target: None,
            pinned_jump: None,
            last_escape: None,
            scrollbar_hover: false,
            scroll_drag: None,
            pending_settings: Vec::new(),
            pending_config: Vec::new(),
            toasts: Vec::new(),
            picker_press: None,
            picker_window: std::cell::Cell::new((0, usize::MAX, 0)),
            drawer_hover: false,
            tooltip: None,
            hover_at: None,
            mcp_version_seen: 0,
            last_transcript_len: None,
            last_render_width: 0,
            composer_painted: std::cell::Cell::new(None),
            last_frame_size: std::cell::Cell::new(None),
            panel_visible,
            last_scroll: 0,
            tabs: Vec::new(),
            next_tab_id: 1,
            active_tab: 0,
            live_tab: 0,
            next_queue_order: 0,
            tab_history: Vec::new(),
            search: None,
            search_matches: Vec::new(),
            search_index: 0,
            search_selected: None,
            search_anchor: None,
            search_frame: Some(SearchFrame::default()),
            search_scroll: None,
            theme_name,
            theme_setting,
            theme_extra_dirs,
            theme_names,
            theme_auto,
            color_support: session_support,
            terminal_bg: None,
            theme_query: crate::theme_query::ThemeQuery::new(),
            theme_watch_host: lca_protocol::ui::SharedUiHost::default(),
            theme_watch: None,
            theme_watch_notice: None,
            startup: if trust_prompt {
                crate::startup::StartupGate::awaiting()
            } else {
                crate::startup::StartupGate::Ready
            },
            shell: None,
            model_rows_cache: None,
            model_rows_fetched_at: None,
            model_refresh: None,
            dialog_command: None,
            queue_parked_for_command: false,
            hyperlinks: lca_tui::engine::terminal::supports_hyperlinks(),
            startup_header,
            document: std::cell::RefCell::new(Vec::new()),
            debug_frame: std::cell::Cell::new(None),
            debug_snapshot_path: None,
            pointer_frame: std::cell::RefCell::new(crate::pointer_frame::PointerFrame::default()),
        };
        // Gh #636 §2: the startup question opens on the **non-trusting** row.
        // This picker appears unbidden, so `Enter` - the key a reader presses to
        // get past a prompt - must not authorise anything, durable or otherwise;
        // a trust decision is made deliberately or not at all. `/trust` (typed on
        // purpose) still opens on row 0.
        if trust_prompt {
            chat.world.overlays.set(crate::chat_pickers::TrustPicker {
                selected: crate::chat_pickers::TRUST_STARTUP_DEFAULT,
            });
        }
        chat.transcript.set_thinking_visibility(thinking_visibility);
        // gh #12: the host's collected pre-parse transforms ride the
        // transcript's pipeline from the first render.
        for transformer in markdown_transformers {
            chat.transcript.register_markdown_transformer(transformer);
        }
        // gh #32: the code-block frame is config, set once like the
        // visibility - the render cache keys on it only through this.
        chat.transcript.set_codeblock_border(codeblock_border);
        // FR-UI-7: a resumed transcript renders like the live one - user
        // band, markdown, tool cards - instead of `user:`/`assistant:` lines.
        chat.load_records(&initial_records, attachment_loader.as_ref());
        // Gh #409 §4.1b + gh #666: the startup `--resume` path has the same
        // compacted problem `/resume` and tab entry have - the display records a
        // compaction replaced no longer carry the plan. One shared audit restore,
        // so every entry path cannot drift apart again.
        if let Some(id) = chat
            .world
            .options
            .hooks
            .current_session_id
            .as_ref()
            .map(|id| id())
        {
            chat.restore_session_plan(&id);
        }
        for line in &initial_tail {
            chat.transcript.push_raw(line.clone());
        }
        // gh #209: the first tab seeds here, so every later tab op
        // finds it.
        chat.seed_tabs();
        // S5: an invalid custom theme keeps the last-good palette and
        // Gh #399: the transcript needs the tuning **before** the first frame, not
        // on the first `tick()`. The startup header entry is pushed above and its
        // version and rung come from this, so a caller that renders a fresh `Chat`
        // without ticking first (a test, a screenshot, a resumed session) would
        // otherwise draw the defaults - which is exactly what caught this.
        chat.sync_display_tuning();
        // says so in history, never in editor chrome.
        if let Some(notice) = chat_head {
            chat.say(notice);
        }
        chat.rearm_theme_watch();
        chat
    }

    /// Replay persisted records into the transcript with the rendering the
    /// live path used, then fold their usage into the footer totals so a
    /// resumed session reports its own history (FR-UI-7, FR-UI-20).
    pub fn load_records(
        &mut self,
        records: &[Record],
        attachment: Option<&crate::state::LoadAttachment>,
    ) {
        // Gh #407 §4.7: a session switch or a `/tree` branch jump begins a new UI
        // generation, and that one bump **revokes every lease** taken before it
        // (the cell's counter is the whole registry; there is no list to walk).
        // Every path that replaces the transcript wholesale - `/resume`, a tab
        // switch, `/fork`, a branch jump, startup's first load - comes through
        // here, so an extension's late async result (a `request-redraw` or
        // `close-modal` stamped with the old generation) is dropped instead of
        // landing in the session the reader moved to.
        self.world.options.ui_host.begin_session();
        // Gh #674: replay does not clear any fleet. Each tab owns its own
        // fleet cell; a new turn in the owning tab clears that tab at
        // `TurnStarted`, and session switches clear only the visible idle
        // tab's own rows.
        // Gh #409 §4.1b: the mode **and the plan** travel with the session's
        // records. The mode record gates the assistant messages that carry the
        // plan and its markers; no entry is off, which is also what a fresh
        // session and a fork before the toggle get. A resume over a compacted
        // session corrects this from the audit view (the startup path below and
        // `switch_or_announce`).
        self.world
            .options
            .hooks
            .plan_mode
            .restore(lca_protocol::plan::snapshot_from_records(records));
        self.transcript.replay_records(records, attachment);
        for record in records {
            if let Record::Assistant {
                usage: Some(usage), ..
            } = record
            {
                // gh #327: a replayed record's usage is a COMPLETED turn's
                // total, so it folds through the same single-counted path
                // `reap` uses rather than through the stream handler (which
                // now only feeds display). Historical spend still shows on a
                // resumed session — it just cannot be double-counted by
                // construction, because there is one fold.
                self.fold_turn_usage(usage);
            }
        }
        // Gh #397 slice 2: a session switch revokes the old theme watcher's
        // lease and re-arms it for this session's active theme.
        self.rearm_theme_watch();
    }

    /// The current model label, resolved from the shared cell.
    pub fn model_label(&self) -> String {
        self.world
            .options
            .model_label
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
    }

    /// The session's thinking level, resolved from the shared cell (R1).
    pub fn thinking_level(&self) -> Option<String> {
        self.world
            .options
            .thinking
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
    }

    /// Say it in history (gh #239, pi's `showStatus`): an
    /// informational line lands as a transcript notice — visible,
    /// scrollable, and permanent — never in editor chrome.
    pub fn say(&mut self, text: impl Into<String>) {
        self.transcript.push_notice(text);
    }

    /// Say a coalescing status line (gh #402).
    pub fn say_status(&mut self, key: &str, text: impl Into<String>) {
        self.transcript.push_status(key, text);
    }

    /// Say a setting-change notice: the four live changes (model, thinking,
    /// permission mode, theme) coalesce under their own status key (gh #402).
    pub(crate) fn say_setting_change(&mut self, key: &str, text: impl Into<String>) {
        let text = text.into();
        let status = match key {
            "provider.model" => Some("model"),
            "thinking" => Some("thinking"),
            "permissions.mode" => Some("permission"),
            "ui.theme" => Some("theme"),
            _ => None,
        };
        match status {
            Some(status) => self.say_status(status, text),
            None => self.say(text),
        }
    }

    /// Say a command output, coalescing the known live-change notices
    /// (gh #402) and keeping every other output a plain notice.
    pub(crate) fn say_command_output(&mut self, text: impl Into<String>) {
        let text = text.into();
        let key = if text.starts_with("model for this session:") || text.starts_with("model: ") {
            Some("model")
        } else if text.starts_with("thinking:") {
            Some("thinking")
        } else if text.starts_with("permissions.mode =") {
            Some("permission")
        } else if text.starts_with("ui.theme =") {
            Some("theme")
        } else {
            None
        };
        match key {
            Some(key) => self.say_status(key, text),
            None => self.say(text),
        }
    }

    /// The latest transcript notice (gh #239: command results land
    /// in history, so readers — including tests — look them up here
    /// instead of in editor chrome, which no longer carries text).
    pub fn last_notice(&self) -> Option<String> {
        self.transcript
            .entries()
            .iter()
            .rev()
            .find_map(|entry| match entry {
                crate::transcript::Entry::Notice(text) => Some(text.clone()),
                crate::transcript::Entry::Status { text, .. } => Some(text.clone()),
                _ => None,
            })
    }

    /// Advance the separator's spinner. Returns `true` when the frame
    /// moved, so the loop repaints; idle never wakes the renderer.
    pub fn tick(&mut self) -> bool {
        self.sync_display_tuning();
        // Gh #407 §4.2: the working effect is gated on its surface being
        // visible - a modal/picker layered over the dock freezes the pulse
        // instead of animating off screen.
        let visible = self.top_layer().is_none();
        let separator = self.separator.tick_at(
            std::time::Instant::now(),
            lca_tui::engine::effect::EffectGate::new(true, visible),
        );
        // gh #232: the loading spinner rides the same repaint.
        let loading = match self.world.overlays.get_mut::<ModelPicker>() {
            Some(picker) => picker.tick(),
            None => false,
        };
        // Gh #391 gap 2: a running tool card re-derives its `Elapsed` line on
        // this tick. The cache is only dropped while a card is actually
        // running, so an idle transcript never repaints for the timer.
        let ticking = self.transcript.has_running_tool();
        if ticking {
            self.transcript.invalidate_running_tools();
        }
        // Gh #389 gap 2: the git branch is re-read on this tick's cadence, not
        // in `render`. The footer repaints on every streaming delta, so a
        // filesystem read there scaled with `.git` latency on the UI thread;
        // here it costs one read per 2 s at worst, and the value is only
        // dropped from the footer when it actually changed.
        let branch =
            self.footer
                .git
                .refresh_if_stale(&self.footer.cwd, std::time::Instant::now(), None);
        // Gh #632 §1: a landing arrives on a worker thread and the `/mcp` rows
        // drain it while they paint, so an idle screen would keep showing
        // `connecting`. The host answers whether one is in flight (or just
        // landed); the tick is what gives it a frame.
        let mcp = self
            .world
            .options
            .hooks
            .mcp_version
            .as_ref()
            .is_some_and(|version| {
                let now = version();
                let changed = now != self.mcp_version_seen;
                self.mcp_version_seen = now;
                changed
            });
        // The modal paints from a snapshot taken when it opened, so the tick
        // that keeps it painting must also re-read it - otherwise the landing
        // would be drained (the hook does that) but never shown (gh #632 §1).
        if mcp && self.mcp_manager_open() {
            self.refresh_mcp_rows();
            // The detail screen is the other snapshot; refresh it in place so a
            // server that settles while the reader watches flips to connected.
            let open = self
                .world
                .overlays
                .get::<crate::chat_mcp::McpManager>()
                .and_then(|manager| match &manager.screen {
                    crate::chat_mcp::McpScreen::Detail { server } => Some(server.clone()),
                    _ => None,
                });
            if let Some(server) = open {
                self.open_mcp_detail(&server);
            }
        }
        separator || loading || ticking || branch || mcp || self.expire_toasts()
    }

    /// Revoke one grant (S8): the store's own write path for an ad hoc
    /// grant, or the manual path the install-consent group names.
    pub(super) fn revoke_grant(&mut self, entry: &crate::state::GrantEntry) -> String {
        // gh #233: a revoked grant (net patterns gate catalog fetches)
        // can shrink what providers offer.
        self.invalidate_models();
        if !entry.revocable {
            return format!(
                "`{}` is {subject}: the extension's approved set - revoke it with `lca ext disable {subject}` (or re-run /login)",
                entry.detail,
                subject = entry.subject
            );
        }
        match self.world.options.hooks.revoke_grant.as_ref() {
            Some(revoke) => revoke(entry),
            None => "revoking grants is not available in this host".to_string(),
        }
    }
}

// Gh #376 gap 1: the wrap-insensitive search corpus.
pub(crate) mod chat_search_corpus;
/// Gh #376 fix: the search's frame bookkeeping, in its own file so the cell's shape
/// and its accessors live beside the search rather than in the struct.
pub(crate) use crate::chat_search::SearchFrame;

// The turn lifecycle and the theme/keybinding group live in sibling files
// (gh #574): an inherent `impl Chat` may be partitioned this way, so the
// struct keeps its one definition and every method keeps its path.
mod chat_input;
mod chat_theme_keys;
// Gh #397 slice 2: the custom theme file watcher and its lease.
mod chat_turn_state;
mod theme_watch;
// Gh #388 gap 2's test seam, beside the lifecycle it fakes (gh #574).
#[cfg(test)]
mod chat_turn_test_seams;

#[cfg(test)]
#[path = "chat_branch_restore_tests.rs"]
mod branch_restore_tests;
#[cfg(test)]
#[path = "chat_offset_tests.rs"]
mod chat_offset_tests;
#[cfg(test)]
#[path = "chat_reload_keys_tests.rs"]
mod chat_reload_keys_tests;
#[cfg(test)]
#[path = "chat_search_tests.rs"]
mod chat_search_tests;
#[cfg(test)]
#[path = "chat_toast_scrollback_tests.rs"]
mod chat_toast_scrollback_tests;
#[cfg(test)]
#[path = "chat_command_guards.rs"]
mod command_guards;
#[cfg(test)]
#[path = "chat_command_plan_tests.rs"]
mod command_plan_tests;
#[cfg(test)]
#[path = "depth_frame_tests.rs"]
mod depth_frame_tests;
#[cfg(test)]
#[path = "chat_finish_tests.rs"]
mod finish_tests;

// Gh #397 §4: the `/settings` submenu navigation rows (the memory, the chain,
// and the `Escape` ladder). They need the crate's own fixtures, so they are a
// sibling of the module they drive rather than a `lib.rs` test crate.
#[cfg(test)]
#[path = "chat_image_crop_tests.rs"]
mod image_crop_tests;
#[cfg(test)]
#[path = "chat_meter_tests.rs"]
mod meter_tests;
#[cfg(test)]
#[path = "chat_modal_shell_tests.rs"]
mod modal_shell_tests;
#[cfg(test)]
#[path = "chat_paste_tests.rs"]
mod paste_tests;
#[cfg(test)]
#[path = "startup_header_wired_tests.rs"]
mod startup_header_wired_tests;
#[cfg(test)]
#[path = "chat_submenu_tests.rs"]
mod submenu_tests;

// Gh #395: `/resume`'s delete - the trash route, the live-session guard, the
// search-aware `Ctrl+Backspace`, and the confirm's key lock.
#[cfg(test)]
#[path = "chat_resume_delete_tests.rs"]
mod resume_delete_tests;
// Gh #388: Escape/Ctrl+D/history precedence rows (split from chat_tests.rs at
// gate 11's ceiling).
#[cfg(test)]
#[path = "chat_precedence_tests.rs"]
mod precedence_tests;
// Gh #388: border colour mode signal rows.
#[cfg(test)]
#[path = "chat_audit396_tests.rs"]
mod audit396_tests;
#[cfg(test)]
#[path = "chat_border_tests.rs"]
mod border_tests;
#[cfg(test)]
#[path = "chat_error_digest_tests.rs"]
mod error_digest_tests;
#[cfg(test)]
#[path = "chat_tests.rs"]
pub(crate) mod tests;
#[cfg(test)]
#[path = "chat_tests_support.rs"]
pub(crate) mod tests_support;
#[cfg(test)]
#[path = "usage_tests.rs"]
mod usage_tests;
// Gh #407 §4.7: the extension UI lifecycle rows - the session generation, the
// lease revocation on switch and /reload, and the late result that changes
// nothing.
#[cfg(test)]
#[path = "chat_ui_lifecycle_tests.rs"]
mod ui_lifecycle_tests;

/// The caret's paint decision for rows outside this crate (gh #371 bug 4): a
/// wrapper, not a `pub use`, because `chat_focus::paint_caret` is `pub(crate)` -
/// widening *that* would put a helper on every embedder's surface.
pub fn paint_caret_for_tests(theme_is_colored: bool, show_hardware_cursor: bool) -> bool {
    crate::chat_focus::paint_caret(theme_is_colored, show_hardware_cursor)
}
