//! One stack of overlay surfaces (gh #636 slice 3).
//!
//! Before this, `Chat` and `UiState` carried ~24 independent `Option<…>`
//! fields, one per surface, and the *order* alone was unified (slice 1's
//! `OVERLAYS` table). Storage still allowed two of a kind to be open - nothing
//! in the type refused `secret = Some(a); secret = Some(b)` - and "is anything
//! open?" was a fan-out of `is_some()` checks that went stale whenever a
//! surface was added (`UiState::modal_active` omitted four of them at one
//! point).
//!
//! This module is the storage half: **one `BTreeMap<OverlayKind, Overlay>`**,
//! so
//!
//! * a surface exists at most once - `push` inserts by kind, and a second push
//!   of the same kind replaces (returning the displaced payload so a caller
//!   that holds a responder cannot lose it by accident);
//! * the order is **the table's** (`OverlayKind` derives `Ord` in the same
//!   order `OVERLAYS` lists, asserted by a row), so `top()` is the highest
//!   occupied kind and no consumer re-derives a comparison;
//! * "anything open" is `!is_empty()`, and stacking is representable: two
//!   *different* kinds can be open and closing the top restores the one below.
//!
//! `push`/`take`/`clear`/`set` are the only mutations. The close *cleanup*
//! (answer a permission worker, cancel an OAuth listener, discard a `/bug`
//! bundle) stays in `overlays::dismiss`, which takes the payload out of the
//! stack and runs that surface's handler - the stack itself knows nothing
//! about cancelling.
//!
//! **What is not here.** `Search` (a readout over the transcript with its own
//! match corpus) and `Panel` (a composited layer that owns no keyboard) are
//! kinds in the table but not stack entries: a readout is not a question and a
//! panel is not a surface. `docs/tui.md` states both.

use std::collections::BTreeMap;

use crate::chat_extman::ExtensionManager;
use crate::chat_hub::{ExtensionHub, InstallConsent};
use crate::chat_mcp::McpManager;
use crate::chat_pickers::{
    ForkPicker, ModelPicker, ScopedModelsPicker, SettingsPicker, SteppedWizard, ThemePicker,
    ThinkingPicker, TrustPicker,
};
use crate::chat_plan_choice::PlanChoicePicker;
use crate::chat_tree::TreePicker;
use crate::overlays::OverlayKind;
use crate::resume::ResumePicker;
use crate::state::{
    BugReview, CommandConfirm, DialogModal, GrantPrompt, PermissionModal, PickerPrompt,
    SecretPrompt, SwitchPrompt,
};

/// The payload of one surface.
///
/// One type per surface, tied to the one `OverlayKind` it occupies. The trait is
/// what lets the stack keep a single map while call sites stay typed:
/// `overlays.get::<ModelPicker>()` returns `Option<&ModelPicker>`, never an
/// `Overlay` that the caller must match.
pub trait OverlayPayload: Sized {
    /// The one kind this payload occupies. Two payloads of one kind cannot both
    /// be open, because the map has one slot per kind.
    const KIND: OverlayKind;

    /// Move `self` into an [`Overlay`].
    fn into_overlay(self) -> Overlay;

    /// Borrow the payload out of `overlay`, when it is this kind.
    fn from_overlay(overlay: &Overlay) -> Option<&Self>;

    /// Mutably borrow the payload out of `overlay`, when it is this kind.
    fn from_overlay_mut(overlay: &mut Overlay) -> Option<&mut Self>;

    /// Take the payload out of an owned `overlay`, when it is this kind.
    fn from_owned(overlay: Overlay) -> Option<Self>;
}

/// An extension modal's state: none. The extension draws its own content into
/// the modal region (capability catalog `ui`), so the interface only needs to
/// know that one is up.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct ExtensionModal;

