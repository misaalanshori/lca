//! Identity for a session tab (gh #726).
//!
//! Work that outlives one call - a running turn, a compaction, a branch summary,
//! a `!` command, a dialog command and the compaction queue - belongs to the tab
//! that started it. A bar position moves whenever a tab to the left closes; a
//! session id changes on `/resume`, `/fork`, `/clone` and `/jump`, and two tabs
//! may show one session. So the owner is a number minted once per open tab and
//! never reused in a run.

use super::chat::Chat;

/// Which tab, for as long as it is open. Not its position, which a close shifts,
/// and not its session, which `/resume` changes. Never reused in a run (gh #726).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct TabId(u64);

/// Work that still writes into a tab (gh #726).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum TabWork {
    /// A running turn (background or visible).
    Turn,
    /// A `/compact` started in this tab.
    Compaction,
    /// A `/tree` branch summary started in this tab.
    BranchSummary,
    /// A `!`/`!!` command or a dialog command started in this tab.
    Command,
}

impl Chat {
    /// Mint the next tab number. A fresh number for every tab ever opened in
    /// this run, so a closed tab's id can never match a later one.
    pub(crate) fn new_tab_id(&mut self) -> TabId {
        let id = TabId(self.next_tab_id);
        self.next_tab_id = self.next_tab_id.saturating_add(1);
        id
    }

    /// The visible tab's id.
    pub(crate) fn visible_tab(&self) -> TabId {
        self.tabs
            .get(self.active_tab)
            .map(|tab| tab.id)
            .unwrap_or(TabId(0))
    }

    /// The tab whose live state is loaded on `Chat` right now.
    pub(crate) fn live_tab_id(&self) -> TabId {
        self.tabs
            .get(self.live_tab)
            .map(|tab| tab.id)
            .unwrap_or(TabId(0))
    }

    /// The position of `tab` in the bar, or `None` when that tab is closed.
    pub(crate) fn tab_index(&self, tab: TabId) -> Option<usize> {
        self.tabs.iter().position(|row| row.id == tab)
    }

    /// Whether `tab` owns the compaction that is running (gh #726). Without a
    /// stored owner the live tab owns it, as for an embedder that only sets the
    /// flag.
    pub(crate) fn tab_is_compacting(&self, tab: TabId) -> bool {
        self.compacting && self.compacting_owner() == tab
    }

    /// The work still writing into `tab`, in precedence order (gh #726): a
    /// turn, then a compaction, a branch summary, a command.
    pub(crate) fn tab_work(&self, tab: TabId) -> Option<TabWork> {
        let index = self.tab_index(tab)?;
        let row = &self.tabs[index];
        if row.running || (self.turn_running && self.turn_tab.is_none_or(|owner| owner == tab)) {
            return Some(TabWork::Turn);
        }
        if self.tab_is_compacting(tab) {
            return Some(TabWork::Compaction);
        }
        if self.summarizing_branch
            && self
                .branch_summary_target
                .as_ref()
                .is_some_and(|(owner, _)| *owner == tab)
        {
            return Some(TabWork::BranchSummary);
        }
        if self.shell.as_ref().is_some_and(|run| run.tab == tab) {
            return Some(TabWork::Command);
        }
        None
    }

    /// Refuse an in-place session change when the visible tab has work that owns
    /// its session (gh #726). `turn_text` is the refusal a running turn has
    /// always shown. A `!`/dialog command is allowed to change the session, as
    /// before.
    pub(crate) fn refuse_session_change(&mut self, turn_text: &str) -> bool {
        match self.tab_work(self.visible_tab()) {
            Some(TabWork::Turn) => {
                self.say(turn_text.to_string());
                true
            }
            Some(TabWork::Compaction) => {
                self.say("this tab is compacting; wait until it finishes".to_string());
                true
            }
            Some(TabWork::BranchSummary) => {
                self.say("this tab is summarizing a branch; wait until it finishes".to_string());
                true
            }
            Some(TabWork::Command) | None => false,
        }
    }
}
