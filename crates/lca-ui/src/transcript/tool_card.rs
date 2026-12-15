//! The declarative tool-card override (gh #407 §4.4): ask the installed
//! renderer(s) for a card's rows, lay the winning tree out in the host's
//! vocabulary, and decide whether a broken answer earns a one-time notice.
//!
//! The seam is the same pull the ambient regions use: the host asks when it
//! draws the row, passes what the renderer needs, and never lets a guest
//! answer break the transcript. A failed ask degrades that one card to the
//! generic path; the notice names the tool once per `(extension, tool)` pair.

use std::cell::RefCell;
use std::collections::BTreeMap;

use lca_protocol::{ToolCard, ToolCardViews, WidgetTree};
use lca_tui::engine::text::truncate_to_width;

use super::{Entry, ToolStatus, Transcript};
use crate::theme::Theme;

/// What the host decided to draw for one tool card.
pub(super) enum Chosen {
    /// The guest answered with a well-formed tree: draw these rows inside the
    /// card's state band instead of the generic header and preview.
    Rows(WidgetTree),
    /// No renderer produced rows: draw the generic card and, when `notice` is
    /// true, append the one-time notice naming the tool.
    Failed {
        /// The extension that answered (or failed to).
        extension: String,
        /// The refusal or the invalid-row reason.
        reason: String,
        /// True for the first failure of this `(extension, tool)` pair.
        notice: bool,
    },
}

/// The request one entry asks a renderer for, or `None` when the entry is not
/// a tool card.
fn request(entry: &Entry, expanded: bool) -> Option<ToolCard> {
    let Entry::Tool {
        name,
        args,
        status,
        result,
        ..
    } = entry
    else {
        return None;
    };
    Some(ToolCard {
        tool_name: name.clone(),
        arguments: args.clone(),
        content: result.clone(),
        expanded,
        is_partial: *status == ToolStatus::Running,
    })
}

/// The first valid answer from the renderers, or the first failure. `None`
/// means no renderer is installed (the generic card with no notice).
///
/// Validity is the shared arena rule (`WidgetTree::validate`): an empty tree,
/// a dangling child index or a cycle is treated exactly like a refusal, so a
/// malformed answer takes the same fallback path.
pub(super) fn choose(
    index: usize,
    entry: &Entry,
    tools_expanded: bool,
    renderer: Option<&crate::state::ToolCardRenderer>,
    failures: &RefCell<BTreeMap<String, usize>>,
) -> Option<Chosen> {
    let renderer = renderer?;
    let Entry::Tool {
        name,
        expanded: card_expanded,
        ..
    } = entry
    else {
        return None;
    };
    let expanded = card_expanded.unwrap_or(tools_expanded);
    let request = request(entry, expanded)?;
    let mut failure: Option<(String, String)> = None;
    for (extension, answer) in renderer(&request) {
        match answer {
            Ok(tree) => match tree.validate() {
                Ok(()) => return Some(Chosen::Rows(tree)),
                Err(problem) => {
                    if failure.is_none() {
                        failure = Some((extension, format!("invalid row: {problem}")));
                    }
                }
            },
            Err(reason) => {
                if failure.is_none() {
                    failure = Some((extension, reason));
                }
            }
        }
    }
    let (extension, reason) = failure?;
    let key = format!("{extension}\u{0}{name}");
    let notice = match failures.borrow_mut().entry(key) {
        std::collections::btree_map::Entry::Occupied(owner) => *owner.get() == index,
        std::collections::btree_map::Entry::Vacant(slot) => {
            slot.insert(index);
            true
        }
    };
    Some(Chosen::Failed {
        extension,
        reason,
        notice,
    })
}

/// Lay one override tree out at the card's inner width. `theme` is the
/// transcript's marker theme during a cached render (so the roles late-paint
/// with the live palette), or the plain theme for the HTML export snapshot.
pub(super) fn layout_rows(tree: &WidgetTree, inner: usize, theme: &Theme) -> Vec<String> {
    let offsets = std::collections::HashMap::new();
    let ctx = crate::ext_widgets::widget_ctx(theme, "tool-card", inner, &offsets);
    crate::ext_widgets::widget_lines(&tree.nodes, &ctx)
        .into_iter()
        .map(|line| truncate_to_width(&line, inner, "…", false))
        .collect()
}

/// One ask for the export snapshot, with no notice side effect: the first
/// valid answer, or `None` when the card would fall back on screen too.
fn ask_ok(
    renderer: &crate::state::ToolCardRenderer,
    entry: &Entry,
    expanded: bool,
) -> Option<WidgetTree> {
    let request = request(entry, expanded)?;
    renderer(&request)
        .into_iter()
        .find_map(|(_name, answer)| answer.ok().filter(|tree| tree.validate().is_ok()))
}

/// The overridden cards for the HTML export, keyed by call id, both states
/// (gh #407 §4.4): what the reader saw is part of the render, not a private
/// overlay, so a card that used the generic path simply has no entry here.
pub(super) fn export_views(transcript: &Transcript) -> BTreeMap<String, ToolCardViews> {
    let Some(renderer) = transcript.tool_cards.as_ref() else {
        return BTreeMap::new();
    };
    let theme = Theme::plain();
    const EXPORT_WIDTH: usize = 100;
    let mut views = BTreeMap::new();
    for entry in &transcript.entries {
        let Entry::Tool {
            call_id: Some(call_id),
            ..
        } = entry
        else {
            continue;
        };
        let (Some(collapsed), Some(expanded)) = (
            ask_ok(renderer, entry, false),
            ask_ok(renderer, entry, true),
        ) else {
            continue;
        };
        views.insert(
            call_id.clone(),
            ToolCardViews {
                collapsed: layout_rows(&collapsed, EXPORT_WIDTH, &theme),
                expanded: layout_rows(&expanded, EXPORT_WIDTH, &theme),
            },
        );
    }
    views
}
