//! The `/resume` session picker and its search grammar (R2), ported from
//! pi's `session-selector-search.ts` (`pi-tui-re/src_re/agent-components/
//! selectors-small.md` §6).
//!
//! The grammar, verbatim:
//! - `re:<pattern>` (or `re:/<pattern>/`) is a case-insensitive regex;
//! - `"quoted phrase"` is an exact case-insensitive substring;
//! - bare whitespace-separated terms are an AND of case-insensitive
//!   substrings;
//! - an empty query matches everything, newest first (the caller's order).
//!
//! An invalid regex does not match anything and does not abort the search
//! (pi surfaces the error; we keep the row count honest instead).
//!
//! # The rows (gh #395 slice 2)
//!
//! The list is a **forest** when the query is empty: a fork hangs under its
//! parent with `│`/`├─`/`└─` connectors, and the rows are composed here rather
//! than in the painter because only the picker knows the row's parts. The
//! composition has a width budget with three rules, in this order:
//!
//! 1. **the right-hand fields never truncate** - the message count and the age
//!    are what a reader chooses by, so they are measured first;
//! 2. **the indent is capped at a third of the row** (and never at more than
//!    what leaves the title its floor); a deeper tree loses its leading
//!    ancestor columns to a single `… ` marker, keeping the branch glyph;
//! 3. **the title is the only part that gives way** - it truncates with `…`,
//!    and at the row's own floor it gives way entirely.
//!
//! The connectors are **chrome**: they are added here and never enter the
//! searchable text, so a query for `│` finds nothing and a title that happens
//! to contain one is still found by its own words.

use regex::Regex;

use lca_tui::engine::text::{truncate_to_width, visible_width};

/// Which projects the picker lists (gh #395 slice 4).
///
/// Pi's `Tab` widens the list from the current folder to every project it knows.
/// The distinction is a property of the **listing**, not of a row: the same
/// session appears in both scopes, and only the `all` scope's rows name the
/// project they belong to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ResumeScope {
    /// The folder this interface was opened in.
    #[default]
    Current,
    /// Every project in the data home.
    All,
}

impl ResumeScope {
    /// The other scope - what `Tab` switches to.
    pub fn toggled(self) -> ResumeScope {
        match self {
            ResumeScope::Current => ResumeScope::All,
            ResumeScope::All => ResumeScope::Current,
        }
    }

    /// The phrase the header and the notices use.
    ///
    /// Words rather than only a glyph or a colour: the scope decides which
    /// sessions a reader can even see, so it is named on every frame (a plain
    /// terminal loses a `◉` and keeps a sentence).
    pub fn label(self) -> &'static str {
        match self {
            ResumeScope::Current => "current folder",
            ResumeScope::All => "all projects",
        }
    }
}

/// The longest session name the interface accepts, in characters (gh #395
/// slice 4).
///
/// A name is painted in a row, a tab title, a notice and an exported page, so it
/// is bounded rather than trusted: 120 characters is far more than a title a
/// reader scans and far less than what would make those surfaces useless. The
/// limit is a **character** count, not bytes, so a name of non-ASCII text is not
/// refused early.
pub const MAX_SESSION_NAME: usize = 120;

/// Validate a session name: trimmed, non-empty, bounded, control characters
/// escaped (gh #395 slice 4).
///
/// **One function for the picker's `Ctrl+R` and the `/rename` command**, because
/// two rules for one field is how the inline input and the command drift apart
/// (the gh #456 rule). Names are deliberately **not unique**: a session's id is
/// its identity, two sessions may honestly share a title, and refusing a
/// duplicate would make a fork's inherited name un-editable.
///
/// The error copy says what to do, not what the subsystem called the failure.
pub fn session_name(input: &str) -> Result<String, String> {
    let name = crate::state::sanitize_block(input.trim());
    if name.is_empty() {
        return Err(
            "a session name cannot be empty - type a name, or esc to keep the old one".to_string(),
        );
    }
    let chars = name.chars().count();
    if chars > MAX_SESSION_NAME {
        return Err(format!(
            "a session name is at most {MAX_SESSION_NAME} characters - this one is {chars}"
        ));
    }
    Ok(name)
}

/// The widest the project column may get in the `all` scope (gh #395 slice 4).
///
/// A project path is one of the row's right-hand fields, and they never
/// truncate (see the module doc's budget), so an unbounded path would eat the
/// title entirely on a narrow pane. The column keeps the deepest components -
/// the ones that tell two checkouts apart - and marks the cut with `…`.
const PROJECT_CELLS: usize = 24;

