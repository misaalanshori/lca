//! The modal and prompt state: what the interface is currently asking, and
//! where the answer goes.
//!
//! Split out of `state.rs` at gate 11's 1,200-line ceiling (gh #574) - the
//! second seam the brief named. These are the structs that describe a screen
//! waiting on a person (`/login`'s secret, picker and grant prompts, the
//! permission and dialog modals, the `/bug` review, the switch prompt) plus
//! the login-history line a finished step leaves behind. They are grouped
//! because they share one sentence: "a worker is blocked on an answer".
//!
//! Every public path is preserved by a re-export from `state.rs`, so
//! `lca_ui::state::PermissionModal` and the crate-root re-export resolve
//! exactly as before; what moved is the definition, not the name.

use std::sync::mpsc::SyncSender;

use crate::state::{BugResolve, PickerOption};

/// A single-line prompt (the `/login` flow).
pub struct SecretPrompt {
    /// The provider the value belongs to.
    pub provider: String,
    /// What the user is being asked for.
    pub label: String,
    /// The characters typed so far - rendered masked when [`Self::masked`],
    /// never logged.
    pub input: String,
    /// Asterisks instead of the typed characters.
    pub masked: bool,
}

/// A finished login step, kept so the flow reads as a transcript (gh #398
/// gap 2).
///
/// [`Self::Answer`] is the only variant that can carry something the user typed,
/// and its value is already redacted where the step declared itself a secret -
/// `login_step`'s recorder is the sole construction path, so a secret cannot
/// reach the screen by being appended.
pub enum LoginHistoryEntry {
    /// A step that showed something and was not answered: the sign-in URL's
    /// page, the device code, a `waiting…` line the provider has moved past.
    Message(String),
    /// A step the user answered. `value` is what to show - the typed text, or
    /// asterisks when [`SecretPrompt::masked`] was set.
    Answer {
        /// The question this answered.
        prompt: String,
        /// What to show as the user's input.
        value: String,
        /// The answer in the clear, kept only for a step that was **not**
        /// masked. A masked step stores `None`, so the secret does not survive
        /// anywhere in the interface once the field is gone.
        plain: Option<String>,
    },
}

/// The open list picker (the `/login` flow).
pub struct PickerPrompt {
    /// The choices, in order.
    pub options: Vec<PickerOption>,
    /// Which row the cursor is on.
    pub selected: usize,
}

/// A yes/no confirm for an ad hoc `net` grant the login flow offers.
pub struct GrantPrompt {
    /// The provider whose endpoint this is.
    pub provider: String,
    /// The exact host being added.
    pub host: String,
    /// The consent text naming the host.
    pub prompt: String,
}

/// The reporter's answers to the two `/bug` questions (gh #411).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BugDescription {
    /// The answer to "What happened?".
    pub what_happened: String,
    /// The answer to "What did you expect?".
    pub expected: String,
}

/// A staged `/bug` bundle waiting for the user to inspect and confirm (gh #411
/// gap 2).
///
/// The inspection is the **gate**: nothing is zipped until this is answered, and
/// cancelling removes the staging directory. Holding the plan here means the
/// screen, the confirm, and the cancel all read one already-built artifact, so
/// showing the user what they are about to share costs no extra I/O - and it
/// cannot drift from what actually gets written.
#[derive(Clone)]
pub struct BugInspection {
    /// What the user is about to share: file list with sizes, the staged path,
    /// the record count and the scrub summary. Rendered by the host from the
    /// staged plan, so the screen costs no I/O and cannot drift from what will
    /// be written.
    pub inspection: String,
    /// Where the zip will land, to name it after the write.
    pub destination: String,
    /// A handle the host gave us: `true` writes the bundle and returns the
    /// notice, `false` discards it. The UI owns no zip logic and never sees a
    /// secret - it holds a string and a decision.
    pub resolve: BugResolve,
}

/// One step of the interactive `/bug` flow (gh #411).
pub enum BugStep {
    /// Ask "What happened?" in a plain single-line field.
    WhatHappened,
    /// Ask "What did you expect?" in a plain single-line field.
    Expected,
    /// Offer the transcript or the model-summary alternative.
    ChooseMode,
    /// A model-generated summary is being written on the host's worker.
    Summarizing,
    /// Show the staged bundle and wait for the confirm/cancel key.
    Inspecting(BugInspection),
}

/// The `/bug` flow overlay: description inputs, the transcript/summary choice,
/// the background-summary wait, and the inspection gate (gh #411).
///
/// One surface rather than separate overlays, so every step keeps the answers the
/// reporter already typed and a single `Escape` ladder cancels the whole flow
/// without leaving a staged copy behind.
pub struct BugReview {
    /// Where the flow is now.
    pub step: BugStep,
    /// The answer to "What happened?" so far.
    pub what_happened: String,
    /// The answer to "What did you expect?" so far.
    pub expected: String,
    /// The last summary refusal/failure, shown on the mode screen next to the
    /// remedy (never a silent fallback to sending the transcript).
    pub error: Option<String>,
}

impl BugReview {
    /// A fresh flow at the first question, with both answers empty.
    pub fn describe() -> BugReview {
        BugReview {
            step: BugStep::WhatHappened,
            what_happened: String::new(),
            expected: String::new(),
            error: None,
        }
    }

    /// The flow stopped at a staged bundle's inspection gate.
    pub fn inspecting(inspection: BugInspection) -> BugReview {
        BugReview {
            step: BugStep::Inspecting(inspection),
            what_happened: String::new(),
            expected: String::new(),
            error: None,
        }
    }

