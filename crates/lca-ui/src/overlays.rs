//! **One** ordered table of every overlay surface, and the two questions every
//! consumer asks it (gh #636).
//!
//! # Why one table
//!
//! The paint path, the key path and the mouse path each had their own order. They
//! disagreed, and the disagreements were reachable:
//!
//! * the paint table put `resume` (3) above `trust` (8) while the key table put
//!   `trust` (4) above `resume` (8) — so `lca -r` in an untrusted folder **painted
//!   the session list and routed `Enter` to the trust picker**, silently trusting a
//!   repository the user had never been asked about;
//! * the modal table put `modal_open` (10) above `permission` (9) in one order and
//!   below it in the other, so a permission prompt could be answered or hidden by a
//!   surface that was not on top of it;
//! * `Search` was a sibling of the pickers with inverted polarity in the mouse path,
//!   so a click in the composer during a search moved the caret without leaving it.
//!
//! This module states the order **once**, highest last, and derives everything else
//! from it: which surface is on top ([`Chat::top_overlay`]), which `Layer` rung that
//! surface belongs to (`OverlayKind::layer`, which `Chat::layers` feeds to the
//! keyboard owner), and what a tab switch must dismiss
//! (`crate::overlay_registry::close_tab_overlays`).
//!
//! # The order, and why
//!
//! Bottom to top:
//!
//! 1. **`Search`** — a readout of the transcript. It takes keys, but anything the
//!    user does to the composer means "I am done searching", so it sits *below* the
//!    editor's own affordances (the mouse path exits it before typing lands).
//! 2. **The list pickers** — choosers: `trust` first, because it is the one that
//!    guards a security decision and must outrank any list that was opened over it;
//!    then `resume`, `tree`, `grants`, `theme`, `thinking`, `settings`, `model`,
//!    `fork`, `scoped_models`. These are all "pick a row, press Enter".
//! 3. **The panel-shaped pickers** — `wizard`, `install_consent`, `extension_hub`,
//!    `mcp_manager`, `extension_manager`. A task, not a list: it is opened *over* a
//!    chooser and must outrank it.
//! 4. **The modals** — `dialog`, `extension_modal`, `modal_open`, `login_waiting`,
//!    `grant`, `bug_review`, `command_confirm`, `switch_confirm`, then **`secret`**
//!    and **`permission` last**.
//!
//! The top two are the argument the brief asks for: a secret prompt and a permission
//! prompt are the two surfaces a stray keystroke or click must never reach past, so
//! nothing — least of all a flag like `modal_open` — outranks them. `permission` is
//! last because it is the only surface that can *run something* (`Decision::Once`),
//! and `secret` above it would let a masked field steal a keystroke mid-decision.
//!
//! # What this slice does not do
//!
//! The 25 `Option` fields stay where they are (the issue's own §1–§2 asks for the
//! full decomposition into an `OverlayStack`, which is its own change). What is
//! unified here is the **order**, which is the part three consumers disagreed about;
//! a field-based `raises` per kind is the seam that a later `OverlayStack` replaces
//! without touching a single caller.

use crate::chat::Chat;
use crate::layer_stack::Layer;

// The stack and every payload type it can hold, re-exported at the public
// `overlays` module so a caller can name what it asks for:
// `chat.world.overlays.get::<SettingsPicker>()`. The payloads live in private
// modules (the `Chat` surface they belong to); a re-export is what makes them
// nameable without widening those modules or documenting their internals as
// public API (gh #636 slice 3).
pub use crate::chat_config::ConfigManager;
pub use crate::chat_extman::ExtensionManager;
/// A named inline field target for the overlay focus baton (gh #407 slice 9).
pub use crate::chat_focus::Field as FocusField;
pub use crate::chat_hub::{ExtensionHub, InstallConsent};
pub use crate::chat_mcp::McpManager;
pub use crate::chat_pickers::{
    ForkPicker, GrantPicker, ModelPicker, ScopedModelsPicker, SettingsPicker, SteppedWizard,
    ThemePicker, ThinkingPicker, TrustPicker,
};
pub use crate::chat_plan_choice::PlanChoicePicker;
pub use crate::chat_tree::TreePicker;
pub use crate::overlay_stack::{
    ExtensionModal, FocusTarget, Overlay, OverlayPayload, OverlayStack,
};
pub use crate::resume::ResumePicker;
pub use crate::state::{
    BranchChoice, BugReview, CommandConfirm, DialogModal, GrantPrompt, PermissionModal,
    PickerPrompt, SecretPrompt, SwitchPrompt,
};

