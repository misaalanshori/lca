//! The fork forest `/resume` paints when the query is empty (gh #395).
//!
//! A fork hangs under its parent with `│`/`├─`/`└─` connectors, ordered by
//! **subtree** activity, and the two guards are the point of the module: a
//! dangling parent is a *root* (the session is still resumable), and a cycle is
//! broken into roots rather than followed (a hanging picker is worse than the flat
//! list it replaced).
//!
//! The connectors are **chrome**: they are added by the painter and never enter
//! the searchable text, so a query for `│` finds nothing and a title that happens
//! to contain one is still found by its own words.
//!
//! Split out of `resume.rs` at gate 11 (gh #395 slice 4); `crate::resume::TreeNode`
//! is re-exported, so a caller's path is unchanged.

use super::SessionEntry;

/// One node of the shape the picker paints (gh #395): the entry index, its depth,
/// and whether it is the last child of its parent.
///
/// The prefix is *derived* at paint time rather than stored, because the connector
/// depends on the ancestors' sibling states - a row's own `last` is not enough to
/// know whether its parent's column continues.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TreeNode {
    /// Index into the picker's `entries`.
    pub entry: usize,
    /// Nesting depth (0 for a root).
    pub depth: usize,
    /// Whether this is the last child of its parent (draws `└─` instead of `├─`).
    pub last: bool,
}

/// The entry index a count of subtree activity: the newest `modified_ms` anywhere
/// below it, the node itself included (gh #395).
///
/// A parent sorting by its own last write would sink a family whose work happened
/// one level deeper - which, after two forks, is exactly where the user's recent
/// work is.
fn subtree_activity(entries: &[SessionEntry], children: &[Vec<usize>], node: usize) -> u64 {
    let mut newest = entries.get(node).map_or(0, |entry| entry.modified_ms);
    for child in &children[node] {
        newest = newest.max(subtree_activity(entries, children, *child));
    }
    newest
}

/// Build the tree rows (gh #395): roots in subtree-activity order, each followed by
/// its descendants depth-first.
///
/// # The two guards
///
/// **A dangling parent is a root.** A session whose `parent` names a session that is
/// not in the list is still resumable, so it must get a row - at the top, ordered by
/// its own activity. Hiding it would lose work silently.
///
/// **A cycle is broken, not looped.** Two sessions naming each other, or one naming
/// itself, would recurse forever. `visited` makes every session appear exactly once:
/// the first cycle member reached becomes a root and the rest hang off it. That is a
/// *shape* degradation, never a hang - which is the trade the picker must make,
/// because a hanging picker is worse than the flat list it replaced.
pub(super) fn build_tree(entries: &[SessionEntry]) -> Vec<TreeNode> {
    let len = entries.len();
    let mut children: Vec<Vec<usize>> = vec![Vec::new(); len];
    // A parent is only a parent if it is in the list *and* it is not this node:
    // otherwise the edge is dropped and the child is a root.
    let mut is_child = vec![false; len];
    for (index, entry) in entries.iter().enumerate() {
        let Some(parent) = entry.parent.as_deref() else {
            continue;
        };
        if parent == entry.id {
            continue;
        }
        if let Some(parent_index) = entries.iter().position(|other| other.id == parent) {
            children[parent_index].push(index);
            is_child[index] = true;
        }
    }

    // Break any remaining cycle: walk each node's ancestor chain; a node that
    // reaches itself is inside a cycle, and the first such node reached in document
    // order is promoted to a root so the chain below it terminates.
    for index in 0..len {
        if !is_child[index] {
            continue;
        }
        let mut seen = vec![false; len];
        let mut cursor = index;
        loop {
            if seen[cursor] {
                // `index` is in a cycle; cut the edge that points at it.
                let parent_id = entries[index].parent.clone();
                if let Some(parent_index) = parent_id
                    .as_deref()
                    .and_then(|id| entries.iter().position(|other| other.id == id))
                {
                    children[parent_index].retain(|child| *child != index);
                }
                is_child[index] = false;
                break;
            }
            seen[cursor] = true;
            let Some(parent) = entries[cursor].parent.as_deref() else {
                break;
            };
            match entries.iter().position(|other| other.id == parent) {
                Some(parent_index) if parent_index != cursor => cursor = parent_index,
                _ => break,
            }
        }
    }

    // Order every sibling list by subtree activity, then by id so equal activity is
    // deterministic - the list must not reshuffle between opens.
    let activity: Vec<u64> = (0..len)
        .map(|index| subtree_activity(entries, &children, index))
        .collect();
    for list in children.iter_mut() {
        list.sort_by(|a, b| {
            activity[*b]
                .cmp(&activity[*a])
                .then_with(|| entries[*a].id.cmp(&entries[*b].id))
        });
    }

    // Roots: every node with no parent edge, in the same order.
    let mut roots: Vec<usize> = (0..len).filter(|index| !is_child[*index]).collect();
    roots.sort_by(|a, b| {
        activity[*b]
            .cmp(&activity[*a])
            .then_with(|| entries[*a].id.cmp(&entries[*b].id))
    });

    let mut out = Vec::with_capacity(len);
    // Depth-first, so a block is contiguous. An explicit stack rather than
    // recursion: the `visited` set is the cycle guard, and an iterative walk cannot
    // overflow on a pathological chain either.
    let mut stack: Vec<(usize, usize, bool)> = roots
        .into_iter()
        .rev()
        .map(|root| (root, 0usize, true))
        .collect();
    let mut visited = vec![false; len];
    while let Some((node, depth, last)) = stack.pop() {
        if visited[node] {
            continue;
        }
        visited[node] = true;
        out.push(TreeNode {
            entry: node,
            depth,
            last,
        });
        let kids = &children[node];
        for (position, child) in kids.iter().enumerate().rev() {
            let is_last = position + 1 == kids.len();
            stack.push((*child, depth + 1, is_last));
        }
    }
    // A node made unreachable by a broken cycle still deserves a row.
    for (index, seen) in visited.iter().enumerate() {
        if !seen {
            out.push(TreeNode {
                entry: index,
                depth: 0,
                last: true,
            });
        }
    }
    out
}

