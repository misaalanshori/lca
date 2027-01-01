//! The model catalog snapshot and the async `/model` picker path,
//! split from `chat_commands.rs` (the 1,200-line ceiling): gh #233's
//! lazy snapshot plus gh #232's background discovery and loader.

use std::sync::Arc;

use super::chat::Chat;
use crate::chat_pickers::{ModelPicker, ModelRefreshStatus};

impl Chat {
    /// The models `/model` should offer: the host's live list when one is
    /// wired, else the startup snapshot (a login's discovery reaches the
    /// picker without a restart). Rows, not bare ids: the label decorates,
    /// the id stays raw (G2).
    pub fn model_rows(&self) -> Vec<crate::state::ModelRow> {
        self.world
            .options
            .hooks
            .models
            .as_ref()
            .map(|list| list())
            .unwrap_or_else(|| self.world.options.models.clone())
    }

    /// Read the snapshot without enumerating (gh #232): the instant
    /// `/model` path never calls the hook on the UI thread. `None`
    /// means unlisted; `Some` empty means listed-but-empty (an
    /// endpoint still waiting on consent).
    pub(crate) fn model_rows_snapshot(&self) -> Option<Vec<crate::state::ModelRow>> {
        self.model_rows_cache.clone()
    }

    /// The chosen-rotation ids from the scoped-models hook (gh #396).
    fn chosen_model_ids(&self, rows: &[crate::state::ModelRow]) -> Vec<String> {
        match &self.world.options.hooks.scoped_models {
            Some(list) => list()
                .into_iter()
                .filter(|row| row.enabled)
                .map(|row| row.id)
                .collect(),
            None => rows.iter().map(|row| row.id.clone()).collect(),
        }
    }

    /// Whether the cached catalog is older than ten minutes (gh #396).
    fn catalog_is_stale(&self) -> bool {
        const TTL: std::time::Duration = std::time::Duration::from_secs(600);
        self.model_rows_fetched_at
            .is_none_or(|at| at.elapsed() >= TTL)
    }

    /// Ask the providers in the background (gh #396): `model_refresh` when
    /// wired, else the plain `models` hook.
    fn spawn_model_refresh(&mut self) {
        if self.model_refresh.is_some() {
            return;
        }
        let refresh = self.world.options.hooks.model_refresh.clone();
        let fallback = self.world.options.hooks.models.clone();
        if refresh.is_none() && fallback.is_none() {
            return;
        }
        let (tx, rx) = std::sync::mpsc::channel();
        self.model_refresh = Some(rx);
        std::thread::spawn(move || {
            let result = match refresh {
                Some(refresh) => refresh(),
                None => Ok(fallback.map(|list| list()).unwrap_or_default()),
            };
            let _ = tx.send(result);
        });
    }

    /// Open the picker instantly (gh #232): snapshot rows show on the
    /// same frame with no refresh; a missing (or empty) snapshot opens
    /// a loading picker and enumerates on a background thread, which
    /// `poll_model_refresh` collects. Never blocks on providers. A
    /// host without a list hook gets the startup snapshot (a cheap
    /// clone); empty still falls through to consent below.
    ///
    /// Gh #396: a stored list older than ten minutes still opens at once and
    /// starts a background refresh; the footer names its state.
    pub(crate) fn open_model_picker(&mut self) {
        // A usable snapshot answers on the same frame; missing or
        // listed-but-empty falls to the loader below (consent may
        // still answer).
        match self.model_rows_snapshot() {
            Some(rows) if !rows.is_empty() => {
                let mut picker = ModelPicker::new(rows.clone());
                picker.loading = false;
                let chosen = self.chosen_model_ids(&rows);
                picker.chosen_ids = chosen;
                // Gh #396 rule 4: a defined unfiltered order, not catalog order.
                let current = self.model_label();
                picker.reset_order(Some(&current), None);
                let can_refresh = self.world.options.hooks.model_refresh.is_some()
                    || self.world.options.hooks.models.is_some();
                let stale = self.catalog_is_stale() && can_refresh;
                if stale {
                    picker.refresh_status = ModelRefreshStatus::Refreshing;
                }
                self.world.overlays.set(picker);
                if stale {
                    self.spawn_model_refresh();
                }
                return;
            }
            _ => {}
        }
        let Some(list) = self.world.options.hooks.models.clone() else {
            let rows = self.world.options.models.clone();
            if !rows.is_empty() {
                let mut picker = ModelPicker::new(rows.clone());
                let chosen = self.chosen_model_ids(&rows);
                picker.chosen_ids = chosen;
                let current = self.model_label();
                picker.reset_order(Some(&current), None);
                self.world.overlays.set(picker);
            }
            return;
        };
        let mut picker = ModelPicker::new(Vec::new());
        picker.loading = true;
        picker.refresh_status = ModelRefreshStatus::Refreshing;
        self.world.overlays.set(picker);
        let _ = list;
        self.spawn_model_refresh();
    }

