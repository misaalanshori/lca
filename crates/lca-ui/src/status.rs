//! Tab-badge sync (gh #213, OSC 7501): the lifecycle mirror TurnState
//! drives every frame, split from `run.rs` for the file ceiling.
//!
//! Behavior unchanged: a waiting modal reports blocked, a running turn
//! working, otherwise the last outcome rests (done/error) or the editor
//! idles. Emits on change only; the terminal suppresses when unsupported.
//!
//! Also owns the working-caption override's owner rule (gh #409 §4.4): a
//! transient caption replaces only the separator's `Working` label, is scoped
//! to its owner (a turn or a delegate fleet), and restores the ordinary label
//! when that owner ends or the override is explicitly cleared.

use lca_tui::engine::program_status::ProgramState;
use lca_tui::engine::terminal::Terminal;

use crate::chat::Chat;
use crate::chat_hub::InstallConsent;
use crate::overlays::ExtensionModal;
use crate::state::PickerPrompt;
use crate::state::{BugReview, CommandConfirm, GrantPrompt, SwitchPrompt};
use crate::state::{DialogModal, PermissionModal, SecretPrompt};

/// Every modal that means "the agent is waiting on you" (gh #369).
///
/// One table, so the badge rule and any surface that lists these
/// (docs, a `/hotkeys`-style summary) agree by construction rather than by
/// two hand-kept lists drifting apart — the house lesson from the earlier
/// vocabulary work. `world_blocked` is checked against this list by a test,
/// so adding a modal without adding it here fails.
pub const BLOCKED_MODALS: &[&str] = &[
    "permission",
    "secret",
    "picker",
    "grant",
    "switch_confirm",
    // Gh #123: a command's confirm gate is the agent waiting on the user.
    "command_confirm",
    // Gh #411: the `/bug` inspection screen. Nothing is written until the user
    // confirms, so it is a wait on the user like any other prompt.
    "bug_review",
    "dialog",
    "modal_open",
    "login_waiting",
    // Gh #369: the `/extensions` install-consent prompt. It is a wait on the
    // user exactly like a permission prompt, and was the one omission.
    "install_consent",
];

/// Who owns a working-caption override (gh #409 §4.4).
///
/// The caption is an override **with an owner**: a turn owns one until the
/// turn ends, a delegate fleet owns one until its delegate call settles.
/// Dropping the override restores the ordinary label, and restore is always
/// computed fresh from the live `SeparatorState` and theme - never from a
/// cached string, so a theme or state change made under the override is
/// respected.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CaptionOwner {
    /// The running turn; auto-restored when the turn ends.
    Turn,
    /// A running delegate fleet; auto-restored when the fleet's call ends.
    Fleet,
}

/// A transient override of the status row's `Working` label (gh #409 §4.4).
///
/// It replaces only the `Working` row's word: a more specific state
/// (`Retrying`, `Compacting`, `Summarizing branch`) keeps its own words, and
/// an idle row stays plain dashes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkingCaption {
    /// The scope that owns this override.
    pub owner: CaptionOwner,
    /// The one-line text shown in place of `Working`.
    pub text: String,
}

impl WorkingCaption {
    /// Build a one-line caption: control characters are escaped and runs of
    /// whitespace collapse to one space (a caption is one row, NFR-28).
    /// Blank text is no caption.
    #[must_use]
    pub fn new(owner: CaptionOwner, text: &str) -> Option<WorkingCaption> {
        let one_line = crate::state::sanitize_text(text)
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ");
        (!one_line.is_empty()).then_some(WorkingCaption {
            owner,
            text: one_line,
        })
    }
}

/// The caption a delegate call shows while its fleet runs (gh #409 §4.4):
/// the single task's text or the worker count, plus the live interrupt-key
/// hint when one is bound.
#[must_use]
pub(crate) fn delegate_caption(arguments: &str, interrupt_key: &str) -> String {
    let args: serde_json::Value =
        serde_json::from_str(arguments).unwrap_or(serde_json::Value::Null);
    let task = args
        .get("task")
        .and_then(serde_json::Value::as_str)
        .map(str::trim)
        .filter(|task| !task.is_empty());
    let count = ["tasks", "chain"].into_iter().find_map(|field| {
        args.get(field)
            .and_then(serde_json::Value::as_array)
            .map(Vec::len)
    });
    let subject = match (task, count) {
        (Some(task), _) => format!("delegating: {}", task.chars().take(80).collect::<String>()),
        (None, Some(1)) => "delegating a worker".to_string(),
        (None, Some(n)) => format!("delegating {n} workers"),
        (None, None) => "delegating a worker".to_string(),
    };
    let key = interrupt_key.trim();
    if key.is_empty() {
        subject
    } else {
        format!("{subject} ({key} to interrupt)")
    }
}

