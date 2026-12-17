//! Hit-boxes for the five **panel-shaped** pickers (gh #636 §2).
//!
//! `picker_layout` had an arm for every list picker and none for these five, so
//! `picker_hit` answered `None` for the whole box and `handle_picker_mouse`'s
//! fallback ran `handle_picker_key("", Some("escape"))`: a left click anywhere
//! inside the `/mcp` sign-in screen **cancelled the OAuth flow**, a click in the
//! `/extensions` hub **closed it**, and the gesture then leaked on to the transcript.
//!
//! # What a box is made of
//!
//! Each function here reproduces the **body rows the painter builds** and says which
//! of them are items. The layout is the animation of one rule: a click on an item row
//! acts on it, every other row is chrome (it consumes the press and selects
//! nothing), and a click outside the box is a deliberate dismiss. The arithmetic for
//! the frame is the painter's own (`resolve_overlay_layout` over the body length), so
//! a hit-box and the painted box are one rule rather than two counts.
//!
//! The duplication this admits is bounded and checked: the rows are built by the same
//! data (`SteppedWizard::body`, the hub's matches, the manager's rows, `mcp_overlay`),
//! and a row that pins each panel's item count against its painted count is the
//! drift alarm.

use crate::chat::Chat;
use crate::chat_extman::ExtensionManager;
use crate::chat_hub::{ExtensionHub, InstallConsent};
use crate::chat_mcp::McpManager;
use crate::chat_mcp::McpScreen;
use crate::chat_pickers::SteppedWizard;

/// One panel's hit-box: `(row, item)` pairs plus the body's row count.
pub(crate) struct PanelHitBox {
    /// `(body row, item index)` for every row a click acts on.
    pub items: Vec<(usize, usize)>,
    /// How many body rows the painter draws (frame rows are not counted; the
    /// layout arithmetic adds them).
    pub len: usize,
}

impl Chat {
    /// The top panel-shaped picker's hit-box, if one is open.
    ///
    /// Order matters only when two are open at once, which the table forbids: the
    /// top one wins (`top_overlay`).
    pub(crate) fn panel_hit_box(&self) -> Option<PanelHitBox> {
        if let Some(wizard) = self.world.overlays.get::<SteppedWizard>() {
            let steps = wizard.steps.len();
            // `SteppedWizard::body`: a blank, one row per step, a blank, the
            // position row. The step rows are the items.
            let items = (0..steps).map(|step| (1 + step, step)).collect();
            return Some(PanelHitBox {
                items,
                len: steps + 3,
            });
        }
        if let Some(consent) = self.world.overlays.get::<InstallConsent>() {
            // A yes/no panel: the keys are the interface, so every row is chrome -
            // the fix here is that the box *has* a hit-box at all, so a click cannot
            // cancel the install.
            let rows = 5 + 1 + consent.capabilities.len().max(1) + 2
                - usize::from(consent.capabilities.is_empty());
            return Some(PanelHitBox {
                items: Vec::new(),
                len: rows,
            });
        }
        if self.world.overlays.has::<ExtensionHub>() {
            return Some(hub_hit_box(self));
        }
        if let Some(manager) = self.world.overlays.get::<McpManager>() {
            return Some(mcp_hit_box(manager, self));
        }
        if let Some(manager) = self
            .world
            .overlays
            .get::<crate::chat_config::ConfigManager>()
        {
            let painted = crate::chat_config::config_overlay_body(manager, &self.theme);
            return Some(PanelHitBox {
                items: painted
                    .item_rows
                    .into_iter()
                    .enumerate()
                    .map(|(index, row)| (row, index))
                    .collect(),
                len: painted.body.len(),
            });
        }
        if let Some(manager) = self.world.overlays.get::<ExtensionManager>() {
            // `compose_pickers`' `/ext` body: a blank, then for each row a section
            // header (blank + header) when the section changes, then the row itself.
            let mut row = 1;
            let mut last = String::new();
            let mut items = Vec::new();
            for (index, entry) in manager.rows.iter().enumerate() {
                let section = match entry {
                    crate::chat_extman::ManagedRow::Strategy { .. } => "STRATEGY",
                    crate::chat_extman::ManagedRow::Extension { .. } => "EXTENSIONS",
                };
                if section != last {
                    row += 2; // blank + header
                    last = section.to_string();
                }
                items.push((row, index));
                row += 1;
            }
            return Some(PanelHitBox { items, len: row });
        }
        None
    }
}

/// The `/extensions` hub's body, and which rows are items.
fn hub_hit_box(chat: &Chat) -> PanelHitBox {
    let hub = match chat.world.overlays.get::<ExtensionHub>() {
        Some(hub) => hub,
        None => {
            return PanelHitBox {
                items: Vec::new(),
                len: 0,
            };
        }
    };
    // Row 0 is the filter field, row 1 a blank (matching the painter).
    let mut row = 2;
    // Either placeholder ("Loading extensions…" or "(no matches)") is one row.
    if (hub.rows.is_empty() && hub.loading) || hub.matches.is_empty() {
        row += 1;
    }
    let mut items = Vec::new();
    let mut last_section = String::new();
    for (index, entry_index) in hub.matches.iter().enumerate() {
        let Some(entry) = hub.rows.get(*entry_index) else {
            continue;
        };
        let section = if entry.installed {
            "INSTALLED".to_string()
        } else if entry.official {
            format!("AVAILABLE — {} [official]", entry.source_name)
        } else {
            format!("AVAILABLE — {} [third-party]", entry.source_name)
        };
        if section != last_section {
            row += 2; // blank + section header
            last_section = section;
        }
        items.push((row, index));
        row += 1;
    }
    if !hub.matches.is_empty() {
        row += 1; // the position row
    }
    PanelHitBox { items, len: row }
}

/// The `/mcp` manager's body, and which rows are items.
fn mcp_hit_box(manager: &crate::chat_mcp::McpManager, chat: &Chat) -> PanelHitBox {
    // The painter builds its body through `mcp_overlay`, and adds a caret to the
    // pasted-redirect field when that field owns the keyboard. The caret does not
    // change the row count, so the body length is the same either way.
    let auth_hint = chat.mcp_sign_in_url().map(|url| chat.auth_url_hint(&url));
    let (_, body, _) =
        crate::chat_mcp_render::mcp_overlay(manager, auth_hint.as_deref(), &chat.theme);
    if !matches!(manager.screen, McpScreen::List) {
        // Every other screen is a form or a set of facts: the keys are the
        // interface, so the whole box consumes and selects nothing.
        return PanelHitBox {
            items: Vec::new(),
            len: body.len(),
        };
    }
    // `list_screen`: `<name>  <state> · <exposure> · <scope>` rows, in `rows` order,
    // after the warnings block and the `SERVERS` header.
    let mut row = 1; // the leading blank
    if !manager.warnings.is_empty() {
        row += 1; // header
        for warning in &manager.warnings {
            row += crate::chat_mcp_render::wrap(warning, 96).len();
        }
        row += 1; // trailing blank
    }
    row += 1; // `SERVERS`
    if manager.rows.is_empty() {
        row += 1;
    }
    let items = (0..manager.rows.len())
        .map(|index| (row + index, index))
        .collect();
    PanelHitBox {
        items,
        len: body.len(),
    }
}