/// One overlay surface that can sit above the transcript.
///
/// Finer than [`Layer`] on purpose: the rung answers "does this own the keyboard",
/// and the kind answers "which surface, and is it above that one".
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum OverlayKind {
    /// The transcript search readout (FR-UI-12).
    Search,
    /// `/trust` — the folder-trust picker (ADR-0039).
    Trust,
    /// The plan's execute-choice (gh #409 slice 3). A security-shaped decision
    /// like trust: `track`/`clear` stop withholding mutating tools, so no list
    /// opened from it may cover it.
    PlanChoice,
    /// The `/resume` session picker.
    Resume,
    /// The `/tree` branch navigator (FR-UI-16).
    Tree,
    /// The `/grants` view.
    Grants,
    /// The `/theme` picker with live preview.
    Theme,
    /// The `/thinking` level picker.
    Thinking,
    /// The `/settings` selector.
    Settings,
    /// The `/model` picker.
    Model,
    /// The `/fork` message picker.
    Fork,
    /// The `/scoped-models` checklist.
    ScopedModels,
    /// The `/login` list picker: the provider/option chooser (gh #636 slice 3).
    ///
    /// It was storage without a kind before the stack - an `Option` field the
    /// key chain knew and the table did not, so `top_overlay()` answered `None`
    /// while the picker owned the keyboard. The stack needs the kind to give it
    /// a slot, and the table now names it.
    LoginPicker,
    /// The stepped settings wizard (gh #397).
    Wizard,
    /// The install-consent step (gh #227).
    InstallConsent,
    /// The `/extensions` hub.
    ExtensionHub,
    /// The `/mcp` manager, including its sign-in screen.
    McpManager,
    /// The `/ext` manager.
    ExtensionManager,
    /// The `/config` resource manager (gh #397 slice 3).
    ConfigManager,
    /// A host-rendered dialog (gh #124).
    Dialog,
    /// An extension's own modal (capability catalog `ui`).
    ExtensionModal,
    /// The side panel (gh #207). Takes no keys; it is a layer, not a surface.
    Panel,
    /// A login step is running (R4).
    LoginWaiting,
    /// The `/tree` branch-back code-restore choice (gh #394 AC4).
    BranchChoice,
    /// The login ad hoc-grant confirm.
    Grant,
    /// The `/bug` bundle review (gh #411 gap 2).
    BugReview,
    /// A command's `confirm` gate (gh #123).
    CommandConfirm,
    /// The provider-switch confirm (gh #177).
    SwitchConfirm,
    /// The masked secret prompt (`/login`).
    Secret,
    /// The permission prompt. **The top**: see the module docs.
    Permission,
}

/// Where `kind` sits in [`OVERLAYS`]: the one order authority, used by
/// [`OverlayKind`]'s `Ord` so that a `BTreeMap<OverlayKind, _>` (the overlay
/// stack) is ordered by the table **by construction** (gh #636 slice 3).
///
/// A kind missing from the table sorts last here; the table's own row and
/// `raises`' exhaustive match are what refuse a missing variant, so this cannot
/// silently pick an order.
fn rank(kind: OverlayKind) -> usize {
    OVERLAYS
        .iter()
        .position(|candidate| *candidate == kind)
        .unwrap_or(usize::MAX)
}

/// The table is the order, so `Ord` reads it rather than the declaration
/// order (the two disagreed for `Panel`, and a stack keyed by the declaration
/// order would have painted a panel above an extension modal).
impl Ord for OverlayKind {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        rank(*self).cmp(&rank(*other))
    }
}

impl PartialOrd for OverlayKind {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

impl OverlayKind {
    /// The rung this surface belongs to.
    ///
    /// Derived, never second-guessed: `Chat::layers` builds the `LayerStack` by
    /// raising every present kind in table order, so the coarse rungs cannot
    /// contradict the fine ones.
    pub fn layer(self) -> Layer {
        match self {
            OverlayKind::Search => Layer::Search,
            OverlayKind::Panel => Layer::Panel,
            OverlayKind::Dialog
            | OverlayKind::ExtensionModal
            | OverlayKind::LoginWaiting
            | OverlayKind::BranchChoice
            | OverlayKind::Grant
            | OverlayKind::BugReview
            | OverlayKind::CommandConfirm
            | OverlayKind::SwitchConfirm
            | OverlayKind::Secret
            | OverlayKind::Permission => Layer::Modal,
            _ => Layer::Picker,
        }
    }