impl Chat {
    /// Override the status row's `Working` label for `owner` (gh #409 §4.4).
    ///
    /// The host owns this surface: extensions answer the pulled `status-line`
    /// region instead of pushing a caption. The caption shows only on the
    /// `Working` row and is restored to the ordinary label when `owner` ends
    /// or [`Self::clear_working_caption`] is called; restore reads the live
    /// state and theme freshly.
    pub fn set_working_caption(&mut self, owner: CaptionOwner, text: &str) {
        self.separator.set_caption(WorkingCaption::new(owner, text));
    }

    /// Remove the working-caption override immediately (gh #409 §4.4): the
    /// next frame shows the ordinary label for the current state.
    pub fn clear_working_caption(&mut self) {
        self.separator.clear_caption();
    }
}

/// Which kind of work the agent is doing (gh #369). All three map to
/// `working`, but the distinction is what lets a caller/tests name the
/// source, and it documents that compaction and shell runs are work.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WorkKind {
    /// Nothing running.
    Idle,
    /// A submitted turn (generation or a tool).
    Turn,
    /// A background `/compact` summarization.
    Compact,
    /// An inline `!`/`!!` shell command.
    Shell,
}

impl WorkKind {
    /// Whether anything is running.
    #[must_use]
    pub fn is_working(self) -> bool {
        !matches!(self, WorkKind::Idle)
    }
}

/// Classify what is running, with a turn outranking a concurrent compaction
/// (both read `working`; the turn is what the user is watching).
#[must_use]
pub fn work_state(turn_running: bool, compacting: bool, shell_running: bool) -> WorkKind {
    if turn_running {
        WorkKind::Turn
    } else if compacting {
        WorkKind::Compact
    } else if shell_running {
        WorkKind::Shell
    } else {
        WorkKind::Idle
    }
}

/// Whether a modal waits for the user: any open prompt, picker,
/// confirm, dialog, panel modal, background login step, or the extension
/// install-consent prompt (gh #369). Each clause is named in
/// [`BLOCKED_MODALS`].
pub fn world_blocked(chat: &Chat) -> bool {
    worlds(chat).iter().any(|(_, open)| *open)
}

/// One `(name, open)` row per entry in [`BLOCKED_MODALS`], in table order.
///
/// The table drives the loop, so a modal added to the vocabulary without a
/// reader here is caught by `every_blocked_modal_has_a_reader` rather than
/// silently not counting. Each arm reads one field of the chat state.
#[must_use]
pub fn worlds(chat: &Chat) -> Vec<(&'static str, bool)> {
    BLOCKED_MODALS
        .iter()
        .map(|&name| {
            let open = match name {
                "permission" => chat.world.overlays.has::<PermissionModal>(),
                "secret" => chat.world.overlays.has::<SecretPrompt>(),
                "picker" => chat.world.overlays.has::<PickerPrompt>(),
                "grant" => chat.world.overlays.has::<GrantPrompt>(),
                "switch_confirm" => chat.world.overlays.has::<SwitchPrompt>(),
                "command_confirm" => chat.world.overlays.has::<CommandConfirm>(),
                "bug_review" => chat.world.overlays.has::<BugReview>(),
                "dialog" => chat.world.overlays.has::<DialogModal>(),
                "modal_open" => chat.world.overlays.has::<ExtensionModal>(),
                "login_waiting" => chat.world.overlays.has::<String>(),
                "install_consent" => chat.world.overlays.has::<InstallConsent>(),
                // Unreachable while the table and this match agree, which a
                // test enforces; an unknown name reads as "not open" so a
                // future addition cannot panic a render.
                _ => false,
            };
            (name, open)
        })
        .collect()
}

/// The badge state for this frame: blocked beats working beats resting.
pub fn badge_state(blocked: bool, working: bool, last_ok: Option<bool>) -> ProgramState {
    if blocked {
        ProgramState::Blocked
    } else if working {
        ProgramState::Working
    } else {
        match last_ok {
            Some(true) => ProgramState::Done,
            Some(false) => ProgramState::Error,
            None => ProgramState::Idle,
        }
    }
}