/// Shorten a project path to `max` cells, keeping its **tail**.
///
/// The head of a path (`/home/debian/projects/`) is the same for every row and
/// says nothing; the last component is what distinguishes `lca` from `pi`. A
/// path that fits is returned unchanged so the common case carries no marker.
fn shorten_project(project: &str, max: usize) -> String {
    if visible_width(project) <= max {
        return project.to_string();
    }
    let mut kept = String::new();
    for c in project.chars().rev() {
        // One cell is reserved for the marker, and the path's own tail is what
        // distinguishes two checkouts (`…/projects/lca`).
        let mut candidate = String::with_capacity(1 + c.len_utf8() + kept.len());
        candidate.push(c);
        candidate.push_str(&kept);
        if visible_width(&candidate) + 1 > max {
            break;
        }
        kept = candidate;
    }
    format!("…{kept}")
}

/// One session row the picker shows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionEntry {
    /// The session id (its directory name), the resume key.
    pub id: String,
    /// The session title.
    pub title: String,
    /// Message count.
    pub messages: usize,
    /// A human age (`now`, `5m`, `3h`, …), for the row's right side.
    pub age: String,
    /// Live bookmark names in this session (gh #75): the filter
    /// matches them, the row shows them.
    pub labels: Vec<String>,
    /// The session's own last-write time, epoch milliseconds (gh #395).
    ///
    /// The tree's ordering key, and it has to be the *raw* timestamp rather than
    /// the rendered `age`: "3h" cannot order two sessions an hour apart, and a
    /// recursive sort compares these numbers at every level.
    pub modified_ms: u64,
    /// The parent session's id from this session's `fork-point` record
    /// (gh #395), or `None` for a root.
    ///
    /// **This is the actual linkage.** ADR-0046's design records a fork as a child
    /// directory whose log opens with a `fork-point` naming the parent; there is no
    /// `parentSessionPath` field here. `Store::rebuild_index` already reads that
    /// record into `SessionSummary::parent_session`, so this is the same value the
    /// store has always had - it simply never reached the picker.
    ///
    /// A parent that no longer exists is still a *value*; it is the tree builder
    /// that treats a dangling parent as a root, so a deleted parent never hides a
    /// resumable session.
    pub parent: Option<String>,
    /// The project this session lives in, as a display path (`~/lca`), for the
    /// `all` scope's row (gh #395 slice 4); `None` in the current-folder scope,
    /// where every row is in the same project and the column would repeat the
    /// same string down the list.
    ///
    /// A **display** path, not the canonical one: the row shows it, and the
    /// `\\?\` verbatim prefix a canonical Windows path carries is noise a reader
    /// never typed. Nothing resolves a session through this field - the host
    /// owns that - so shortening it is free.
    pub project: Option<String>,
}

/// One chunk of a listing that is still arriving (gh #395 slice 3).
///
/// `entries` is a **snapshot of everything read so far**, not a delta: the store
/// can lose a session between two chunks (a delete in another process, a gc), and
/// a picker that can only append would keep showing a row the store no longer
/// has. The cost is one clone of the accumulated rows per chunk - a few hundred
/// small structs at the sizes a project reaches - which is why the snapshot shape
/// is the honest one rather than the cheapest.
///
/// `processed` is how many of the store's session **ids** have been read, not how
/// many rows survived the listing's filters (empty sessions are hidden). That is
/// the count the header shows, so `Loading 180/180` is a true statement even when
/// 178 sessions are listed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionBatch {
    /// How many sessions the project has (known from the directory listing).
    pub total: usize,
    /// How many of them have been read so far.
    pub processed: usize,
    /// Everything read so far, in the store's order.
    pub entries: Vec<SessionEntry>,
    /// Whether the enumeration finished.
    pub done: bool,
}

/// One parsed query term.
#[derive(Debug, Clone)]
enum Term {
    /// `re:<pattern>`; `None` when the pattern did not compile.
    Regex(Option<Regex>),
    /// A case-insensitive substring (quoted phrase or bare word).
    Substring(String),
}

/// Split a query into terms, honoring quoted phrases and the `re:` prefix.
///
/// An unclosed quote falls back to plain whitespace tokenization (pi's
/// graceful fallback), so a half-typed `"foo` still searches for `"foo`
/// rather than matching nothing.
fn parse_query(query: &str) -> Vec<Term> {
    let mut terms = Vec::new();
    let mut buffer = String::new();
    let mut quoted = false;
    for c in query.chars() {
        match c {
            '"' if !quoted => {
                quoted = true;
            }
            '"' if quoted => {
                quoted = false;
                if !buffer.is_empty() {
                    terms.push(Term::Substring(buffer.to_lowercase()));
                    buffer.clear();
                }
            }
            c if c.is_whitespace() && !quoted => {
                if !buffer.is_empty() {
                    terms.push(term_for(&buffer));
                    buffer.clear();
                }
            }
            c => buffer.push(c),
        }
    }
    if !buffer.is_empty() {
        // An unclosed quote is not special: treat the remainder as one term.
        terms.push(term_for(&buffer));
    }
    terms
}