    /// Whether a pointer event must be **consumed** by this surface, never passed
    /// to the transcript, the composer, a tool card or the tab bar (gh #636 §2).
    ///
    /// Every modal consumes: a click, a right-click (a paste) or a scroll behind a
    /// question is exactly what must not happen. A picker does not need this flag -
    /// its own hit-box decides, and a click outside it is a deliberate dismiss.
    pub fn blocks_the_pointer(self) -> bool {
        self.layer() == Layer::Modal
    }

    /// Whether the surface is a picker-shaped one (a chooser or a task).
    ///
    /// The mouse path needs the distinction: a picker gets hit-tested, a modal is
    /// swallowed whole.
    pub fn is_picker(self) -> bool {
        self.layer() == Layer::Picker
    }
}

/// Every overlay kind, **bottom first**: the index in this table *is* the priority.
///
/// One table, and the only place an order is stated (gh #636 §1). Adding a surface
/// means adding a variant here and a line in `raises`; a row
/// (`every_overlay_kind_is_in_the_table`) fails if the table and the variants
/// disagree.
pub const OVERLAYS: &[OverlayKind] = &[
    OverlayKind::Search,
    OverlayKind::Panel,
    OverlayKind::Trust,
    OverlayKind::PlanChoice,
    OverlayKind::Resume,
    OverlayKind::Tree,
    OverlayKind::Grants,
    OverlayKind::Theme,
    OverlayKind::Thinking,
    OverlayKind::Settings,
    OverlayKind::Model,
    OverlayKind::Fork,
    OverlayKind::ScopedModels,
    OverlayKind::LoginPicker,
    OverlayKind::Wizard,
    OverlayKind::InstallConsent,
    OverlayKind::ExtensionHub,
    OverlayKind::McpManager,
    OverlayKind::ExtensionManager,
    OverlayKind::ConfigManager,
    OverlayKind::Dialog,
    OverlayKind::ExtensionModal,
    OverlayKind::LoginWaiting,
    OverlayKind::BranchChoice,
    OverlayKind::Grant,
    OverlayKind::BugReview,
    OverlayKind::CommandConfirm,
    OverlayKind::SwitchConfirm,
    OverlayKind::Secret,
    OverlayKind::Permission,
];

/// Whether `kind`'s field is set on this chat.
///
/// The one place the field names meet the table. Every consumer asks this (through
/// [`Chat::top_overlay`]) rather than testing a field itself, which is what makes
/// "paint, keys and pointer agree" a property of the design instead of a habit.
pub(crate) fn raises(chat: &Chat, kind: OverlayKind) -> bool {
    match kind {
        OverlayKind::Search => chat.search.is_some(),
        OverlayKind::Panel => chat.world.panel_open,
        OverlayKind::Trust => chat.world.overlays.has::<TrustPicker>(),
        OverlayKind::PlanChoice => chat.world.overlays.has::<PlanChoicePicker>(),
        OverlayKind::Resume => chat.world.overlays.has::<ResumePicker>(),
        OverlayKind::Tree => chat.world.overlays.has::<TreePicker>(),
        OverlayKind::Grants => chat.world.overlays.has::<GrantPicker>(),
        OverlayKind::Theme => chat.world.overlays.has::<ThemePicker>(),
        OverlayKind::Thinking => chat.world.overlays.has::<ThinkingPicker>(),
        OverlayKind::Settings => chat.world.overlays.has::<SettingsPicker>(),
        OverlayKind::Model => chat.world.overlays.has::<ModelPicker>(),
        OverlayKind::Fork => chat.world.overlays.has::<ForkPicker>(),
        OverlayKind::ScopedModels => chat.world.overlays.has::<ScopedModelsPicker>(),
        OverlayKind::LoginPicker => chat.world.overlays.has::<PickerPrompt>(),
        OverlayKind::Wizard => chat.world.overlays.has::<SteppedWizard>(),
        OverlayKind::InstallConsent => chat.world.overlays.has::<InstallConsent>(),
        OverlayKind::ExtensionHub => chat.world.overlays.has::<ExtensionHub>(),
        OverlayKind::McpManager => chat.world.overlays.has::<McpManager>(),
        OverlayKind::ExtensionManager => chat.world.overlays.has::<ExtensionManager>(),
        OverlayKind::ConfigManager => chat
            .world
            .overlays
            .has::<crate::chat_config::ConfigManager>(),
        OverlayKind::Dialog => chat.world.overlays.has::<DialogModal>(),
        OverlayKind::ExtensionModal => chat.world.overlays.has::<ExtensionModal>(),
        OverlayKind::LoginWaiting => chat.world.overlays.has::<String>(),
        OverlayKind::BranchChoice => chat.world.overlays.has::<BranchChoice>(),
        OverlayKind::Grant => chat.world.overlays.has::<GrantPrompt>(),
        OverlayKind::BugReview => chat.world.overlays.has::<BugReview>(),
        OverlayKind::CommandConfirm => chat.world.overlays.has::<CommandConfirm>(),
        OverlayKind::SwitchConfirm => chat.world.overlays.has::<SwitchPrompt>(),
        OverlayKind::Secret => chat.world.overlays.has::<SecretPrompt>(),
        OverlayKind::Permission => chat.world.overlays.has::<PermissionModal>(),
    }
}

/// Every surface an **abort** completes, highest first (gh #407 §4.4).
///
/// An abort is the third input a question's deadline gained. #636 slice 2 gave the
/// countdown two inputs - the user's answer, and the clock - and this is the one
/// they cannot express: a **signal** from whatever owns the question saying nobody
/// is waiting any more. The trigger is never the question's own key (that is an
/// answer); it is the turn being cancelled, or the session going away.
///
/// The two surfaces here are the ones a worker **blocks** on, which is why an abort
/// is a decision rather than a courtesy:
///
/// * the permission prompt answers `Decision::Denied` - never `AutoOnce`, so a
///   question aborted by a cancelled turn cannot reach the session log as an
///   approval nobody gave. That is the rule this list exists for;
/// * a host dialog answers [`UiDialog::denied`](lca_protocol::UiDialog::denied) -
///   the value its own `Escape` gives, so the extension sees the same dismissal an
///   unanswered question has everywhere else.
///
/// Deliberately not here: the MCP sign-in screen. It carries no countdown and no
/// turn-owned worker (the user starts it from `/mcp`), so its abort is its own
/// `Escape`, which already runs `finish(Dismissed)` **and** the host's sign-in
/// canceller - a turn cancel must not close a flow the turn never opened.
pub(crate) const ABORTS: &[OverlayKind] = &[OverlayKind::Permission, OverlayKind::Dialog];

/// Abort every question somebody stopped waiting for (gh #407 §4.4): one entry
/// point, so a new completion trigger cannot answer one surface and forget another.
///
/// It is [`finish`] with [`Finish::Dismissed`] for each kind in [`ABORTS`], highest
/// first - the order the shutdown already used, so a surface that covered another
/// is disposed before the one underneath. `true` means at least one was still up;
/// a second abort in the same tick is a no-op, because the claim is the `take`.
pub(crate) fn abort(chat: &mut Chat) -> bool {
    let mut aborted = false;
    for kind in ABORTS {
        aborted |= finish(chat, *kind, Finish::Dismissed);
    }
    aborted
}

/// Dismiss one overlay **through its own handler** (gh #636 §3).
///
/// Clearing a field with `= None` is not closing a surface: the three leaks the
/// issue names were all a skipped callback behind an assignment —
///
/// * `bug_review = None` skipped `(review.resolve)(false)`, leaving the staged
///   `/bug` bundle in the temp directory;
/// * `mcp_manager = None` skipped `mcp_cancel_sign_in`, orphaning an OAuth listener
///   so the next sign-in answered into the old channel;
/// * `login_waiting/picker/secret/grant = None` skipped `cancel_login` and
///   `end_login`, leaving `world.auth_url` set - which hijacks `Ctrl+X` copy in
///   **every other tab**;
///
/// and two more found in the same place: a previewed theme stayed applied, and a
/// permission prompt was dropped without answering its waiting worker.
///
/// One function, dispatched by kind, so a tab switch runs the same cleanup the
/// user's own dismiss would. It is idempotent: dismissing a surface that is not up
/// is a no-op.
pub(crate) fn dismiss(chat: &mut Chat, kind: OverlayKind) {
    let _ = finish(chat, kind, Finish::Dismissed);
}

/// What a surface's waiter is told when no human answered (gh #407 §4.6).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Finish {
    /// The user dismissed it: Escape, a tab switch, a teardown. The answer is the
    /// denied value - the same one `escape` gives at the surface itself.
    Dismissed,
    /// The interface's auto-approve countdown answered for them (FR-UI-18). Only
    /// a permission prompt has a countdown, and only its record may say so.
    AutoApproved,
}

