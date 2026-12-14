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
    /// Conversation text an **index pass** read (gh #395 slice 5). Empty for a
    /// listing pass.
    pub texts: Vec<SessionText>,
    /// Whether this batch belongs to the **text index** pass rather than the
    /// listing (gh #395 slice 5). The two share one channel and one poll - that is
    /// what keeps a frame's work in one place - so `processed`/`total` count one
    /// pass at a time and this flag says which pass the picker is painting.
    pub index: bool,
}

/// One session's conversation, as an index pass read it (gh #395 slice 5).
///
/// The text is **user and assistant messages only**, in log order: the
/// conversation a reader would search. Reasoning, tool calls and tool results are
/// not messages and are not indexed (their text belongs to the transcript, not to
/// the conversation). A session whose log could not be read arrives as an empty
/// text - skipped, never a failed query - and is not retried until its listing
/// stamp changes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionText {
    /// The session the text belongs to.
    pub id: String,
    /// The conversation, or empty when the log could not be read.
    pub text: String,
}

/// One session's indexed conversation (gh #395 slice 5).
///
/// Two copies of the same text, on purpose: `lower` is folded once at intake so a
/// keystroke never lowercases a megabyte per row, and `original` is what the
/// snippet is cut from (a lowercased snippet would read wrong). pi keeps the same
/// pair (`allMessagesText` plus its lowercased cache).
#[derive(Debug, Clone)]
struct IndexedText {
    /// The listing stamp the text was read for: the `SessionEntry::modified_ms` of
    /// the row the pass was asked about.
    modified_ms: u64,
    /// The conversation, lowercased.
    lower: String,
    /// The conversation as the log wrote it.
    original: String,
}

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
mod query;
mod row;
mod tree;

pub use query::{filter_sessions, session_matches};
pub use row::{MAX_SESSION_NAME, search_row_with, session_name};
pub use tree::TreeNode;

use query::{Evidence, Query, RowText};
use row::{RowShape, compose_row};
use tree::{build_tree, connector};