/// The connector prefix for a tree row (gh #395): the ancestor columns, then `├─`
/// or `└─` for the row itself.
///
/// `ancestors_last` is one flag per ancestor level: `true` where that ancestor was
/// the last of its siblings, which means no sibling follows it and the column under
/// it is blank rather than `│`. Getting this wrong is the classic tree bug - a bar
/// drawn under a finished block makes two families look like one.
pub(super) fn connector(ancestors_last: &[bool], last: bool) -> String {
    connector_capped(ancestors_last, last, usize::MAX)
}

/// [`connector`] within a cell budget (gh #395 slice 2).
///
/// Every connector cell is one column wide (`│`, `├`, `─`, `└`, space), so the
/// arithmetic is in cells and the budget can be applied while composing rather
/// than by truncating a finished string - which would cut the branch glyph off
/// first, the one part that says "this row is a child".
///
/// When the budget is short, the **branch** is kept and the leading ancestor
/// columns collapse into `… ` (the reader keeps the depth hint and the parent
/// column nearest the row). Below the branch's own three cells there is no
/// prefix at all.
pub(super) fn connector_capped(ancestors_last: &[bool], last: bool, max: usize) -> String {
    let branch = if last { "└─ " } else { "├─ " };
    let full = 3 * ancestors_last.len() + 3;
    if full <= max {
        let mut out = String::new();
        for ancestor_is_last in ancestors_last {
            out.push_str(if *ancestor_is_last { "   " } else { "│  " });
        }
        out.push_str(branch);
        return out;
    }
    if max < 3 {
        return String::new();
    }
    // Room after the branch for `… ` plus whole columns.
    let room = max - 3;
    if room < 2 {
        return branch.to_string();
    }
    let kept = ((room - 2) / 3).min(ancestors_last.len());
    let mut out = String::from("… ");
    for ancestor_is_last in &ancestors_last[ancestors_last.len() - kept..] {
        out.push_str(if *ancestor_is_last { "   " } else { "│  " });
    }
    out.push_str(branch);
    out
}