/// One open surface, carrying its own state.
///
/// The variants differ in size (a manager vs a one-line prompt), which clippy
/// flags for an enum that might live in an array. This one never does: the stack
/// holds at most one of each kind, so the padding is a few hundred bytes on an
/// interface that already owns a transcript. Boxing to equalise would add an
/// allocation per surface for nothing.
#[allow(clippy::large_enum_variant)] // at most one of each kind, never an array
pub enum Overlay {
    /// `/trust` — the folder-trust picker (ADR-0039).
    Trust(TrustPicker),
    /// The `/resume` session picker.
    Resume(ResumePicker),
    /// The `/tree` branch navigator (FR-UI-16).
    Tree(TreePicker),
    /// The `/grants` view.
    Grants(crate::chat_pickers::GrantPicker),
    /// The `/theme` picker with live preview.
    Theme(ThemePicker),
    /// The `/thinking` level picker.
    Thinking(ThinkingPicker),
    /// The `/settings` selector.
    Settings(SettingsPicker),
    /// The `/model` picker.
    Model(ModelPicker),
    /// The `/fork` message picker.
    Fork(ForkPicker),
    /// The `/scoped-models` checklist.
    ScopedModels(ScopedModelsPicker),
    /// The `/login` list picker.
    LoginPicker(PickerPrompt),
    /// The stepped settings wizard (gh #397).
    Wizard(SteppedWizard),
    /// The install-consent step (gh #227).
    InstallConsent(InstallConsent),
    /// The `/extensions` hub.
    ExtensionHub(ExtensionHub),
    /// The `/mcp` manager, including its sign-in screen.
    McpManager(McpManager),
    /// The `/ext` manager.
    ExtensionManager(ExtensionManager),
    /// The plan's execute-choice (gh #409 slice 3).
    PlanChoice(PlanChoicePicker),
    /// A host-rendered dialog (gh #124).
    Dialog(DialogModal),
    /// An extension's own modal (capability catalog `ui`).
    ExtensionModal(ExtensionModal),
    /// A login step is running (R4): the label names it.
    LoginWaiting(String),
    /// The login ad hoc-grant confirm.
    Grant(GrantPrompt),
    /// The `/bug` bundle review (gh #411 gap 2).
    BugReview(BugReview),
    /// A command's `confirm` gate (gh #123).
    CommandConfirm(CommandConfirm),
    /// The provider-switch confirm (gh #177).
    SwitchConfirm(SwitchPrompt),
    /// The masked secret prompt (`/login`).
    Secret(SecretPrompt),
    /// The permission prompt. **The top**: it is the only surface that can run
    /// something.
    Permission(PermissionModal),
}

/// Names the kind, never the payload: a [`SecretPrompt`] carries a typed API
/// key, and a `{:?}` in a log or a bug bundle must not be able to print it.
impl std::fmt::Debug for Overlay {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_tuple("Overlay").field(&self.kind()).finish()
    }
}

impl Overlay {
    /// The kind this surface occupies.
    pub fn kind(&self) -> OverlayKind {
        match self {
            Overlay::Trust(_) => OverlayKind::Trust,
            Overlay::Resume(_) => OverlayKind::Resume,
            Overlay::Tree(_) => OverlayKind::Tree,
            Overlay::Grants(_) => OverlayKind::Grants,
            Overlay::Theme(_) => OverlayKind::Theme,
            Overlay::Thinking(_) => OverlayKind::Thinking,
            Overlay::Settings(_) => OverlayKind::Settings,
            Overlay::Model(_) => OverlayKind::Model,
            Overlay::Fork(_) => OverlayKind::Fork,
            Overlay::ScopedModels(_) => OverlayKind::ScopedModels,
            Overlay::LoginPicker(_) => OverlayKind::LoginPicker,
            Overlay::Wizard(_) => OverlayKind::Wizard,
            Overlay::InstallConsent(_) => OverlayKind::InstallConsent,
            Overlay::ExtensionHub(_) => OverlayKind::ExtensionHub,
            Overlay::McpManager(_) => OverlayKind::McpManager,
            Overlay::ExtensionManager(_) => OverlayKind::ExtensionManager,
            Overlay::PlanChoice(_) => OverlayKind::PlanChoice,
            Overlay::Dialog(_) => OverlayKind::Dialog,
            Overlay::ExtensionModal(_) => OverlayKind::ExtensionModal,
            Overlay::LoginWaiting(_) => OverlayKind::LoginWaiting,
            Overlay::Grant(_) => OverlayKind::Grant,
            Overlay::BugReview(_) => OverlayKind::BugReview,
            Overlay::CommandConfirm(_) => OverlayKind::CommandConfirm,
            Overlay::SwitchConfirm(_) => OverlayKind::SwitchConfirm,
            Overlay::Secret(_) => OverlayKind::Secret,
            Overlay::Permission(_) => OverlayKind::Permission,
        }
    }
}

