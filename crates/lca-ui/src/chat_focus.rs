//! Gh #371 bug 3: the IME anchor belongs to whoever owns the keyboard.
//!
//! `CURSOR_MARKER` is the engine's side channel for the hardware cursor
//! (`lca_tui::engine::core::extract_cursor_position`): a component emits it at
//! its insertion point, the renderer strips it, and the terminal's cursor is
//! moved there so an IME candidate window opens beside the field being typed
//! into. One marker per frame: the engine scans the whole document and the
//! **last** one wins, so a second marker silently steals the anchor.
//!
//! Before this module the composer always emitted its marker, so with a
//! keyboard-owning overlay open the IME anchored to the inactive bottom editor,
//! or to nothing when the overlay covered that column. The fix is ownership,
//! not emission: [`Chat::keyboard_owner`] is the single answer. The composer
//! asks it before emitting and every overlay field asks it through
//! [`Chat::caret_row`], so both sides read one predicate and cannot disagree
//! about who holds the caret; "two markers" and "none" stop being reachable
//! states.
//!
//! The caret's *painted form* is the composer's own: `\x1b[7m` … `\x1b[27m`
//! (gh #371 bug 2's channel-scoped closer), emitted only while the theme
//! paints a caret at all. On the plain theme the bare marker is all there is,
//! exactly as in the editor, because there the hardware cursor *is* the caret
//! (FR-UI-5). A field that painted differently from the composer would be a
//! bug users report, so both read [`Chat::paints_caret`].

use lca_tui::engine::core::CURSOR_MARKER;

use super::chat::Chat;
use crate::chat_hub::ExtensionHub;
use crate::chat_mcp::McpManager;
use crate::chat_pickers::{ModelPicker, SettingsPicker};
use crate::chat_tree::TreePicker;
use crate::resume::ResumePicker;
use crate::state::{BugReview, BugStep, DialogModal, SecretPrompt};

/// Whether the caret is painted, from the two facts that decide it (gh #371
/// bug 4).
///
/// A pure function so the composition is assertable without building a `Chat`:
/// the plain theme and the accessibility opt-in each turn painting off, and `&&`
/// is what keeps them from fighting. A plain theme must never paint (FR-UI-5
/// promises no escapes at all), and the toggle must never *re-enable* painting
/// the theme has taken away - it only ever subtracts.
pub(crate) fn paint_caret(theme_is_colored: bool, show_hardware_cursor: bool) -> bool {
    theme_is_colored && !show_hardware_cursor
}

/// A one-line text field that takes keystrokes while its surface is open.
///
/// Not every keyboard-owning surface has one: a permission modal, a yes/no
/// `[y/n]` confirm, the trust picker and the `/login` provider list all take
/// keys but never accept text, so they own the keyboard and have no caret.
/// Those frames carry no marker at all, which is pi's behaviour for a focused
/// component that emits none.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Field {
    /// `/model` search.
    ModelSearch,
    /// `/scoped-models` search.
    ScopedSearch,
    /// `/resume` search.
    ResumeSearch,
    /// `/resume`'s inline rename (`Ctrl+R`, gh #395 slice 4).
    ResumeRename,
    /// The `/extensions` hub filter.
    ExtensionFilter,
    /// `/settings` type-to-search.
    SettingsSearch,
    /// `/settings` inline edit of a free-text row.
    SettingsEdit,
    /// `/tree` bookmark editing (`e`).
    TreeLabel,
    /// The masked `/login` secret field.
    Secret,
    /// A host dialog's `Input` field.
    DialogInput,
    /// A host dialog's `Select` search.
    DialogSelect,
    /// A questionnaire's inline editor (gh #407).
    DialogWrite,
    /// The `/mcp` sign-in screen's pasted redirect URL.
    McpRedirect,
    /// The `Ctrl+R` transcript search readout.
    TranscriptSearch,
    /// A `/bug` description input (`What happened?` / `What did you expect?`, gh #411).
    BugInput,
}

impl Field {
    /// The overlay surface that owns this field (gh #407 slice 9: the overlay
    /// stack validates a focus baton against the surface actually mounted).
    pub(crate) fn owner_kind(self) -> crate::overlays::OverlayKind {
        use crate::overlays::OverlayKind;
        match self {
            Field::ModelSearch => OverlayKind::Model,
            Field::ScopedSearch => OverlayKind::ScopedModels,
            Field::ResumeSearch | Field::ResumeRename => OverlayKind::Resume,
            Field::ExtensionFilter => OverlayKind::ExtensionHub,
            Field::SettingsSearch | Field::SettingsEdit => OverlayKind::Settings,
            Field::TreeLabel => OverlayKind::Tree,
            Field::Secret => OverlayKind::Secret,
            Field::DialogInput | Field::DialogSelect | Field::DialogWrite => OverlayKind::Dialog,
            Field::McpRedirect => OverlayKind::McpManager,
            Field::BugInput => OverlayKind::BugReview,
            // The transcript search is a dock readout, not a stacked surface;
            // its focus never travels through the overlay baton.
            Field::TranscriptSearch => OverlayKind::Search,
        }
    }
}

