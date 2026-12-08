//! The transient-overlay registry (gh #333): **one** list of every overlay a tab
//! switch must close, and the generated code that closes them.
//!
//! # Why this module exists
//!
//! `Chat::close_pickers` was a hand-maintained list. It named ten pickers; the
//! Extension Hub and the Extension Manager arrived later (#227) and nobody added them,
//! so opening `/extensions` in Tab 1 and switching left the hub modal **pinned over Tab
//! 2's transcript**. The install-consent dialog leaked the same way, and `mcp_manager`
//! (#418 Phase G) leaked too - which is the point: the issue named three overlays and
//! the defect's mechanism produces a fourth whenever someone adds one.
//!
//! Fixing the three names would have re-created the cause. So the names live here,
//! once, in [`CHAT_OVERLAYS`] and [`WORLD_OVERLAYS`], and:
//!
//! * `close_tab_overlays` is generated from that list by `close_overlays!`, so the
//!   function cannot drift from it;
//! * `tests/regressions/333-*` parses `Chat`'s and `UiState`'s declared fields and fails
//!   if an overlay-shaped field is **missing from this list**. That is the property the
//!   brief asks for - a fifth overlay must fail a row rather than leak - and it is the
//!   part a plain `clear()` cannot give on its own.
//!
//! # Where the fields went
//!
//! Gh #636 slice 3 did the consolidation this module's first version deferred: the
//! surfaces are `crate::overlay_stack`'s one `OverlayStack` on `UiState`, closed by
//! kind through `overlays::dismiss`. What is left for these lists is what the stack
//! cannot hold - the transcript search and its selection state, and the `panel_open`
//! flag (a composited layer). The source-derived guards below still do their job in
//! that smaller role: an overlay-shaped field added to `Chat` or `UiState` that the
//! lists do not name fails a row, which now also means "a surface was added outside
//! the stack".
//!
//! # What is deliberately not here
//!
//! The draft (`editor`), the scroll position, the transcript, the tab list, and anything
//! a tab owns. A tab switch **preserves** those; over-closing would be a worse bug than
//! the pinned modal. The regression row
//! `a_tab_switch_preserves_the_draft_and_the_scroll` is what keeps that honest.

use crate::chat::Chat;

/// The overlay-shaped state [`Chat`] still declares **as a field**, by name.
///
/// Since gh #636 slice 3 every surface lives in `world.overlays`, so this list is
/// what the stack cannot hold: the transcript search is a *readout* over the
/// transcript with its own match corpus, not a question, and a readout keeps its
/// state in values beside it. A tab switch closes it (and its selection state)
/// exactly as before. The row `every_overlay_field_on_chat_is_in_the_registry`
/// still fails when `Chat` grows an overlay-shaped field the list does not name -
/// which is now also the signal that a *surface* was added outside the stack.
pub const CHAT_OVERLAYS: &[&str] = &[
    "search",
    // Gh #376: the search's selection state, which belongs to the overlay that owns it.
    // A tab switch closes `search`; leaving its anchor, selected-match key or reveal
    // scroll behind would resume the *next* tab's search from this tab's reading
    // position - the same leak class this registry exists for, in a value instead of a
    // surface.
    "search_anchor",
    "search_selected",
    "search_scroll",
    "search_frame",
];

/// The overlay-shaped state [`UiState`](crate::ui_state::UiState) still declares
/// **as a field**, by name: none.
///
/// Every modal that used to live here (`permission`, `secret`, `picker`, `grant`,
/// `switch_confirm`, `command_confirm`, `bug_review`, `login_waiting`, `wizard`,
/// `dialog`, and the extension-modal flag) is a stack entry since gh #636 slice 3.
/// The list stays because the row that checks it is what would catch a new
/// `Option<…>` modal appearing on the world again - an empty list that must stay
/// empty is a cheaper guard than remembering to look.
pub const WORLD_OVERLAYS: &[&str] = &[];

/// Clear the named fields on `$self`. One statement per name, so a name that is not a
/// field of the type is a **compile error** rather than a silently skipped line.
macro_rules! close_overlays {
    ($self:ident; $($field:ident),* $(,)?) => {
        $( $self.$field = None; )*
    };
}

/// Close every transient overlay on a `Chat` and its `UiState` (gh #333).
///
/// Called from `Chat::close_pickers`, which every tab switch, tab open, and tab close
/// goes through.
pub(crate) fn close_tab_overlays(chat: &mut Chat) {
    // Gh #636 §3: **closing goes through the handler, not an assignment.** The
    // generated `= None` block this replaced skipped five callbacks - the `/bug`
    // bundle's `resolve(false)`, MCP sign-in's canceller, `cancel_login` +
    // `end_login` (which clears `world.auth_url`), a previewed theme's restore, and
    // a waiting permission worker's answer. Highest first, so a surface that
    // covered another is dismissed before the one underneath it.
    for kind in crate::overlays::OVERLAYS.iter().rev() {
        crate::overlays::dismiss(chat, *kind);
    }
    // The fields an overlay leaves beside it rather than in it - the search's
    // selection state (gh #376) and the panel/modal flags - are named here, so a
    // name that stops existing is still a compile error.
    close_overlays!(
        chat;
        search_anchor,
        search_selected,
        search_scroll,
        search_frame,
    );
}
