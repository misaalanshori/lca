//! The `/model` picker state (gh #396): scope row, ranked query, detail-line
//! entry and background refresh status. Split from `chat_pickers.rs` at gate
//! 11's ceiling; the public path stays `crate::chat_pickers::ModelPicker`.

/// What the `/model` picker's refresh footer says (gh #396).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum ModelRefreshStatus {
    /// No refresh has run this open.
    #[default]
    Idle,
    /// Providers are being asked in the background.
    Refreshing,
    /// The background refresh landed.
    Updated,
    /// The refresh failed; the string names the provider.
    Failed(String),
}

impl ModelRefreshStatus {
    /// The footer words for this state (gh #396).
    #[must_use]
    pub fn label(&self) -> Option<String> {
        match self {
            ModelRefreshStatus::Idle => None,
            ModelRefreshStatus::Refreshing => Some("refreshing…".to_string()),
            ModelRefreshStatus::Updated => Some("updated".to_string()),
            ModelRefreshStatus::Failed(provider) => Some(format!("could not refresh: {provider}")),
        }
    }
}

/// The `/model` picker (R9): a searchable list of the provider's models,
/// pi's `model-selector.ts` shape (minus the catalog refresh, which the
/// host does at startup).
pub struct ModelPicker {
    /// Every offered row, with the provider its search needs (gh #396).
    /// Selection returns the id; rendering shows the label (G2: labels are
    /// display-only - which is why the label could not be searched as the
    /// identity).
    pub models: Vec<crate::chat_model_search::ModelEntry>,
    /// Every model before the scope filter (gh #396), so Tab can switch to the
    /// chosen rotation and back without losing rows.
    pub all_models: Vec<crate::chat_model_search::ModelEntry>,
    /// The ids in the chosen rotation (`scope: chosen (n)`).
    pub chosen_ids: Vec<String>,
    /// `true` shows every model, `false` only the chosen rotation.
    pub scope_all: bool,
    /// The typed search query.
    pub query: String,
    /// The indices into `models` that match.
    pub matches: Vec<usize>,
    /// The highlighted row (an index into `matches`).
    pub selected: usize,
    /// A background discovery is still running (gh #232): the body
    /// shows a loading line until the rows land.
    pub loading: bool,
    /// The background refresh footer state (gh #396).
    pub refresh_status: ModelRefreshStatus,
    /// The spinner frame's clock (bumped by `Chat::tick` on its 80 ms
    /// cadence while `loading` holds).
    pub loading_advanced: std::time::Instant,
    /// The visible spinner frame.
    pub loading_frame: usize,
}

impl ModelPicker {
    /// Open the picker over `(id, label, provider)` rows (gh #396).
    pub fn new(models: Vec<crate::state::ModelRow>) -> ModelPicker {
        let matches = (0..models.len()).collect();
        let chosen_ids = models.iter().map(|entry| entry.id.clone()).collect();
        ModelPicker {
            all_models: models.clone(),
            models,
            chosen_ids,
            scope_all: true,
            query: String::new(),
            matches,
            selected: 0,
            loading: false,
            refresh_status: ModelRefreshStatus::Idle,
            loading_advanced: std::time::Instant::now(),
            loading_frame: 0,
        }
    }

    /// Set the chosen-rotation ids used by the `chosen (n)` scope (gh #396).
    pub fn set_chosen_ids(&mut self, ids: Vec<String>) {
        self.chosen_ids = ids;
        self.apply_scope();
    }

    /// The rows for the current scope from `all_models`.
    fn scoped_rows(&self) -> Vec<crate::chat_model_search::ModelEntry> {
        if self.scope_all {
            return self.all_models.clone();
        }
        self.all_models
            .iter()
            .filter(|entry| {
                self.chosen_ids.iter().any(|id| {
                    id == &entry.id
                        || entry.id.ends_with(&format!("/{id}"))
                        || id.ends_with(&format!("/{}", entry.id))
                })
            })
            .cloned()
            .collect()
    }