/// Who holds the keyboard this frame - the **single** answer both sides read.
///
/// Three cases, because there are three genuinely different frames and a
/// two-way `Option` would blur two of them: an overlay that takes keys but has
/// no text field (a `[y/n]` confirm, a permission modal, the trust picker) owns
/// the keyboard and paints no caret, which is *not* the same frame as an idle
/// composer. Conflating them is how the composer would keep its marker while a
/// confirm dialog had focus - the mis-anchor this bug is about, one surface
/// over.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Focus {
    /// Nothing else is open: the composer is the focused widget and emits.
    Composer,
    /// A surface with a text field is open, and *that* field emits.
    Field(Field),
}

impl Chat {
    /// What owns the keyboard this frame.
    ///
    /// The precedence is the **render** precedence, not the key-dispatch one:
    /// ownership follows what the user is actually looking at, because that is
    /// what the IME candidate window must sit beside. `compose_overlays` draws
    /// a picker over everything and returns early, so a picker outranks a
    /// modal, and the transcript search readout (dock chrome, drawn under both)
    /// ranks below them.
    pub(crate) fn keyboard_owner(&self) -> Focus {
        // Gh #407 slice 9: the overlay stack's explicit focus baton is the
        // owner when it names a target. `Composer` unfocuses a mounted surface
        // while it stays visible; a named inline field owns the caret instead of
        // the surface's list. `Surface` falls through to the per-surface default
        // below (the list's search or a single-field modal).
        match self.world.overlays.explicit_focus() {
            Some(crate::overlays::FocusTarget::Composer) => return Focus::Composer,
            Some(crate::overlays::FocusTarget::Field(field)) => return Focus::Field(field),
            _ => {}
        }
        // A picker or modal is open: its field takes the caret. A surface with
        // no field (a `[y/n]` confirm, a permission prompt) answers `Composer`,
        // deliberately - the engine has no markerless-frame contract, and a
        // frame without a marker desynchronises `hardware_cursor_row` (see the
        // module doc). Anchoring an IME popup at an inactive composer is the
        // lesser fault of the two: it is in the wrong place, not a corrupted
        // screen. `MainScreenRenderer`'s no-marker arm is the real fix and lives
        // in a file this cycle does not own.
        // Gh #373 gap 5: one question - which layer is on top - instead of three
        // predicates in an order that the paint and mouse paths did not share. The IME
        // candidate window sits beside the surface the user is actually typing into,
        // which is now the same surface that takes the key and is drawn on top.
        match self.top_layer() {
            Some(crate::layer_stack::Layer::Picker) => {
                self.picker_field().map_or(Focus::Composer, Focus::Field)
            }
            Some(crate::layer_stack::Layer::Modal) => {
                self.modal_field().map_or(Focus::Composer, Focus::Field)
            }
            // The search readout is dock chrome, so it is last: an overlay covers it.
            Some(crate::layer_stack::Layer::Search) => Focus::Field(Field::TranscriptSearch),
            // The panel owns no keyboard, and an empty stack means the editor.
            Some(crate::layer_stack::Layer::Panel) | None => Focus::Composer,
        }
    }

    /// Whether the focused overlay handed the keyboard back to the composer
    /// (gh #407 slice 9): the surface stays mounted and visible, but the key
    /// path must skip the modal/picker handlers so the editor takes the keys.
    pub(crate) fn overlay_keyboard_paused(&self) -> bool {
        self.world.overlays.explicit_focus() == Some(crate::overlays::FocusTarget::Composer)
    }

