//! The `/settings` list's **submenu navigation** (gh #397 §4): where the cursor
//! goes when a submenu closes, and what an explicit jump does to that memory.
//!
//! # The memory, per level, and why a single "last row" is not enough
//!
//! pi's `SettingsList` (`packages/tui/src/components/settings-list.ts`) keeps one
//! `submenuItemIndex` for the submenu that is open and restores it in
//! `closeSubmenu()`. It can afford one field because its submenus are **nested
//! components**: opening one replaces the list's rendering, and the list object -
//! with its cursor - is still there underneath.
//!
//! LCA's submenus are **overlays** (a `ThemePicker`, a `SteppedWizard`), so there
//! is no component stack to pop: each surface owns its own state and the stack
//! holds them side by side. Three consequences, and the third is the one this
//! module exists for:
//!
//! 1. the memory is **per surface**, not one shared "last row" - the list keeps
//!    `selected`, the wizard keeps `current` and `opener_key`, and neither can
//!    overwrite the other's;
//! 2. the link between two levels is a row **key**, never an index: `/settings`
//!    rows are **re-read after every edit** (`refresh_settings_rows`), and a
//!    re-read can reorder or add rows, so an index remembered across a submenu
//!    can point at a different setting;
//! 3. a close is therefore an explicit act - [`SubmenuExit`] - rather than
//!    "whatever the cursor happened to be", which is what makes an explicit
//!    navigation (pi's `navigateTo`) expressible at all.
//!
//! # The chain
//!
//! pi's `done(value, {navigateTo})` lets a submenu send the list to a **named**
//! row on the way out, and `closeSubmenu()` then spends the memory
//! (`submenuItemIndex = null`) so the jump is not undone later. A
//! [`SubmenuExit`] with `navigate_to` set is that shape, and `close_submenu` opens
//! the target's submenu too - pi's `selectItem(id); activateItem()` - which is
//! what "jumps forward" means rather than "moves the cursor". No in-tree submenu chains yet (pi has no product
//! caller for it either: `navigateTo` appears only in `settings-list.ts`'s own
//! signature and handler), so the rows prove the contract the next submenu will
//! use.

use crate::chat::Chat;
use crate::chat_pickers::{RawIdx, SettingsPicker, SubmenuExit};

impl Chat {
    /// Close a submenu and place the list's cursor (gh #397 §4).
    ///
    /// Returns whether the cursor **jumped** to a row the submenu named, so a
    /// caller can tell a plain close from an explicit navigation.
    ///
    /// A target that is not one of the rows leaves the cursor alone and opens
    /// nothing: an id that names nothing is a caller's mistake, and guessing at
    /// the nearest row would move the reader somewhere nobody asked for.
    pub(crate) fn close_submenu(&mut self, exit: SubmenuExit) -> bool {
        let jumped = exit.navigate_to.is_some();
        let mut placed = false;
        if let Some(mut picker) = self.world.overlays.take::<SettingsPicker>() {
            if let Some(index) = picker.rows.iter().position(|row| row.key == exit.target()) {
                picker.selected = RawIdx(index);
                placed = true;
            }
            self.world.overlays.set(picker);
        }
        if jumped && placed {
            // pi's `activateItem()`: the chain lands the reader *in* the target,
            // not merely on it. This is the same call the row's own `Enter`
            // makes, so a chained row behaves exactly like a chosen one.
            if let Some(picker) = self.world.overlays.take::<SettingsPicker>() {
                let picker = self.activate_setting_row(picker, true);
                self.world.overlays.set(picker);
            }
        }
        jumped && placed
    }
}