/// One payload per variant: the kind, the two borrowing downcasts, and the
/// owned one.
macro_rules! payloads {
    ($($ty:ty => $variant:ident, $kind:expr;)*) => {
        $(
            impl OverlayPayload for $ty {
                const KIND: OverlayKind = $kind;

                fn into_overlay(self) -> Overlay {
                    Overlay::$variant(self)
                }

                fn from_overlay(overlay: &Overlay) -> Option<&Self> {
                    match overlay {
                        Overlay::$variant(value) => Some(value),
                        _ => None,
                    }
                }

                fn from_overlay_mut(overlay: &mut Overlay) -> Option<&mut Self> {
                    match overlay {
                        Overlay::$variant(value) => Some(value),
                        _ => None,
                    }
                }

                fn from_owned(overlay: Overlay) -> Option<Self> {
                    match overlay {
                        Overlay::$variant(value) => Some(value),
                        _ => None,
                    }
                }
            }
        )*
    };
}

payloads! {
    TrustPicker => Trust, OverlayKind::Trust;
    PlanChoicePicker => PlanChoice, OverlayKind::PlanChoice;
    ResumePicker => Resume, OverlayKind::Resume;
    TreePicker => Tree, OverlayKind::Tree;
    crate::chat_pickers::GrantPicker => Grants, OverlayKind::Grants;
    ThemePicker => Theme, OverlayKind::Theme;
    ThinkingPicker => Thinking, OverlayKind::Thinking;
    SettingsPicker => Settings, OverlayKind::Settings;
    ModelPicker => Model, OverlayKind::Model;
    ForkPicker => Fork, OverlayKind::Fork;
    ScopedModelsPicker => ScopedModels, OverlayKind::ScopedModels;
    PickerPrompt => LoginPicker, OverlayKind::LoginPicker;
    SteppedWizard => Wizard, OverlayKind::Wizard;
    InstallConsent => InstallConsent, OverlayKind::InstallConsent;
    ExtensionHub => ExtensionHub, OverlayKind::ExtensionHub;
    McpManager => McpManager, OverlayKind::McpManager;
    ExtensionManager => ExtensionManager, OverlayKind::ExtensionManager;
    DialogModal => Dialog, OverlayKind::Dialog;
    ExtensionModal => ExtensionModal, OverlayKind::ExtensionModal;
    String => LoginWaiting, OverlayKind::LoginWaiting;
    GrantPrompt => Grant, OverlayKind::Grant;
    BugReview => BugReview, OverlayKind::BugReview;
    CommandConfirm => CommandConfirm, OverlayKind::CommandConfirm;
    SwitchPrompt => SwitchConfirm, OverlayKind::SwitchConfirm;
    SecretPrompt => Secret, OverlayKind::Secret;
    PermissionModal => Permission, OverlayKind::Permission;
}

/// The open overlays, one per kind, ordered by `OverlayKind` (which is the
/// order in `overlays::OVERLAYS`, bottom first).
///
/// `BTreeMap` rather than a `Vec`: "a kind is open at most once" is the map's
/// key uniqueness, and "the top is the highest kind" is the map's iteration
/// order. A `Vec` would need a same-kind sweep on every push and a comparison
/// on every read; this needs neither.
#[derive(Default)]
pub struct OverlayStack(BTreeMap<OverlayKind, Overlay>);