    /// Rebuild `models` for the current scope, keeping the highlighted model
    /// by id and the query (gh #396).
    pub fn apply_scope(&mut self) {
        let held = self.selected_model().map(str::to_string);
        self.models = self.scoped_rows();
        self.refilter();
        if let Some(id) = held
            && let Some(index) = self
                .matches
                .iter()
                .position(|model| self.models.get(*model).is_some_and(|entry| entry.id == id))
        {
            self.selected = index;
        } else {
            self.selected = self.selected.min(self.matches.len().saturating_sub(1));
        }
    }

    /// Toggle `scope: all` ↔ `scope: chosen (n)` (gh #396, Tab).
    pub fn toggle_scope(&mut self) {
        self.scope_all = !self.scope_all;
        self.apply_scope();
    }

    /// The scope row's text: `scope: all` or `scope: chosen (n)`.
    #[must_use]
    pub fn scope_label(&self) -> String {
        if self.scope_all {
            "scope: all".to_string()
        } else {
            format!("scope: chosen ({})", self.chosen_ids.len())
        }
    }

    /// The highlighted entry itself, for the detail line (gh #396).
    #[must_use]
    pub fn selected_entry(&self) -> Option<&crate::chat_model_search::ModelEntry> {
        self.matches
            .get(self.selected)
            .and_then(|index| self.models.get(*index))
    }

    /// Replace the whole list after a background refresh, preserving the
    /// highlighted model by id and the query (gh #396).
    pub fn replace_rows(
        &mut self,
        rows: Vec<crate::state::ModelRow>,
        current: Option<&str>,
        chosen_ids: Vec<String>,
    ) {
        let held = self.selected_model().map(str::to_string);
        let ordered = crate::chat_model_search::default_order(&rows, current, None);
        self.all_models = ordered
            .into_iter()
            .filter_map(|index| rows.get(index).cloned())
            .collect();
        self.chosen_ids = chosen_ids;
        self.models = self.scoped_rows();
        self.refilter();
        if let Some(id) = held
            && let Some(index) = self
                .matches
                .iter()
                .position(|model| self.models.get(*model).is_some_and(|entry| entry.id == id))
        {
            self.selected = index;
        } else {
            self.selected = self.selected.min(self.matches.len().saturating_sub(1));
        }
    }

    /// Advance the loading spinner (gh #232): one frame per 80 ms
    /// cadence while a background discovery runs. Returns `true` when
    /// the frame moved, so the loop knows to repaint.
    pub fn tick(&mut self) -> bool {
        if !self.loading || self.loading_advanced.elapsed() < crate::separator::FRAME_MS {
            return false;
        }
        self.loading_frame += 1;
        self.loading_advanced = std::time::Instant::now();
        true
    }

    /// Re-filter after a query change, keeping the selection in range.
    ///
    /// Gh #396: the match is over the model's **identity** (provider, `provider/id`,
    /// bare id) and the result is **scored**, not merely filtered. The old
    /// `label.contains(query)` could not tell `openai/gpt-5` from
    /// `openrouter/openai/gpt-5` - the proxy's label contains the direct entry's
    /// whole name - and it could not see a transposition.
    pub fn refilter(&mut self) {
        self.matches = crate::chat_model_search::rank(&self.models, &self.query);
        if self.selected >= self.matches.len() {
            self.selected = self.matches.len().saturating_sub(1);
        }
    }

    /// Apply the defined unfiltered order (current, then default, then
    /// alphabetical) and clear the query (gh #396 rule 4).
    ///
    /// Called when the picker opens and when a query is cleared, so the order a
    /// reader sees is defined rather than "whatever order the catalog arrived in".
    pub fn reset_order(&mut self, current: Option<&str>, default: Option<&str>) {
        let source = if self.all_models.is_empty() {
            &self.models
        } else {
            &self.all_models
        };
        let ordered = crate::chat_model_search::default_order(source, current, default);
        let reordered: Vec<crate::chat_model_search::ModelEntry> = ordered
            .iter()
            .filter_map(|index| source.get(*index).cloned())
            .collect();
        self.all_models = reordered;
        self.models = self.scoped_rows();
        self.query.clear();
        self.refilter();
        // The current model leads the unfiltered list, so its row is the start.
        self.selected = 0;
    }

    /// The highlighted row's raw id, when any: what selection passes on.
    pub fn selected_model(&self) -> Option<&str> {
        self.matches
            .get(self.selected)
            .and_then(|index| self.models.get(*index))
            .map(|entry| entry.id.as_str())
    }
}