    /// The answers collected so far, for the host seam.
    pub fn description(&self) -> BugDescription {
        BugDescription {
            what_happened: self.what_happened.clone(),
            expected: self.expected.clone(),
        }
    }
}

/// The `/tree` branch-back code choice (gh #394 AC4): when selecting an older
/// row would move the conversation back, ask whether files should be restored
/// to the state before that turn or kept as they are.
pub struct BranchChoice {
    /// The record the branch lands on (also used to check `branch_here`).
    pub record_id: String,
    /// The 1-based turn number of that record; `to-turn <N>` restores before it.
    pub turn: u32,
    /// Why restore code is unavailable for this row (gh #676), when the
    /// extension's retention check named it; `None` means restore is offered.
    pub restore_unavailable: Option<String>,
    /// The highlighted option (0 = restore code, 1 = keep files).
    pub selected: usize,
}

/// A yes/no confirm for switching to a freshly signed-in provider.
pub struct SwitchPrompt {
    /// The provider just signed in to.
    pub provider: String,
    /// The question naming it.
    pub prompt: String,
}

/// A command's `confirm` gate, while it waits (gh #123).
///
/// The command returned an ordered plan and the host met a `confirm`: the rest
/// of the plan is **here**, not in the guest, because the guest has already
/// returned. `y` runs it, `n` drops it, and either way the command is done.
pub struct CommandConfirm {
    /// The question the command asked.
    pub prompt: String,
    /// The effects after the gate, in order. Empty when the command confirmed
    /// and then had nothing left to do, which is legal.
    pub rest: Vec<lca_protocol::CommandEffect>,
}

/// A worker asking a host-rendered question (gh #124): the question
/// plus where the answer goes. The TUI loop drains these and opens
/// native chrome; headless answers the denied values without asking.
#[derive(Debug)]
pub struct DialogExchange {
    /// The question.
    pub dialog: lca_protocol::UiDialog,
    /// Where the answer goes.
    pub respond: SyncSender<lca_protocol::DialogAnswer>,
}

/// The open dialog modal: the exchange plus per-kind UI state (the
/// select filter and highlight, the input buffer).
#[derive(Debug)]
pub struct DialogModal {
    /// The waiting worker.
    pub exchange: DialogExchange,
    /// The select filter text.
    pub query: String,
    /// The select matches (indices into the options).
    pub matches: Vec<usize>,
    /// The select highlight (an index into `matches`).
    pub selected: usize,
    /// The input buffer.
    pub input: String,
    /// The open questionnaire's per-tab state (gh #407), when the dialog is
    /// one. `None` for every other dialog kind.
    pub questionnaire: Option<crate::chat_questionnaire::Questionnaire>,
    /// The open multi-line editor (gh #407 §4.2), when the dialog is one. The
    /// app's own [`lca_tui::widgets::Editor`] in a mode - not a `String` - so
    /// the kill ring, undo and paste are the composer's code, and a mode switch
    /// keeps them because nothing is rebuilt.
    pub(crate) modal_editor: Option<crate::chat_modal_editor::ModalEditor>,
}

/// The permission modal: what is being asked, and how to answer.
pub struct PermissionModal {
    /// The exact command or path (FR-UI-4).
    pub action: String,
    /// Whether the question is about an extension's public website request
    /// (gh #777); only then do the two "all public sites" lines and keys appear.
    pub public_site: bool,
    /// The worker waiting for the decision, when live.
    pub respond: Option<SyncSender<lca_permissions::Decision>>,
    /// How much of the auto-approve countdown is **left** (FR-UI-18), if one is
    /// running.
    ///
    /// Gh #636 §3 made this a remaining duration rather than the wall-clock
    /// deadline it used to be, because the deadline charged time the countdown
    /// was not on screen: a question hidden behind a picker, or one the user
    /// left sitting while `$EDITOR` owned the terminal, expired on schedule and
    /// answered `once` for them. Time now passes only on a tick where this modal
    /// is the **visible top surface** (`counts_down`), so a hidden or
    /// handed-off question resumes where it stopped. Any key cancels it - except
    /// the cancel chord, which aborts the question and cancels its turn instead
    /// (gh #407 §4.4's abort is the third input, and it answers denied).
    pub remaining_auto_approve: Option<std::time::Duration>,
    /// When the countdown last charged for time, so a tick bills only the time
    /// it covers - and at most one loop step of it (see `tick_permission`), so a
    /// blocked loop cannot spend the countdown while the question is invisible.
    pub countdown_seen: Option<std::time::Instant>,
    /// When the **asker** stops waiting (gh #634), if any: the caller's own
    /// deadline, past which it has already refused and no longer reads an answer.
    /// The modal is then withdrawn unanswered rather than left on screen - a
    /// question whose asker is gone can neither be answered nor auto-approved
    /// into anything.
    pub ask_deadline: Option<std::time::Instant>,
}

impl PermissionModal {
    /// Whether this question's countdown is currently running: a countdown
    /// exists and the modal is the **visible top surface**.
    ///
    /// The one predicate the tick and the painter share, so the seconds the
    /// reader sees and the seconds that pass cannot disagree (gh #636 §3).
    pub(crate) fn counts_down(&self, top: Option<crate::overlays::OverlayKind>) -> bool {
        self.remaining_auto_approve.is_some()
            && top == Some(crate::overlays::OverlayKind::Permission)
    }
}