fn term_for(token: &str) -> Term {
    let Some(pattern) = token.strip_prefix("re:") else {
        return Term::Substring(token.to_lowercase());
    };
    // `re:/foo/` and `re:foo` are both accepted; the slashes are optional.
    let pattern = pattern
        .strip_prefix('/')
        .and_then(|rest| rest.strip_suffix('/'))
        .unwrap_or(pattern);
    Term::Regex(Regex::new(&format!("(?i){pattern}")).ok())
}

/// Whether one session matches the query (all terms must match).
pub fn session_matches(entry: &SessionEntry, query: &str) -> bool {
    let terms = parse_query(query);
    if terms.is_empty() {
        return true;
    }
    let haystack =
        format!("{} {} {}", entry.title, entry.id, entry.labels.join(" ")).to_lowercase();
    terms.iter().all(|term| match term {
        Term::Substring(needle) => haystack.contains(needle.as_str()),
        Term::Regex(Some(regex)) => regex.is_match(&haystack),
        Term::Regex(None) => false,
    })
}

/// The indices of the entries that match, in the caller's order (newest
/// first when the caller lists newest first).
pub fn filter_sessions(entries: &[SessionEntry], query: &str) -> Vec<usize> {
    entries
        .iter()
        .enumerate()
        .filter(|(_, entry)| session_matches(entry, query))
        .map(|(index, _)| index)
        .collect()
}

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
fn build_tree(entries: &[SessionEntry]) -> Vec<TreeNode> {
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
fn connector(ancestors_last: &[bool], last: bool) -> String {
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
fn connector_capped(ancestors_last: &[bool], last: bool, max: usize) -> String {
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

/// The row's fixed left furniture: `" > "` or `"   "` (cursor cell + pads).
const CURSOR_CELLS: usize = 3;
/// The title's floor before the indent and the fields have taken their share
/// (pi's own floor, `session-selector.ts`: `Math.max(10, availableForMsg)`).
const TITLE_FLOOR: usize = 10;

/// One painted row's tree furniture (gh #395 slice 2): the entry, its depth,
/// the ancestor columns, and whether it is its parent's last child.
#[derive(Debug, Clone, PartialEq, Eq)]
struct RowShape {
    /// Index into the picker's `entries`.
    entry: usize,
    /// Nesting depth (0 for a root, and for every row of a flat search).
    depth: usize,
    /// One flag per ancestor below the root: `true` where that ancestor was the
    /// last of its siblings (its column is blank, not `│`).
    columns: Vec<bool>,
    /// Whether this row is its parent's last child (`└─` rather than `├─`).
    last: bool,
}

/// Compose one row: cursor, capped indent, title (the only part that truncates),
/// bookmark marks, and the right-hand fields (gh #395 slice 2).
///
/// The budget order is the module doc's: fields first, then the indent's third,
/// then the title. `inner` is the frame's inner width (the picker passes
/// [`crate::render::picker_inner_width`]), so a row is never painted wider than
/// the box that holds it and the painter never has to cut the fields away.
fn compose_row(shape: &RowShape, entry: &SessionEntry, selected: bool, inner: usize) -> String {
    let cursor = if selected { '>' } else { ' ' };
    // The `all` scope's project column rides the right-hand fields (gh #395
    // slice 4) so two sessions with the same name are distinguishable at a
    // glance. It is capped, because the fields never truncate and a whole path
    // would leave the title nothing on a narrow pane.
    let right = match entry.project.as_deref() {
        Some(project) => format!(
            "{} ({} messages, {})",
            shorten_project(project, PROJECT_CELLS),
            entry.messages,
            entry.age
        ),
        None => format!("({} messages, {})", entry.messages, entry.age),
    };
    let marks = if entry.labels.is_empty() {
        String::new()
    } else {
        format!(" [{}]", entry.labels.join(", "))
    };
    let right_cells = visible_width(&right) + 1; // the separating space
    let fixed = CURSOR_CELLS + right_cells + visible_width(&marks);
    // The indent may take at most a third of the row, and never so much that the
    // title loses its floor.
    let indent_budget = (inner / 3).min(inner.saturating_sub(fixed + TITLE_FLOOR));
    let prefix = if shape.depth == 0 {
        String::new()
    } else {
        connector_capped(&shape.columns, shape.last, indent_budget)
    };
    let title_room = inner.saturating_sub(fixed + visible_width(&prefix));
    let title = truncate_to_width(&entry.title, title_room, "…", false);
    format!(" {cursor} {prefix}{title}{marks} {right}")
}

/// The picker's search row with the scope right-aligned (gh #395 slice 4).
///
/// `left` is the painter's caret-composed search field - the painter owns the IME
/// marker, so this function only places the padding and the label. The scope is
/// state, not text the reader typed: it must be on screen on every frame, because
/// the two scopes show different sessions and the rows alone cannot say which one
/// is up. The query is what gives way if the row is short (its last cells hold the
/// caret, so cutting it would move the caret); the label is cut instead, and a
/// truncated `scope: all proj…` still names itself.
pub fn search_row_with(left: &str, label: &str, inner: usize) -> String {
    let left_width = visible_width(left);
    let room = inner.saturating_sub(left_width);
    if room <= 1 {
        return left.to_string();
    }
    let label = truncate_to_width(label, room - 1, "…", false);
    let gap = inner.saturating_sub(left_width + visible_width(&label));
    format!("{left}{}{label}", " ".repeat(gap))
}

/// The open `/resume` picker.
#[derive(Debug, Clone)]
pub struct ResumePicker {
    /// Every session, newest first.
    pub entries: Vec<SessionEntry>,
    /// The typed search query.
    pub query: String,
    /// Which projects the list spans (gh #395 slice 4): `Tab` toggles it, and
    /// the header names it on every frame.
    pub scope: ResumeScope,
    /// One line of feedback under the search box (gh #395 slice 4): what a scope
    /// switch did with a selection it could not keep, and why a rename was
    /// refused. Cleared when the reader moves the view on (a cursor move, a
    /// scope switch, a committed rename), never by typing itself - a keystroke
    /// into a search box must not erase the sentence explaining the list.
    pub status: Option<String>,
    /// The session a **scope switch** has to land back on, by id and title
    /// (gh #395 slice 4).
    ///
    /// A scope switch empties the list and refills it from another enumeration,
    /// so the anchor cannot be resolved when the key is pressed. This holds it
    /// across the rebuild: the cursor jumps to it when a snapshot delivers it,
    /// and the switch **falls back to the top** - saying so - when the stream
    /// finishes without it. That fallback is deliberately not the batch rule's
    /// nearest neighbour: the reader asked for a different list, so the top of
    /// the new one is the predictable answer, and they are told why.
    scope_anchor: Option<(String, String)>,
    /// The indices into `entries` that match, in order.
    pub matches: Vec<usize>,
    /// The highlighted row (an index into `matches`).
    pub selected: usize,
    /// The session awaiting delete confirmation (gh #75), by **id**.
    ///
    /// An id rather than a row index (gh #395): the confirm is a destructive
    /// question, and the answer has to name the same session it asked about. An
    /// index is a position in `matches`, which a re-filter - or a background list
    /// refresh landing while the prompt is up - can move under the reader's
    /// fingers, and the confirm would then delete a different session. `None`
    /// means no delete is pending.
    pub confirming: Option<String>,
    /// Whether the user has moved the cursor (gh #395 slice 3).
    ///
    /// The two-anchor rule's first half: before this is set, the list is still
    /// arriving and the top row stays selected, so a chunk that lands above it
    /// brings its own selection. After it is set, the **session** is the anchor
    /// and a chunk may reorder the view around it but never move the cursor off
    /// it.
    pub touched: bool,
    /// How many of the store's sessions have been read so far, for the header.
    pub processed: usize,
    /// How many there are; `None` until the first batch names the count.
    pub total: Option<usize>,
    /// Whether the enumeration finished (the header hides when it has).
    pub done: bool,
    /// A touched session a **partial** batch has not delivered yet (pi's
    /// `pendingSelectedPath`): the cursor waits at its clamped row and jumps to
    /// the session the moment it arrives, instead of adopting whichever session
    /// the index happens to point at.
    pub pending_anchor: Option<String>,
    /// The tree rows (gh #395), built **once** when the query is empty.
    ///
    /// Empty while a query is active, because an active search paints the flat
    /// scored list - a filtered tree spends rows on ancestors that did not match.
    /// Computed here rather than per frame: the build walks every entry's ancestry,
    /// and `#389`'s lesson is that no render path does I/O-shaped work per frame.
    tree: Vec<TreeNode>,
}

impl ResumePicker {
    /// Open the picker over a complete session list (empty query, newest first).
    pub fn new(entries: Vec<SessionEntry>) -> ResumePicker {
        let total = entries.len();
        let matches = (0..total).collect();
        let mut picker = ResumePicker {
            entries,
            query: String::new(),
            scope: ResumeScope::Current,
            status: None,
            scope_anchor: None,
            matches,
            selected: 0,
            confirming: None,
            touched: false,
            processed: total,
            total: Some(total),
            done: true,
            pending_anchor: None,
            tree: Vec::new(),
        };
        picker.rebuild();
        picker
    }

    /// Open the picker **empty**, with the list still arriving (gh #395 slice 3).
    ///
    /// The first frame is the search box and `Loading …`: the store is read in
    /// the background, so waiting for it would be the freeze this slice removes.
    pub fn streaming() -> ResumePicker {
        ResumePicker {
            entries: Vec::new(),
            query: String::new(),
            scope: ResumeScope::Current,
            status: None,
            scope_anchor: None,
            matches: Vec::new(),
            selected: 0,
            confirming: None,
            touched: false,
            processed: 0,
            total: None,
            done: false,
            pending_anchor: None,
            tree: Vec::new(),
        }
    }

    /// Apply one batch of a listing that is still arriving.
    ///
    /// The two-anchor rule, in one place:
    ///
    /// - **untouched**: the top row stays selected. The cursor is the index 0 of
    ///   whatever the newest snapshot says, so a chunk that lands a newer session
    ///   above the old top brings its own selection with it;
    /// - **touched**: the session is the anchor. A chunk that inserts above it
    ///   shifts the index and leaves the cursor on the session; a chunk that does
    ///   not deliver it yet (a partial list) parks it in `pending_anchor`; a
    ///   chunk that has lost it for good (the stream finished) lands on the
    ///   **nearest surviving neighbour** - the row now at the old index, clamped
    ///   - never on the top row.
    ///
    /// A pending delete confirmation is deliberately **kept** across batches: it
    /// is armed by session id, so a chunk cannot retarget it, and clearing it
    /// would turn the user's `Enter` (meant for the confirm) into a session
    /// switch. Slice 1's "the confirm dies with the old view" was about a query
    /// change, which is a different act.
    pub fn apply_batch(&mut self, batch: SessionBatch) {
        let old_row = self.selected;
        let anchor = if self.touched { self.anchor() } else { None };
        self.entries = batch.entries;
        self.processed = batch.processed;
        self.total = Some(batch.total);
        self.done = batch.done;
        self.rebuild();
        // A scope switch's anchor outranks both batch rules (gh #395 slice 4):
        // it is a session the reader was looking at in the *other* list, and the
        // list it belongs to is being enumerated right now.
        if let Some((id, title)) = self.scope_anchor.clone() {
            if let Some(row) = self
                .matches
                .iter()
                .position(|index| self.entries[*index].id == id)
            {
                self.selected = row;
                self.scope_anchor = None;
                return;
            }
            // While the rest arrives the cursor waits at the top of the new
            // list; once the enumeration is done without it, nothing more can
            // deliver it, so the fallback is taken and **said**.
            self.selected = 0;
            if self.done {
                self.scope_anchor = None;
                self.status = Some(format!(
                    "'{title}' is not in {} - showing the newest session",
                    self.scope.label()
                ));
            }
            return;
        }
        if !self.touched {
            self.selected = 0;
            return;
        }
        self.reanchor(old_row, anchor, old_row);
    }

    /// Switch the picker's scope (gh #395 slice 4): the list is emptied and
    /// refilled by the host, and the session the reader was on is remembered so
    /// the rebuild can land back on it.
    ///
    /// The reader's **query survives** - pi's rule: a scope is a widening, not a
    /// different question, and retyping the filter to see the same search across
    /// projects would make `Tab` useless on a filtered list. So does `touched`:
    /// a reader who has chosen a row is still the one choosing, and the batches
    /// that land after the switch re-anchor by session as usual once the scope
    /// anchor has been settled.
    ///
    /// A pending delete confirmation is **dropped**: the question was asked about
    /// a row in the view being replaced, and a confirm whose row is off screen is
    /// the one thing the key lock cannot make safe. It is keyed by id, so nothing
    /// it could do would retarget - it simply stops being asked.
    pub fn switch_scope(&mut self, scope: ResumeScope) {
        if scope == self.scope {
            return;
        }
        self.scope_anchor = self
            .touched
            .then(|| {
                self.selected_entry()
                    .map(|entry| (entry.id.clone(), entry.title.clone()))
            })
            .flatten();
        self.scope = scope;
        self.status = None;
        self.entries.clear();
        self.matches.clear();
        self.tree.clear();
        self.selected = 0;
        self.processed = 0;
        self.total = None;
        self.done = false;
        self.confirming = None;
        self.pending_anchor = None;
    }

    /// The scope phrase the picker's header shows (gh #395 slice 4).
    pub fn scope_label(&self) -> String {
        format!("scope: {}", self.scope.label())
    }

    /// Drop one session from the list (the delete path), keeping the cursor on
    /// its neighbour when the deleted session was the anchored one.
    ///
    /// This is the same rule as a batch that removes the anchored row: the old
    /// row index is the neighbour to land on, clamped to the new length. Before
    /// this, deleting the highlighted session jumped the cursor to the top of the
    /// list (the id anchor could not find the deleted id and fell back to 0).
    pub fn remove(&mut self, id: &str) {
        let old_row = self.selected;
        let anchor = self.anchor().filter(|held| held != id);
        self.entries.retain(|entry| entry.id != id);
        self.total = self.total.map(|total| total.saturating_sub(1));
        self.rebuild();
        if !self.touched {
            self.selected = 0;
            return;
        }
        self.reanchor(old_row, anchor, old_row);
    }

    /// The reader moved the cursor (gh #395 slice 4).
    ///
    /// One method because it is one act with three consequences: the selection is
    /// **touched** (so later batches re-anchor by session), a pending scope
    /// anchor is abandoned (the reader has chosen a row in the new list rather
    /// than waiting for the old one), and the fallback notice retires (it
    /// explained the list they have now moved on from).
    pub fn touch(&mut self) {
        self.touched = true;
        self.scope_anchor = None;
        self.status = None;
    }

    /// The session the cursor is on (or waiting for), as an id.
    fn anchor(&self) -> Option<String> {
        self.pending_anchor
            .clone()
            .or_else(|| self.selected_entry().map(|entry| entry.id.clone()))
    }

    /// Put the cursor back on `anchor` after the view changed; `missing` is the
    /// row to land on when it is gone.
    ///
    /// The two callers pass different fallbacks on purpose. A **query** that
    /// excludes the anchored session lands on its first match (slice 2's rule:
    /// the filtered list is a new view, and its top is the predictable answer). A
    /// **batch or a removal** lands on the nearest surviving neighbour at the old
    /// row index (slice 3's rule: the list changed under the reader, and the row
    /// beside the one they were on is the nearest thing to "where I was").
    fn reanchor(&mut self, old_row: usize, anchor: Option<String>, missing: usize) {
        let last = self.matches.len().saturating_sub(1);
        if let Some(id) = anchor {
            if let Some(row) = self
                .matches
                .iter()
                .position(|index| self.entries[*index].id == id)
            {
                self.selected = row;
                self.pending_anchor = None;
                return;
            }
            if !self.done {
                // The session may still be in a later chunk: wait for it.
                self.pending_anchor = Some(id);
                self.selected = old_row.min(last);
                return;
            }
            self.pending_anchor = None;
        }
        self.selected = missing.min(last);
    }

    /// The header's loading line, while the list is still arriving (gh #395
    /// slice 3): `Loading 42/180` counts **read sessions**, so it reaches the
    /// total even when the listing hides empty sessions.
    pub fn loading_line(&self) -> Option<String> {
        if self.done {
            return None;
        }
        Some(match self.total {
            Some(total) => format!("  Loading {}/{}", self.processed, total),
            None => "  Loading …".to_string(),
        })
    }

    /// Recompute `matches` (and the tree when the query is empty) from the current
    /// query (gh #395).
    ///
    /// One function so the two views can never disagree: with a query the matches
    /// are the scored set, without one they are the tree's flattened order - which
    /// is what makes "clear the query, the tree returns" a property rather than a
    /// coincidence.
    fn rebuild(&mut self) {
        if self.query.trim().is_empty() {
            self.tree = build_tree(&self.entries);
            self.matches = self.tree.iter().map(|node| node.entry).collect();
        } else {
            self.tree.clear();
            self.matches = filter_sessions(&self.entries, &self.query);
        }
    }

    /// One painted row's tree furniture: which entry, how deep, the ancestor
    /// columns (`true` where that ancestor was the last of its siblings), and
    /// whether this row is its parent's last child.
    fn shapes(&self) -> Vec<RowShape> {
        if self.tree.is_empty() {
            // A query: the flat scored list, no connectors.
            return self
                .matches
                .iter()
                .map(|index| RowShape {
                    entry: *index,
                    depth: 0,
                    columns: Vec::new(),
                    last: true,
                })
                .collect();
        }
        let mut rows = Vec::with_capacity(self.tree.len());
        let mut path: Vec<bool> = Vec::new();
        for node in &self.tree {
            if self.entries.get(node.entry).is_none() {
                continue;
            }
            // Keep only this node's ancestors (depths 0..depth).
            path.truncate(node.depth);
            // Columns come from ancestors at depth >= 1; the root draws none.
            let columns = if node.depth == 0 {
                Vec::new()
            } else {
                path[1.min(path.len())..].to_vec()
            };
            rows.push(RowShape {
                entry: node.entry,
                depth: node.depth,
                columns,
                last: node.last,
            });
            path.push(node.last);
        }
        rows
    }

    /// The tree rows as `connector + title`, in painted order, **without** the
    /// width budget (gh #395 gap 1's shape).
    ///
    /// The connector needs one column per **ancestor below the root**: a depth-0
    /// row is a heading, not a boxed row, so it draws no column and a depth-1
    /// child starts flush at `├─`. A depth-2 row under a non-last parent draws
    /// `│  └─`; under a last parent, `   └─`.
    ///
    /// This is the shape a test asserts and a reader sees *when there is room*;
    /// [`Self::paint_rows`] is what the picker paints, with the row's fields and
    /// the indent budget applied.
    pub fn tree_rows(&self) -> Vec<String> {
        self.shapes()
            .into_iter()
            .filter_map(|shape| {
                let entry = self.entries.get(shape.entry)?;
                let prefix = if shape.depth == 0 {
                    String::new()
                } else {
                    connector(&shape.columns, shape.last)
                };
                Some(format!("{prefix}{}", entry.title))
            })
            .collect()
    }

    /// The rows the picker paints at `inner` cells wide (gh #395 slice 2).
    ///
    /// One composition for both views: a root or a search row has no prefix, a
    /// child's prefix is capped, and the row always keeps its right-hand fields
    /// (see the module doc for the order the budget gives way in).
    pub fn paint_rows(&self, inner: usize) -> Vec<String> {
        self.shapes()
            .into_iter()
            .enumerate()
            .filter_map(|(row, shape)| {
                let entry = self.entries.get(shape.entry)?;
                Some(compose_row(&shape, entry, row == self.selected, inner))
            })
            .collect()
    }

    /// Delete the word before the end of the query (gh #395): the search box's
    /// `Ctrl+Backspace`.
    ///
    /// It is the composer's word kill, not a second one: `word_start_before` is
    /// the same boundary function `Editor::delete_word_backward` uses, so the
    /// picker's field and the prompt field delete the same amount of text. The
    /// caret is always at the end of a picker query (there is no cursor
    /// movement in a search row), which is what makes this a truncation.
    pub fn word_kill(&mut self) {
        let chars: Vec<char> = self.query.chars().collect();
        let start = lca_tui::engine::text::word_start_before(&chars, chars.len());
        self.query = chars[..start].iter().collect();
    }

    /// Re-filter after a query change, keeping the selection in range.
    ///
    /// A pending delete confirm dies with the old view (gh #75): the reader
    /// changed what they are looking at, so the question they were answering is
    /// no longer on screen. (With the confirm key-locked this cannot be reached
    /// from the keyboard mid-prompt - it is the safety net for a refresh that
    /// rebuilds the list.)
    pub fn refilter(&mut self) {
        self.confirming = None;
        // Gh #395 slice 4: a query change is a new view too, so the one line of
        // feedback about the old one retires with it.
        self.status = None;
        // Gh #395 slice 2: the selection is **a session, not a row index**. A
        // query flattens the tree and a cleared query restores it, so the same
        // row number names a different session on either side of the change;
        // anchoring by id is what makes "clear the search and you are still on
        // the session you were on" true rather than lucky.
        //
        // Gh #395 slice 3: the same `reanchor` serves a batch and a query change,
        // so the pending anchor (a session a partial list has not delivered yet)
        // survives a query typed while the list is still arriving.
        let old_row = self.selected;
        let anchor = self.anchor();
        self.rebuild();
        self.reanchor(old_row, anchor, 0);
    }

    /// The highlighted entry, when any.
    pub fn selected_entry(&self) -> Option<&SessionEntry> {
        self.matches
            .get(self.selected)
            .and_then(|index| self.entries.get(*index))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entries() -> Vec<SessionEntry> {
        vec![
            SessionEntry {
                id: "s1".into(),
                title: "Fix the parser".into(),
                messages: 4,
                age: "5m".into(),
                labels: Vec::new(),
                modified_ms: 0,
                parent: None,
                project: None,
            },
            SessionEntry {
                id: "s2".into(),
                title: "Node CVE triage".into(),
                messages: 2,
                age: "3h".into(),
                labels: Vec::new(),
                modified_ms: 0,
                parent: None,
                project: None,
            },
            SessionEntry {
                id: "s3".into(),
                title: "Docs pass".into(),
                messages: 9,
                age: "2d".into(),
                labels: Vec::new(),
                modified_ms: 0,
                parent: None,
                project: None,
            },
        ]
    }

    #[test]
    fn an_empty_query_keeps_every_session_in_order() {
        assert_eq!(filter_sessions(&entries(), ""), vec![0, 1, 2]);
    }

    #[test]
    fn bare_terms_are_an_and_of_substrings() {
        assert_eq!(filter_sessions(&entries(), "node"), vec![1]);
        assert_eq!(filter_sessions(&entries(), "node triage"), vec![1]);
        assert_eq!(
            filter_sessions(&entries(), "node parser"),
            Vec::<usize>::new()
        );
    }

    #[test]
    fn quoted_phrases_match_the_exact_substring() {
        assert_eq!(filter_sessions(&entries(), "\"node cve\""), vec![1]);
        assert_eq!(
            filter_sessions(&entries(), "\"cve node\""),
            Vec::<usize>::new()
        );
    }

    #[test]
    fn an_unclosed_quote_still_searches() {
        assert_eq!(filter_sessions(&entries(), "\"node"), vec![1]);
    }

    #[test]
    fn a_regex_term_is_case_insensitive() {
        assert_eq!(filter_sessions(&entries(), "re:/^fix/"), vec![0]);
        assert_eq!(filter_sessions(&entries(), "re:doc"), vec![2]);
    }

    #[test]
    fn an_invalid_regex_matches_nothing_without_panicking() {
        assert_eq!(filter_sessions(&entries(), "re:("), Vec::<usize>::new());
    }

    #[test]
    fn refilter_keeps_the_selection_in_range() {
        let mut picker = ResumePicker::new(entries());
        picker.selected = 2;
        picker.query = "node".into();
        picker.refilter();
        assert_eq!(picker.matches, vec![1]);
        assert_eq!(picker.selected, 0);
        assert_eq!(picker.selected_entry().map(|e| e.id.as_str()), Some("s2"));
    }

    // Gh #395 slice 4: the scope rides the search row, right-aligned, and the
    // typed query keeps its cells - its last cell is the caret, so cutting the
    // left side would move the insertion point.
    #[test]
    fn the_scope_is_right_aligned_and_the_query_is_never_cut() {
        let row = search_row_with("  search: fix", "scope: all projects", 40);
        assert_eq!(visible_width(&row), 40, "the row fills the box: {row:?}");
        assert!(row.starts_with("  search: fix"), "{row:?}");
        assert!(row.ends_with("scope: all projects"), "{row:?}");

        // Too narrow for both: the label gives way, the query does not.
        let narrow = search_row_with("  search: fix", "scope: all projects", 16);
        assert!(narrow.starts_with("  search: fix"), "{narrow:?}");
        assert_eq!(visible_width(&narrow), 16, "{narrow:?}");
    }

    // Gh #395 slice 4: the project column keeps the path's **tail** - the head is
    // the same for every row - and a path that fits carries no marker.
    #[test]
    fn a_deep_project_path_keeps_its_tail() {
        assert_eq!(shorten_project("~/lca", 24), "~/lca");
        let deep = shorten_project("~/work/a/very/long/directory/name/pi-2", 24);
        assert!(deep.starts_with('…'), "{deep}");
        assert!(deep.ends_with("pi-2"), "{deep}");
        assert!(visible_width(&deep) <= 24, "{deep}");
    }

    // Gh #395 slice 4: one name rule for `Ctrl+R` and `/rename` - trimmed,
    // non-empty, bounded, and control characters escaped rather than stored raw
    // (a name is painted in rows, tab titles and notices).
    #[test]
    fn a_session_name_is_trimmed_and_bounded() {
        assert_eq!(session_name("  my title  "), Ok("my title".to_string()));
        let empty = session_name("   ").expect_err("an empty name is refused");
        assert!(empty.contains("cannot be empty"), "{empty}");
        let long = "x".repeat(MAX_SESSION_NAME + 1);
        let refused = session_name(&long).expect_err("a name over the cap is refused");
        assert!(refused.contains(&MAX_SESSION_NAME.to_string()), "{refused}");
        assert_eq!(
            session_name(&format!("{}y", "x".repeat(MAX_SESSION_NAME - 1)))
                .map(|name| name.chars().count()),
            Ok(MAX_SESSION_NAME),
            "the cap itself is allowed"
        );
        assert_eq!(
            session_name("a\x1bb"),
            Ok("a\\x1bb".to_string()),
            "a control character is escaped, not stored raw"
        );
    }
}