    /// Re-derive and install the overlay stack's focus target from the mounted
    /// composed surface's state (gh #407 slice 9). Called after a surface opens
    /// or a key moves its baton, so the stack — not a second local flag — is the
    /// authority for who owns the caret and the Escape stages.
    pub(crate) fn sync_composed_focus(&mut self) {
        use crate::overlays::{FocusTarget, OverlayKind};
        use lca_protocol::UiDialog;
        let target = if let Some(dialog) = self.world.overlays.get::<DialogModal>() {
            match &dialog.exchange.dialog {
                UiDialog::Questionnaire { .. } => dialog
                    .questionnaire
                    .as_ref()
                    .filter(|state| state.editing())
                    .map(|_| FocusTarget::Field(Field::DialogWrite))
                    .or(Some(FocusTarget::Surface(OverlayKind::Dialog))),
                UiDialog::Input { .. } => Some(FocusTarget::Field(Field::DialogInput)),
                UiDialog::Select { .. } if !dialog.query.is_empty() => {
                    Some(FocusTarget::Field(Field::DialogSelect))
                }
                UiDialog::Editor { .. } => Some(FocusTarget::Surface(OverlayKind::Dialog)),
                _ => Some(FocusTarget::Surface(OverlayKind::Dialog)),
            }
        } else if let Some(picker) = self.world.overlays.get::<crate::resume::ResumePicker>() {
            Some(if picker.rename.is_some() {
                FocusTarget::Field(Field::ResumeRename)
            } else {
                FocusTarget::Surface(OverlayKind::Resume)
            })
        } else if let Some(picker) = self.world.overlays.get::<TreePicker>() {
            Some(if picker.editing.is_some() {
                FocusTarget::Field(Field::TreeLabel)
            } else {
                FocusTarget::Surface(OverlayKind::Tree)
            })
        } else if let Some(picker) = self.world.overlays.get::<SettingsPicker>() {
            Some(if picker.editing.is_some() {
                FocusTarget::Field(Field::SettingsEdit)
            } else {
                FocusTarget::Surface(OverlayKind::Settings)
            })
        } else if self
            .world
            .overlays
            .get::<McpManager>()
            .is_some_and(|manager| {
                matches!(manager.screen, crate::chat_mcp::McpScreen::SignIn { .. })
            })
        {
            Some(FocusTarget::Field(Field::McpRedirect))
        } else {
            None
        };
        if let Some(target) = target {
            self.world.overlays.focus(target);
        }
    }

    /// The open picker's text field, in `compose_pickers` order.
    ///
    /// Only the pickers with a text field appear: `/theme`, `/trust`,
    /// `/thinking`, `/fork`, `/scoped-models`, `/grants`, the extension
    /// manager, the install consent and the stepped wizard all navigate with
    /// keys alone. `None` there means the surface owns the keyboard and paints
    /// no field.
    fn picker_field(&self) -> Option<Field> {
        if self
            .world
            .overlays
            .get::<TreePicker>()
            .is_some_and(|p| p.editing.is_some())
        {
            return Some(Field::TreeLabel);
        }
        if let Some(picker) = self.world.overlays.get::<ResumePicker>() {
            // Gh #395 slice 4: while the rename input is open it owns the caret,
            // and the search row paints none - one marker per frame, and it sits
            // beside the field the reader is typing into.
            return Some(if picker.rename.is_some() {
                Field::ResumeRename
            } else {
                Field::ResumeSearch
            });
        }
        if let Some(picker) = self.world.overlays.get::<SettingsPicker>() {
            if picker.editing.is_some() {
                return Some(Field::SettingsEdit);
            }
            // Gh #371 bug 3: the search row is only painted once something has
            // been typed (`compose_pickers`), so with an empty query the surface
            // owns the keyboard and draws **no** field. Answering
            // `SettingsSearch` there would put the caret on a row that is not on
            // screen - the same defect one layer over.
            return (!picker.query.is_empty()).then_some(Field::SettingsSearch);
        }
        if self.world.overlays.has::<ModelPicker>() {
            return Some(Field::ModelSearch);
        }
        if self.world.overlays.has::<ExtensionHub>() {
            return Some(Field::ExtensionFilter);
        }
        // `/mcp` sign-in is the one manager screen with a field; every other
        // screen navigates by key.
        if self
            .world
            .overlays
            .get::<McpManager>()
            .is_some_and(|manager| {
                matches!(manager.screen, crate::chat_mcp::McpScreen::SignIn { .. })
            })
        {
            return Some(Field::McpRedirect);
        }
        None
    }

    /// The open modal's text field, in `compose_modals` order (`None` for a
    /// modal that takes keys and paints no field).
    fn modal_field(&self) -> Option<Field> {
        if let Some(dialog) = self.world.overlays.get::<DialogModal>() {
            use lca_protocol::UiDialog;
            return match &dialog.exchange.dialog {
                UiDialog::Input { .. } => Some(Field::DialogInput),
                // Gh #407 §4.2: the modal editor paints the caret **into** its
                // own row (the editor's rule), so the frame must not draw a
                // second marker over it. Two markers for one caret is the
                // defect the `Field` machine exists to prevent.
                UiDialog::Editor { .. } => None,
                // A select filters as you type, but its query row only exists
                // once something has been typed (`compose_dialog`). With an
                // empty query the surface owns the keyboard and draws no
                // field, so the frame carries no marker - anchoring to nothing
                // beats anchoring to a field nobody is typing into.
                UiDialog::Select { .. } if !dialog.query.is_empty() => Some(Field::DialogSelect),
                // Gh #407: the questionnaire's field is its inline editor, and
                // it only exists while that tab holds the baton.
                UiDialog::Questionnaire { .. } => dialog
                    .questionnaire
                    .as_ref()
                    .filter(|state| state.editing())
                    .map(|_| Field::DialogWrite),
                UiDialog::Select { .. } | UiDialog::Confirm { .. } | UiDialog::Notify { .. } => {
                    None
                }
            };
        }
        if self.world.overlays.has::<SecretPrompt>() {
            return Some(Field::Secret);
        }
        if let Some(review) = self.world.overlays.get::<BugReview>()
            && matches!(review.step, BugStep::WhatHappened | BugStep::Expected)
        {
            return Some(Field::BugInput);
        }
        None
    }