/// Complete one surface **once**: claim it, dispose the things it owns, resolve
/// whoever waits.
///
/// # The contract
///
/// Three completion triggers race in this tree - the user's `Escape`, the
/// permission countdown, and a teardown (a tab switch, `/reload`, a handoff) -
/// and two rules follow from that:
///
/// 1. **The claim is the `take`.** The first caller takes the payload out of the
///    stack; every later caller finds nothing and does nothing. `Ok(false)` says
///    "it was already gone", which is a *fact a caller can act on*, not an error:
///    a fetch that lands after the modal closed must not reopen it.
/// 2. **Dispose before resolve.** Whatever the surface owns - a previewed theme,
///    an MCP sign-in listener, a login trail, the extension's own rendered tree -
///    is torn down **before** the waiting worker is answered, so nothing can
///    render into a surface that has already been resolved away.
///
/// The order is a sequence in this one function, which is why it is pinned by a
/// row that reads it: the alternative (a resolve that then feeds a render) is
/// invisible from outside until a child paints into a dropped box.
pub(crate) fn finish(chat: &mut Chat, kind: OverlayKind, why: Finish) -> bool {
    // The claim, recorded before anything is taken: "was this surface up" cannot
    // be asked afterwards, because the match below is what empties its slot.
    let was_up = raises(chat, kind);
    match kind {
        OverlayKind::BugReview => {
            if let Some(review) = chat.world.overlays.take::<BugReview>() {
                // The flow's own abort ladder: an inspecting gate answers
                // `resolve(false)` so the host removes the staging directory; a
                // summary wait cancels its worker; the input steps have nothing on
                // disk. A silent drop was the leak gh #636 §3 fixed.
                chat.abort_bug_review(review);
            }
        }
        OverlayKind::McpManager => {
            // A sign-in screen mid-flow owns a listener; leaving it running makes
            // the next sign-in answer into this one's channel.
            let signing_in =
                chat.world
                    .overlays
                    .get::<McpManager>()
                    .and_then(|manager| match &manager.screen {
                        crate::chat_mcp::McpScreen::SignIn { server, .. } => Some(server.clone()),
                        _ => None,
                    });
            if let Some(server) = signing_in
                && let Some(cancel) = chat.world.options.hooks.mcp_cancel_sign_in.clone()
            {
                cancel(&server);
            }
            chat.world.overlays.clear::<McpManager>();
        }
        OverlayKind::Secret
        | OverlayKind::Grant
        | OverlayKind::LoginWaiting
        | OverlayKind::SwitchConfirm
        | OverlayKind::LoginPicker => {
            end_login(chat);
        }
        OverlayKind::Theme => {
            // A preview is not a choice: closing the picker puts the previous
            // theme back, exactly as `escape` does.
            if let Some(picker) = chat.world.overlays.take::<ThemePicker>() {
                chat.set_theme(&picker.original);
            }
        }
        OverlayKind::Permission => {
            // A background tab's tool call is waiting on this answer. Dropping the
            // modal without one left the worker blocked until its timeout; a deny is
            // the safe answer and the one the modal's own `escape` gives. The
            // countdown passes `AutoApproved`, and the record names it (gh #636 §3).
            if let Some(mut modal) = chat.world.overlays.take::<PermissionModal>()
                && let Some(respond) = modal.respond.take()
            {
                let decision = match why {
                    Finish::Dismissed => lca_permissions::Decision::Denied,
                    Finish::AutoApproved => lca_permissions::Decision::AutoOnce,
                };
                let _ = respond.send(decision);
            }
        }
        OverlayKind::Dialog => {
            // Gh #407 §4.6: a dismissed host dialog **answers** its worker, with
            // the denied value the dialog's own `escape` would give. Clearing the
            // field alone left the answer to the sender's drop, which is the same
            // value by accident rather than by decision - and it left the
            // extension's `ask` waiting on a disconnect to notice.
            if let Some(modal) = chat.world.overlays.take::<DialogModal>() {
                let answer = modal.exchange.dialog.denied();
                let _ = modal.exchange.respond.send(answer);
            }
        }
        OverlayKind::ExtensionModal => {
            // Gh #407 §4.6: the extension owns this surface's body, so closing it
            // must **tell the guest** before the frame goes - its own cleanup (a
            // timer, a subscription, a child view) runs on the cancel, and a
            // render arriving afterwards would paint into a dropped box.
            if chat.world.overlays.has::<ExtensionModal>() {
                if let Some(interactor) = chat.world.options.ui_events.clone() {
                    let _ = interactor("modal", &lca_protocol::UiInput::Cancel);
                }
                chat.world.overlays.clear::<ExtensionModal>();
            }
        }
        OverlayKind::CommandConfirm => {
            chat.world.overlays.clear::<CommandConfirm>();
        }
        OverlayKind::BranchChoice => {
            chat.world.overlays.clear::<BranchChoice>();
        }
        OverlayKind::Search => chat.close_search(),
        OverlayKind::Panel => chat.world.panel_open = false,
        OverlayKind::Trust => {
            chat.world.overlays.clear::<TrustPicker>();
        }
        // A teardown of the dialog is a dismissal, and a dismissal is `stay`:
        // the phase does not change here (a tab switch must not execute a
        // plan), which is exactly what "the safe answer does nothing" means.
        OverlayKind::PlanChoice => {
            chat.world.overlays.clear::<PlanChoicePicker>();
        }
        OverlayKind::Resume => {
            chat.world.overlays.clear::<ResumePicker>();
        }
        OverlayKind::Tree => {
            chat.world.overlays.clear::<TreePicker>();
        }
        OverlayKind::Grants => {
            chat.world.overlays.clear::<GrantPicker>();
        }
        OverlayKind::Thinking => {
            chat.world.overlays.clear::<ThinkingPicker>();
        }
        OverlayKind::Settings => {
            chat.world.overlays.clear::<SettingsPicker>();
        }
        OverlayKind::Model => {
            chat.world.overlays.clear::<ModelPicker>();
        }
        OverlayKind::Fork => {
            chat.world.overlays.clear::<ForkPicker>();
        }
        OverlayKind::ScopedModels => {
            chat.world.overlays.clear::<ScopedModelsPicker>();
        }
        OverlayKind::Wizard => {
            chat.world.overlays.clear::<SteppedWizard>();
        }
        OverlayKind::InstallConsent => {
            chat.world.overlays.clear::<InstallConsent>();
        }
        OverlayKind::ExtensionHub => {
            chat.world.overlays.clear::<ExtensionHub>();
        }
        OverlayKind::ExtensionManager => {
            chat.world.overlays.clear::<ExtensionManager>();
        }
        OverlayKind::ConfigManager => {
            chat.world
                .overlays
                .clear::<crate::chat_config::ConfigManager>();
        }
    }
    was_up
}