/// Mirror the lifecycle to the tab badge, emitting on change only.
/// `last` is the previously reported state and updates in place.
///
/// Gh #369: `working` is the unified condition, so a background `/compact`
/// and a `!`/`!!` run badge `working` like a turn does.
pub fn sync_badge(
    chat: &Chat,
    working: bool,
    last_ok: Option<bool>,
    last: &mut Option<ProgramState>,
    terminal: &mut dyn Terminal,
) {
    let state = badge_state(world_blocked(chat), working, last_ok);
    if *last != Some(state) {
        terminal.set_program_status(state);
        *last = Some(state);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // Verifies: gh #213 - blocked beats running beats resting.
    #[test]
    fn badge_precedence_is_blocked_running_resting() {
        assert_eq!(badge_state(true, true, Some(true)), ProgramState::Blocked);
        assert_eq!(badge_state(false, true, Some(true)), ProgramState::Working);
        assert_eq!(badge_state(false, false, Some(true)), ProgramState::Done);
        assert_eq!(badge_state(false, false, Some(false)), ProgramState::Error);
        assert_eq!(badge_state(false, false, None), ProgramState::Idle);
    }

    // Verifies: gh #369 - the unified "the agent is busy" condition. A
    // background `/compact` and a `!`/`!!` shell run are work the user
    // started and is waiting on, so a tab bar must badge them `working` too;
    // before this, only a turn did.
    #[test]
    fn compaction_and_shell_runs_count_as_working() {
        assert_eq!(work_state(true, false, false), WorkKind::Turn);
        assert_eq!(work_state(false, true, false), WorkKind::Compact);
        assert_eq!(work_state(false, false, true), WorkKind::Shell);
        assert_eq!(work_state(false, false, false), WorkKind::Idle);
        // Blocked is decided separately and outranks all of these.
        assert_eq!(badge_state(true, true, None), ProgramState::Blocked);
    }

    // Verifies: gh #369 - a turn outranks a concurrent compaction for the
    // badge, because both map to `working` and the turn is the thing the
    // user is actually watching.
    #[test]
    fn a_turn_outranks_a_concurrent_compaction() {
        assert_eq!(work_state(true, true, true), WorkKind::Turn);
    }

    // Verifies: gh #369 - the extension install-consent modal is a wait on
    // the user, so the tab must badge `blocked`. It was the one modal the
    // `world_blocked` list omitted, which is why an install prompt in
    // another window looked like the agent was still working.
    #[test]
    fn install_consent_counts_as_blocked() {
        assert!(
            BLOCKED_MODALS.contains(&"install_consent"),
            "the vocabulary names the install-consent modal"
        );
        // Behavioural, not just vocabulary: open the modal and assert the
        // badge rule sees it. This is what the issue's gap 3 is about - an
        // install prompt in another window read as "still working".
        let mut chat = crate::run::tests::chat();
        assert!(!world_blocked(&chat), "nothing open, nothing blocked");
        chat.world.overlays.set(crate::chat_hub::InstallConsent {
            name: "demo".to_string(),
            version: "1.0.0".to_string(),
            publisher: "Official (misaalanshori/lca)".to_string(),
            source_url: String::new(),
            artifact_ref: String::new(),
            capabilities: Vec::new(),
        });
        assert!(
            world_blocked(&chat),
            "the install-consent modal waits on the user"
        );
        assert_eq!(
            badge_state(world_blocked(&chat), true, None),
            ProgramState::Blocked,
            "and it outranks a running turn"
        );
    }

    // Verifies: gh #369 - opening the extension install-consent modal reports
    // OSC 7501 `blocked` (raw bytes), outranking a running turn's `working`.
    #[test]
    fn an_install_consent_modal_reports_blocked() {
        let mut chat = crate::run::tests::chat();
        chat.turn_running = true;
        chat.world.overlays.set(InstallConsent {
            name: "demo".to_string(),
            version: "1.0.0".to_string(),
            publisher: "Official (misaalanshori/lca)".to_string(),
            source_url: String::new(),
            artifact_ref: String::new(),
            capabilities: Vec::new(),
        });
        let mut term = lca_tui::engine::terminal::FakeTerminal::new(80, 24);
        let mut last = None;
        sync_badge(&chat, true, None, &mut last, &mut term);
        assert_eq!(
            term.take_output(),
            "\x1b]7501;state=blocked:app=lca\x1b\\",
            "the consent prompt is a wait on the user and outranks working"
        );
        assert_eq!(last, Some(ProgramState::Blocked));
    }

    // Verifies: gh #369 - the table is the single source. Every name in it
    // has a reader in `worlds`, so adding a modal to the vocabulary without
    // wiring it fails here instead of silently never counting as blocked.
    // Pinned at the source level because a "no arm matched" case is
    // indistinguishable from "the modal is closed" at runtime.
    #[test]
    fn every_blocked_modal_has_a_reader() {
        let source = include_str!("status.rs");
        for modal in BLOCKED_MODALS {
            assert!(
                source.contains(&format!("\"{modal}\" =>")),
                "`{modal}` is in BLOCKED_MODALS but has no reader in `worlds`"
            );
        }
    }

    fn rendered_rows(chat: &mut Chat) -> String {
        chat.viewport(100, 40, 0)
            .iter()
            .map(|row| lca_tui::engine::text::strip_terminal_sequences(row))
            .collect::<Vec<_>>()
            .join("\n")
    }

    // Verifies: gh #409 §4.4 - a caption shows in the status row while the
    // turn is live, is gone when the turn ends, and the next turn's status is
    // the ordinary `Working` again. Both halves on rendered rows.
    #[test]
    fn a_turn_caption_shows_while_the_turn_is_live_and_restores_on_end() {
        let mut chat = crate::run::tests::chat();
        chat.begin_turn(Default::default());
        chat.set_working_caption(
            CaptionOwner::Turn,
            "Auditing OAuth flow… (esc to interrupt)",
        );
        let live = rendered_rows(&mut chat);
        assert!(
            live.contains("── ⠋ Auditing OAuth flow… (esc to interrupt) ─"),
            "the caption replaces the working label while the turn is live:\n{live}"
        );
        assert!(
            !live.contains("⠋ Working"),
            "and the default label is not painted beside it:\n{live}"
        );

        chat.on_turn_event(lca_protocol::TurnEvent::TurnEnded {
            status: lca_protocol::TurnStatus::Ok,
            stop_reason: lca_protocol::StopReason::Stop,
        });
        let ended = rendered_rows(&mut chat);
        assert!(
            !ended.contains("Auditing OAuth"),
            "the turn's end auto-restores the caption away:\n{ended}"
        );

        chat.begin_turn(Default::default());
        let next = rendered_rows(&mut chat);
        assert!(
            next.contains("⠋ Working"),
            "the next turn's status is the ordinary one:\n{next}"
        );
        assert!(
            !next.contains("Auditing OAuth"),
            "the previous turn's caption did not leak into it:\n{next}"
        );
    }

    // Verifies: gh #409 §4.4 - an explicit clear restores the ordinary label
    // on the next frame, without waiting for the turn to end.
    #[test]
    fn an_explicit_clear_restores_the_status_immediately() {
        let mut chat = crate::run::tests::chat();
        chat.begin_turn(Default::default());
        chat.set_working_caption(CaptionOwner::Turn, "Auditing OAuth flow…");
        assert!(
            rendered_rows(&mut chat).contains("Auditing OAuth flow…"),
            "the caption is visible before the clear"
        );
        chat.clear_working_caption();
        let rows = rendered_rows(&mut chat);
        assert!(
            rows.contains("⠋ Working"),
            "the ordinary working label returns immediately:\n{rows}"
        );
        assert!(
            !rows.contains("Auditing OAuth flow…"),
            "the override is gone:\n{rows}"
        );
    }

    // Verifies: gh #409 §4.4 - a fleet-owned caption ends when the fleet's
    // delegate call ends, while the turn keeps running; the status returns to
    // the ordinary `Working` label instead of lingering on the turn.
    #[test]
    fn a_caption_set_during_a_fleet_does_not_survive_the_fleets_end() {
        let mut options = crate::run::tests::options();
        let shared: lca_protocol::fleet::SharedFleet =
            std::sync::Arc::new(std::sync::Mutex::new(lca_protocol::fleet::Fleet::new()));
        options.fleet = Some(shared.clone());
        let mut chat = Chat::new(
            options,
            std::sync::Arc::new(lca_tui::engine::keybindings::KeybindingsManager::new()),
        );
        chat.begin_turn(Default::default());
        {
            let mut fleet = lca_protocol::fleet::lock(&shared);
            fleet.start_worker(lca_protocol::fleet::FleetWorker::new(
                "call-delegate",
                "scout",
                "inspect the auth path",
                None,
                None,
            ));
        }
        chat.set_working_caption(
            CaptionOwner::Fleet,
            "Auditing OAuth flow… (esc to interrupt)",
        );
        assert!(
            rendered_rows(&mut chat).contains("Auditing OAuth flow… (esc to interrupt)"),
            "the caption shows while the fleet runs"
        );

        chat.on_turn_event(lca_protocol::TurnEvent::ToolFinished(
            lca_protocol::ToolResult::ok("call-delegate", "child finished"),
        ));
        let after = rendered_rows(&mut chat);
        assert!(
            !after.contains("Auditing OAuth flow"),
            "the fleet's end clears its caption:\n{after}"
        );
        assert!(
            after.contains("⠋ Working"),
            "the turn's ordinary status is back:\n{after}"
        );
    }
}