impl std::fmt::Debug for OverlayStack {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_set().entries(self.0.keys()).finish()
    }
}

impl OverlayStack {
    /// An empty stack.
    pub fn new() -> OverlayStack {
        OverlayStack(BTreeMap::new())
    }

    /// Open `value`'s surface, returning the payload it displaced.
    ///
    /// A second surface of the same kind **replaces** the first, exactly as the
    /// `= Some(..)` assignments it replaced did; the displaced payload comes
    /// back rather than being dropped, so a caller holding a responder (a
    /// permission worker, a `/bug` review) can answer it instead of stranding
    /// it. Callers that do not care discard the `Option`.
    pub fn push<T: OverlayPayload>(&mut self, value: T) -> Option<Overlay> {
        self.0.insert(T::KIND, value.into_overlay())
    }

    /// `value`'s surface, if open.
    pub fn get<T: OverlayPayload>(&self) -> Option<&T> {
        self.0.get(&T::KIND).and_then(T::from_overlay)
    }

    /// `value`'s surface mutably, if open.
    pub fn get_mut<T: OverlayPayload>(&mut self) -> Option<&mut T> {
        self.0.get_mut(&T::KIND).and_then(T::from_overlay_mut)
    }

    /// Whether `value`'s surface is open.
    pub fn has<T: OverlayPayload>(&self) -> bool {
        self.0.contains_key(&T::KIND)
    }

    /// Remove `value`'s surface and hand its payload back **without** running
    /// any cleanup. The close path is `overlays::dismiss`, which takes
    /// the payload out and runs that surface's handler; this is the key
    /// handler's "take it, mutate it, push it back" idiom.
    pub fn take<T: OverlayPayload>(&mut self) -> Option<T> {
        self.0.remove(&T::KIND).and_then(T::from_owned)
    }

    /// Same kind as [`push`](Self::push), under the name the moved fields used
    /// at their assignment sites (`self.world.overlays.set(prompt)`).
    pub fn set<T: OverlayPayload>(&mut self, value: T) -> Option<Overlay> {
        self.push(value)
    }

    /// Close `value`'s surface with no cleanup (see [`take`](Self::take)).
    pub fn clear<T: OverlayPayload>(&mut self) -> Option<Overlay> {
        self.0.remove(&T::KIND)
    }

    /// Whether no surface is open.
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// How many surfaces are open.
    pub fn len(&self) -> usize {
        self.0.len()
    }

    /// Whether `kind` is open.
    pub fn contains(&self, kind: OverlayKind) -> bool {
        self.0.contains_key(&kind)
    }

    /// The top surface and its kind: the highest **keyboard-owning** kind, so a
    /// composited layer (`Panel`) never answers "who is on top".
    pub fn top(&self) -> Option<(OverlayKind, &Overlay)> {
        self.0
            .iter()
            .rev()
            .find(|(kind, _)| kind.layer().owns_keyboard())
            .map(|(kind, overlay)| (*kind, overlay))
    }

    /// The top surface's kind.
    pub fn top_kind(&self) -> Option<OverlayKind> {
        self.top().map(|(kind, _)| kind)
    }

    /// The payload of `kind`, whatever it is.
    pub fn by_kind(&self, kind: OverlayKind) -> Option<&Overlay> {
        self.0.get(&kind)
    }

    /// Remove `kind`'s surface, whatever it is, **without** cleanup.
    pub fn take_kind(&mut self, kind: OverlayKind) -> Option<Overlay> {
        self.0.remove(&kind)
    }

    /// Every open kind, top first: the paint order.
    pub fn kinds_top_down(&self) -> impl Iterator<Item = OverlayKind> + '_ {
        self.0.keys().rev().copied()
    }

    /// Every open surface, bottom first.
    pub fn iter(&self) -> impl Iterator<Item = (OverlayKind, &Overlay)> {
        self.0.iter().map(|(kind, overlay)| (*kind, overlay))
    }
}

#[cfg(test)]
#[path = "overlay_stack_tests.rs"]
mod tests;