/// End a login flow the way its own `escape` does (gh #636 §3): the host's
/// `cancel_login`, then `login_step::end_login` (which spills the trail, clears
/// `world.auth_url`, and closes every login surface at once - gh #637 item 4).
fn end_login(chat: &mut Chat) {
    if let Some(cancel) = chat.world.options.hooks.cancel_login.clone() {
        cancel();
    }
    if let Some(trail) = crate::state::end_login(&mut chat.world) {
        chat.say(trail);
    }
}

impl Chat {
    /// The surface the user is looking at: the highest raised kind, or `None` when
    /// the editor has the keyboard.
    ///
    /// **The** accessor the key path, the mouse path and the paint order consult
    /// (gh #636 §1). `Layer::Panel` is skipped: it is composited but owns no
    /// keyboard, so a panel never answers "who is on top".
    pub fn top_overlay(&self) -> Option<OverlayKind> {
        // Gh #636 §2: while the folder-trust question is unanswered it is the
        // only question. The gate already stops the launch from opening a
        // picker behind it; this is the second half - if some path still sets
        // a field, the pointer must still be answered by the trust picker.
        if self.startup.is_awaiting() && self.world.overlays.has::<TrustPicker>() {
            return Some(OverlayKind::Trust);
        }
        OVERLAYS
            .iter()
            .rev()
            .copied()
            .find(|kind| kind.layer().owns_keyboard() && raises(self, *kind))
    }
}

#[cfg(test)]
#[path = "overlays_tests.rs"]
mod tests;