    /// Whether LCA paints the caret into the row rather than asking the
    /// terminal to draw one (FR-UI-5, ADR-0037, gh #371 bug 4).
    ///
    /// Two things turn the painting off, and they compose:
    ///
    /// - **The plain theme** renders no escapes at all (FR-UI-5), so there is
    ///   nothing to paint with and the hardware cursor is the only caret the
    ///   terminal can offer.
    /// - **`ui.show_hardware_cursor`** is the accessibility opt-in: a screen
    ///   reader, a magnifier or a blinking-cursor user needs a real cursor, so
    ///   the user can ask for the terminal's at the same insertion point. The
    ///   *position* is unchanged either way - only who draws the cell flips.
    ///
    /// `&&` rather than `||` because the painted caret is the product: the
    /// toggle subtracts a capability, it never adds one back that the theme has
    /// already taken away.
    pub(crate) fn paints_caret(&self) -> bool {
        paint_caret(
            self.theme.colored,
            self.display_tuning().show_hardware_cursor,
        )
    }

    /// The zero-width marker plus, when the caret is painted, the reverse-video
    /// cell that is the caret. Both forms close with `27m` and nothing else
    /// (gh #371 bug 2): a full reset would strip the colour and decoration of
    /// everything after the caret in the row.
    fn caret_cell(&self) -> String {
        if self.paints_caret() {
            format!("{CURSOR_MARKER}\x1b[7m \x1b[27m")
        } else {
            CURSOR_MARKER.to_string()
        }
    }

    /// `value` with this field's caret at its insertion point - the end of what
    /// has been typed - when `field` owns the keyboard.
    ///
    /// The caret is a cell *appended* to the value rather than one replacing the
    /// last grapheme, which is pi's `input.ts` rule for a single-line field and
    /// the reason the anchor lands exactly on the insertion point. The editor
    /// replaces instead (`layoutText`), because its caret is usually mid-line;
    /// the painted form is identical either way. The row's caller pads from the
    /// measured width afterwards, so the extra cell costs no layout.
    pub(crate) fn caret_field(&self, value: &str, field: Field) -> String {
        if self.keyboard_owner() != Focus::Field(field) {
            return value.to_string();
        }
        format!("{value}{}", self.caret_cell())
    }

    /// One field's painted row: `prefix`, then the caret and the typed value,
    /// or - while nothing has been typed - the caret followed by `placeholder`.
    ///
    /// `placeholder` is empty for the pickers, whose search row is meaningful
    /// when empty (`search: ` with the caret after it), and non-empty for
    /// masked or unlabelled inputs, where the caret sits over the placeholder's
    /// first cell exactly as pi's `Input` renders a focused empty field.
    pub(crate) fn caret_row(
        &self,
        prefix: &str,
        value: &str,
        placeholder: &str,
        field: Field,
    ) -> String {
        if self.keyboard_owner() != Focus::Field(field) {
            return format!("{prefix}{value}");
        }
        if value.is_empty() {
            format!("{prefix}{}{placeholder}", self.caret_cell())
        } else {
            format!("{prefix}{value}{}", self.caret_cell())
        }
    }

    /// The caret at `cursor` (a byte offset into `value`) instead of at its end.
    ///
    /// The questionnaire's inline editor moves its insertion point with
    /// `<-`/`->` while it holds the baton (gh #407), so a caret painted at the
    /// end of the text would point at the wrong cell as soon as the user
    /// scrolled inside it. Not a second emitter: the ownership gate and
    /// [`Chat::caret_cell`] are the same two, so "two markers" stays
    /// unreachable. The offset is snapped to a char boundary here rather than
    /// trusted, because slicing bytes a caller got wrong must not panic.
    pub(crate) fn caret_row_at(
        &self,
        prefix: &str,
        value: &str,
        cursor: usize,
        placeholder: &str,
        field: Field,
    ) -> String {
        if self.keyboard_owner() != Focus::Field(field) {
            return format!("{prefix}{value}");
        }
        if value.is_empty() {
            return format!("{prefix}{}{placeholder}", self.caret_cell());
        }
        let mut at = cursor.min(value.len());
        while at > 0 && !value.is_char_boundary(at) {
            at -= 1;
        }
        format!(
            "{prefix}{}{}{}",
            &value[..at],
            self.caret_cell(),
            &value[at..]
        )
    }
}