    /// Collect a landed background discovery (gh #232): stash the
    /// snapshot, fill an open loading picker in place (the query and
    /// cursor survive via `refilter`), and on an empty discovery close
    /// the loader and run the extension `model` command so endpoint
    /// consent (gh #31) still fires. Returns `true` when rows landed.
    pub(crate) fn poll_model_refresh(&mut self) -> bool {
        let result = match self.model_refresh.as_ref().map(|rx| rx.try_recv()) {
            Some(Ok(result)) => result,
            _ => return false,
        };
        self.model_refresh = None;
        self.apply_model_refresh(result);
        true
    }

    /// The blocking drain tests use to make the background arrival
    /// deterministic (the hook answers instantly there).
    #[cfg(test)]
    pub(crate) fn drain_model_refresh(&mut self) {
        let result = self.model_refresh.take().and_then(|rx| rx.recv().ok());
        if let Some(result) = result {
            self.apply_model_refresh(result);
        }
    }

    /// Apply one background refresh result (gh #396).
    fn apply_model_refresh(&mut self, result: Result<Vec<crate::state::ModelRow>, String>) {
        match result {
            Err(provider) => {
                let initial_empty = self
                    .world
                    .overlays
                    .get::<ModelPicker>()
                    .is_some_and(|picker| picker.loading && picker.models.is_empty());
                if initial_empty {
                    self.world.overlays.clear::<ModelPicker>();
                    self.dispatch_extension_command("model", "");
                } else if let Some(picker) = self.world.overlays.get_mut::<ModelPicker>() {
                    picker.loading = false;
                    picker.refresh_status = ModelRefreshStatus::Failed(provider);
                }
            }
            Ok(rows) => self.apply_model_rows(rows),
        }
    }

    /// Stash arriving rows and settle the open picker (gh #232).
    fn apply_model_rows(&mut self, rows: Vec<crate::state::ModelRow>) {
        self.model_rows_cache = Some(rows.clone());
        self.model_rows_fetched_at = Some(std::time::Instant::now());
        // Read the active model before borrowing the picker (gh #396).
        let current = self.model_label();
        let chosen = self.chosen_model_ids(&rows);
        let Some(picker) = self.world.overlays.get_mut::<ModelPicker>() else {
            return;
        };
        let was_loading = picker.loading;
        if rows.is_empty() {
            if was_loading {
                self.world.overlays.clear::<ModelPicker>();
                self.dispatch_extension_command("model", "");
            } else {
                picker.refresh_status = ModelRefreshStatus::Updated;
            }
            return;
        }
        picker.loading = false;
        picker.replace_rows(rows, Some(&current), chosen);
        picker.refresh_status = ModelRefreshStatus::Updated;
    }

    /// Clear the catalog snapshot (gh #233): login, switch, grant,
    /// reload, and scope events all change what providers offer, so
    /// the next `/model` re-enumerates. A pending background arrival
    /// dies with it (gh #232): its rows predate the event.
    pub(crate) fn invalidate_models(&mut self) {
        self.model_rows_cache = None;
        self.model_rows_fetched_at = None;
        self.model_refresh = None;
    }
}

/// One structured row of the live session's entry tree (gh #231):
/// the DAG navigator paints connectors, markers, and filters from
/// this, never by sniffing text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TreeRow {
    /// The record navigating here branches at.
    pub id: String,
    /// Nesting depth in the pre-order row list.
    pub depth: usize,
    /// The record kind (filtering and role markers read this).
    pub kind: TreeRowKind,
    /// One-line row body, bare of kind markers.
    pub text: String,
    /// The resolved label of the tool call a [`TreeRowKind::Tool`] row
    /// answers, when the log carries the call (gh #394 fix 3):
    /// `[read: src/main.rs:1-50]`. `None` on every other kind.
    pub call: Option<String>,
    /// The live bookmark on this record, when one names it.
    pub label: Option<String>,
    /// Whether the record is on the live chain.
    pub live: bool,
    /// Whether the record is the live *leaf* - the deepest record on the
    /// live chain, which the navigator's cursor opens on and which no
    /// filter may hide (gh #394 fix 3, pi's `currentLeafId` exemption).
    /// `live` alone is not enough: every record on the active path is
    /// live, and only the tip is the leaf.
    pub live_leaf: bool,
}

/// The record kind behind a [`TreeRow`] (gh #231).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TreeRowKind {
    /// A user prompt.
    User,
    /// An assistant reply (`(tool call)` marks a textless one).
    Assistant,
    /// A tool call or result.
    Tool,
    /// A branch summary landmark.
    Summary,
    /// A compaction landmark.
    Compaction,
    /// Extension state (gh #137).
    Custom,
    /// An extension context injection (gh #137).
    CustomMessage,
}

/// Returns the live session's entry tree as structured rows,
/// oldest-first in pre-order (gh #231, FR-UI-16).
pub type SessionTree = Arc<dyn Fn() -> Vec<TreeRow> + Send + Sync>;
/// Reads the configured tree filter mode (`ui.tree_filter_mode`, gh
/// #231): the navigator opens on this mode, `f` cycles from it.
pub type TreeFilterMode = Arc<dyn Fn() -> String + Send + Sync>;
/// Bookmark a record by id under a name, returning the notice to
/// show; an empty name clears the bookmark (gh #231, FR-SESS-10).
pub type LabelRecord = Arc<dyn Fn(&str, &str) -> Result<String, String> + Send + Sync>;