/// An in-place rename (gh #395 slice 4): the highlighted row becomes a text
/// field, `Enter` commits, `Escape` puts the row back.
///
/// Keyed by **id**, like the delete confirm, and for the same reason: a batch can
/// land while the reader is typing, and an edit that followed a row *index* could
/// commit the typed name onto a different session. The draft starts as the
/// session's current title (pi's `renamеInput.setValue`), so the reader edits what
/// they see rather than retyping it - and an empty field is refused rather than
/// silently meaning "clear the title".
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RenameEdit {
    /// The session being renamed, by id.
    pub id: String,
    /// What has been typed so far.
    pub draft: String,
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
    /// The rename in progress, if any (gh #395 slice 4). While this is set the
    /// picker is a **one-field form**: every key goes to the draft or to
    /// `Enter`/`Escape`, so the delete keys and the cursor keys are dead - the key
    /// lock the delete confirm established, one mode deeper, because a rename that
    /// could delete a session or move to another row would be a destructive
    /// question disguised as a text field.
    pub rename: Option<RenameEdit>,
    /// A committed rename the store has not been read back for yet (gh #395 slice
    /// 4): `(id, title)`.
    ///
    /// A batch produced **before** the write landed carries the old title, and it
    /// can arrive after the commit - so the local edit stays authoritative until a
    /// snapshot agrees with it (or the row is gone). That is the whole race rule,
    /// in one field; `apply_batch` reconciles it before the view is rebuilt, so the
    /// tree, the filter and the row all see the new title.
    pending_rename: Option<(String, String)>,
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
    /// The conversation index (gh #395 slice 5), keyed by session id: what the
    /// query may match beyond a row's metadata.
    ///
    /// Lazy and batched: a session is read only when the query is non-empty and the
    /// row is in scope, the pass runs on the host's thread, and its chunks arrive
    /// through the same channel as the listing. `modified_ms` is the stamp the text
    /// was read for; the listing carries the current one, so "has it changed?" is a
    /// number comparison, not a file timestamp.
    index: std::collections::HashMap<String, IndexedText>,
    /// Ids an index pass was **asked** for and has not delivered yet, with the
    /// stamp they were asked at (gh #395 slice 5): one pass at a time, and a
    /// keystroke during it must not ask again.
    index_pending: std::collections::HashMap<String, u64>,
    /// How much of the running index pass has arrived (`processed`, `total`), or
    /// `None` when no pass is running. The header shows it as `Indexing n/m`.
    index_progress: Option<(usize, usize)>,
    /// Rows that matched **only** in their conversation, by entry index, with the
    /// snippet their row shows in place of the title (gh #395 slice 5). Computed by
    /// the same rebuild that computes `matches`, so a row's label and its reason
    /// cannot disagree.
    snippets: std::collections::HashMap<usize, String>,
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
            rename: None,
            pending_rename: None,
            matches,
            selected: 0,
            confirming: None,
            touched: false,
            processed: total,
            total: Some(total),
            done: true,
            pending_anchor: None,
            index: std::collections::HashMap::new(),
            index_pending: std::collections::HashMap::new(),
            index_progress: None,
            snippets: std::collections::HashMap::new(),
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
            rename: None,
            pending_rename: None,
            matches: Vec::new(),
            selected: 0,
            confirming: None,
            touched: false,
            processed: 0,
            total: None,
            done: false,
            pending_anchor: None,
            index: std::collections::HashMap::new(),
            index_pending: std::collections::HashMap::new(),
            index_progress: None,
            snippets: std::collections::HashMap::new(),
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
        self.apply_batches(vec![batch]);
    }

    /// Apply every batch a poll drained, and rebuild **once** (gh #395 slice 5).
    ///
    /// The poll drains a burst (up to 32 batches, and a few of those can carry a
    /// whole session's text each); rebuilding per batch would re-filter every row
    /// once per chunk and make a frame's cost scale with the burst rather than with
    /// the store. One absorb pass, then one settle: that is the "a burst is one
    /// repaint" rule from slice 3 extended to the work behind the repaint.
    pub fn apply_batches(&mut self, batches: Vec<SessionBatch>) {
        if batches.is_empty() {
            return;
        }
        let old_row = self.selected;
        let anchor = if self.touched { self.anchor() } else { None };
        for batch in batches {
            self.absorb(batch);
        }
        self.settle(old_row, anchor);
    }

    /// Take one batch's payload - a listing snapshot or index chunks - without
    /// touching the view; [`Self::settle`] rebuilds once for the whole burst.
    fn absorb(&mut self, batch: SessionBatch) {
        if batch.index {
            let mut settled = Vec::with_capacity(batch.texts.len());
            for text in batch.texts {
                // The stamp the pass was asked at is the listing's version of the
                // session: `modified_ms` describes the row, not the file, and it is
                // what the next listing snapshot is compared against.
                let stamp = self
                    .index_pending
                    .remove(&text.id)
                    .or_else(|| {
                        self.entries
                            .iter()
                            .find(|entry| entry.id == text.id)
                            .map(|entry| entry.modified_ms)
                    })
                    .unwrap_or_default();
                settled.push((text.id, stamp, text.text));
            }
            for (id, stamp, text) in settled {
                self.index.insert(
                    id,
                    IndexedText {
                        modified_ms: stamp,
                        lower: text.to_lowercase(),
                        original: text,
                    },
                );
            }
            self.index_progress = if batch.done {
                // The pass is over: whatever it did not deliver is asked for again
                // by the next query, so nothing stays "pending" forever.
                self.index_pending.clear();
                None
            } else {
                Some((batch.processed, batch.total))
            };
            return;
        }
        // A listing chunk means the channel was restarted, so any index pass that
        // was running on it is dead (the start replaced the receiver): its remaining
        // ids go back to "missing" and are asked for again when this listing
        // finishes. Leaving the progress flag set would strand them for good.
        self.index_pending.clear();
        self.index_progress = None;
        self.entries = batch.entries;
        self.processed = batch.processed;
        self.total = Some(batch.total);
        self.done = batch.done;
    }

    /// Rebuild the view after a burst and put the cursor back (gh #395 slices 3-5).
    ///
    /// The anchor rules are unchanged; what is new is that they run once per frame
    /// and that the index is pruned when the listing is complete, so a scope switch
    /// does not leave the other scope's text in memory.
    fn settle(&mut self, old_row: usize, anchor: Option<String>) {
        self.reconcile_rename();
        if self.done {
            let live: std::collections::HashSet<&str> =
                self.entries.iter().map(|entry| entry.id.as_str()).collect();
            self.index.retain(|id, _| live.contains(id.as_str()));
        }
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

    /// The sessions an **index pass** still owes the current query (gh #395 slice
    /// 5): no text yet, or text read for an older listing stamp.
    ///
    /// Every row in scope is asked for, not only the rows that match now: a session
    /// whose title says nothing and whose messages say everything can only be found
    /// once its text is in. Ids already asked for are excluded, so typing during a
    /// pass does not restart it; entries are in the caller's order, so the newest
    /// sessions are read first.
    pub fn missing_index(&self) -> Vec<(String, u64)> {
        if self.query.trim().is_empty() {
            return Vec::new();
        }
        self.entries
            .iter()
            .filter(|entry| !self.index_pending.contains_key(&entry.id))
            .filter(|entry| {
                self.index
                    .get(&entry.id)
                    .is_none_or(|indexed| indexed.modified_ms != entry.modified_ms)
            })
            .map(|entry| (entry.id.clone(), entry.modified_ms))
            .collect()
    }

    /// Record that an index pass was started for `wanted` (gh #395 slice 5), so the
    /// same ids are not asked for twice while it runs.
    pub fn mark_index_requested(&mut self, wanted: &[(String, u64)]) {
        self.index_pending = wanted.iter().cloned().collect();
        self.index_progress = Some((0, wanted.len()));
    }

    /// Whether an index pass is running (gh #395 slice 5). One at a time: a second
    /// start would replace the host's receiver and strand the first pass's ids.
    pub fn index_running(&self) -> bool {
        self.index_progress.is_some()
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
        self.rename = None;
        self.entries.clear();
        self.matches.clear();
        self.tree.clear();
        self.selected = 0;
        self.processed = 0;
        self.total = None;
        self.done = false;
        self.confirming = None;
        self.pending_anchor = None;
        // Gh #395 slice 5: the new listing replaces the host's receiver, so an
        // in-flight index pass is dead - its ids must be askable again. The text
        // itself is kept: the ids that survive the switch are still indexed.
        self.index_pending.clear();
        self.index_progress = None;
        self.snippets.clear();
    }

    /// Begin renaming the highlighted session (gh #395 slice 4). `false` when no
    /// row is highlighted, or when a delete confirm owns the keyboard.
    ///
    /// Entering is a **touch**: the reader has named a row, so the batches that
    /// land while they type re-anchor on that session instead of on the top row.
    pub fn begin_rename(&mut self) -> bool {
        if self.confirming.is_some() {
            return false;
        }
        let Some(entry) = self.selected_entry() else {
            return false;
        };
        let edit = RenameEdit {
            id: entry.id.clone(),
            draft: entry.title.clone(),
        };
        self.touch();
        self.rename = Some(edit);
        true
    }

    /// Append typed text or a paste to the draft (gh #395 slice 4).
    pub fn rename_type(&mut self, text: &str) {
        if let Some(edit) = self.rename.as_mut() {
            edit.draft.push_str(text);
        }
    }

    /// Delete the last character of the draft.
    pub fn rename_backspace(&mut self) {
        if let Some(edit) = self.rename.as_mut() {
            edit.draft.pop();
        }
    }

    /// Delete the word before the end of the draft - the composer's boundary, the
    /// same one the search box's `Ctrl+Backspace` uses.
    pub fn rename_word_kill(&mut self) {
        if let Some(edit) = self.rename.as_mut() {
            let chars: Vec<char> = edit.draft.chars().collect();
            let start = lca_tui::engine::text::word_start_before(&chars, chars.len());
            edit.draft = chars[..start].iter().collect();
        }
    }

    /// Leave the rename input without changing anything (gh #395 slice 4).
    ///
    /// `Escape` is **byte-identical** to the row before `Ctrl+R` by construction,
    /// not by a saved copy: the draft lives here, the row is painted from
    /// `entries`, and nothing writes to `entries` until the host accepts.
    pub fn cancel_rename(&mut self) {
        self.rename = None;
    }

    /// Show an accepted rename at once (gh #395 slice 4): the row carries the new
    /// title now, and stays authoritative over the snapshots produced before the
    /// write landed.
    pub fn rename_committed(&mut self, name: &str) {
        let Some(edit) = self.rename.take() else {
            return;
        };
        if let Some(entry) = self.entries.iter_mut().find(|entry| entry.id == edit.id) {
            entry.title = name.to_string();
        }
        self.pending_rename = Some((edit.id, name.to_string()));
        // The title is part of what a query matches, so the filtered view is
        // rebuilt; the anchor is the session, so the cursor does not move.
        self.refilter();
    }

    /// Keep a committed rename authoritative over a snapshot produced before the
    /// write landed, and retire the override when the store agrees (gh #395 slice
    /// 4). A row that has left the listing retires it too - there is nothing left
    /// for the local title to describe.
    fn reconcile_rename(&mut self) {
        let Some((id, title)) = self.pending_rename.clone() else {
            return;
        };
        let Some(entry) = self.entries.iter_mut().find(|entry| entry.id == id) else {
            self.pending_rename = None;
            return;
        };
        if entry.title == title {
            // The store caught up: from here its word is the truth again.
            self.pending_rename = None;
        } else {
            entry.title.clone_from(&title);
        }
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
        self.index.remove(id);
        self.index_pending.remove(id);
        self.reconcile_rename();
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

    /// The header's progress line (gh #395 slices 3 and 5).
    ///
    /// The listing comes first: until it has read the store's ids there are no rows
    /// to search. While the listing runs the line is `Loading n/m`, counting
    /// **read sessions** - so it reaches the total even when the listing hides empty
    /// sessions. Once the list is in, an index pass shows `Indexing n/m`: the rows
    /// are all there, and what is still arriving is the conversation text a query
    /// can match. Two different facts, two words, one row.
    pub fn loading_line(&self) -> Option<String> {
        if !self.done {
            return Some(match self.total {
                Some(total) => format!("  Loading {}/{}", self.processed, total),
                None => "  Loading …".to_string(),
            });
        }
        match self.index_progress {
            Some((processed, total)) if !self.query.trim().is_empty() => {
                Some(format!("  Indexing {processed}/{total}"))
            }
            _ => None,
        }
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
            self.snippets.clear();
        } else {
            self.tree.clear();
            // One parse for the whole view (gh #395 slice 5): a `re:` term used to
            // be recompiled for every row on every keystroke.
            let query = Query::parse(&self.query);
            let mut matches = Vec::new();
            let mut snippets = std::collections::HashMap::new();
            for (index, entry) in self.entries.iter().enumerate() {
                let text = self.index.get(&entry.id).map(|indexed| RowText {
                    lower: indexed.lower.as_str(),
                    original: indexed.original.as_str(),
                });
                match query.evidence(entry, text) {
                    Some(Evidence::Metadata) => matches.push(index),
                    Some(Evidence::Text(snippet)) => {
                        snippets.insert(index, snippet);
                        matches.push(index);
                    }
                    None => {}
                }
            }
            self.matches = matches;
            self.snippets = snippets;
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
                let snippet = self.snippets.get(&shape.entry).map(String::as_str);
                Some(compose_row(
                    &shape,
                    entry,
                    row == self.selected,
                    inner,
                    snippet,
                ))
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
    use lca_tui::engine::text::visible_width;
    use row::shorten_project;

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
        assert!(
            deep.starts_with("…/"),
            "the cut falls on a separator: {deep}"
        );
        assert!(deep.ends_with("pi-2"), "{deep}");
        assert!(visible_width(&deep) <= 24, "{deep}");
        let absolute = shorten_project("/home/debian/projects/lca", 24);
        assert_eq!(
            absolute, "…/debian/projects/lca",
            "as much as fits, cut on a separator so no component is half a word"
        );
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
