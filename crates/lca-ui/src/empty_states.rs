//! Empty-state and collection-value copy (gh #397 slice 4).
//!
//! One catalogue, so a list's empty branch names what to do next instead of
//! only saying something is absent, and a new list cannot quietly skip the
//! audit: the macro that defines [`EmptySurface`] also defines [`EmptySurface::ALL`]
//! and its copy, and the table-driven test walks `ALL` and renders every
//! surface. A variant cannot be added without a copy string and a test row.
//!
//! The two copy rules live here:
//! - **empty states name the next action** - a slash command, a key, or a
//!   concrete next step (the issue's `No models available — Log in…` shape);
//! - **collection-valued settings summarize as `none` or `N configured`** -
//!   never a blank, a raw join, or a one-off table dump.

macro_rules! empty_surfaces {
    ($( $(#[$meta:meta])* $variant:ident => $copy:expr ),+ $(,)?) => {
        /// One list surface that can be empty in the interface.
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
        pub enum EmptySurface {
            $( $(#[$meta])* $variant, )+
        }

        impl EmptySurface {
            /// Every surface the catalogue covers, derived from this one
            /// declaration. A new list must add its row here.
            pub const ALL: &'static [EmptySurface] = &[$(EmptySurface::$variant),+];

            /// The copy for this empty surface.
            #[must_use]
            pub const fn text(self) -> &'static str {
                match self {
                    $(Self::$variant => $copy,)+
                }
            }
        }
    };
}

empty_surfaces! {
    /// `/model` with no models offered.
    ModelNoModels => "(no models available - /login signs in, /reload re-reads)",
    /// `/model` with models, but the search matches none.
    ModelNoMatches => "(no models match - esc clears the search)",
    /// `/settings` with a filter that matches no row.
    SettingsNoMatches => "No matching settings - esc clears the search",
    /// `/extensions` hub with a filter that matches no row.
    ExtensionsNoMatches => "(no extensions match - esc clears the search)",
    /// `/extensions` hub with no installed or catalog rows.
    ExtensionsEmpty => "(no extensions available - /reload retries the catalog)",
    /// `/mcp` manager with no configured servers.
    McpNoServers => "no MCP servers configured - add one with `lca mcp add` (see the authoring guide)",
    /// A server detail's tool inspector with no tools.
    McpNoTools => "(this server offers no tools - esc goes back)",
    /// `/config` with no resources in the shown scope.
    ConfigNoResources => "no resources in this scope - tab switches scope, /reload re-reads",
    /// `/resume` current scope, empty query.
    ResumeNoSessionsHere => "(no sessions in this folder - tab for all projects)",
    /// `/resume` all-projects scope, empty query.
    ResumeNoSessionsAnywhere => "(no sessions in any project yet - esc closes)",
    /// `/resume` current scope, query matches nothing.
    ResumeNoMatchesHere => "(no matches here - tab to search all projects)",
    /// `/resume` all-projects scope, query matches nothing.
    ResumeNoMatchesAnywhere => "(no matches in any project - esc clears the search)",
    /// `/resume` invoked when the host has no sessions at all.
    ResumeOpenEmpty => "no sessions yet - start a prompt to record one",
    /// `/tree` navigator with a filter that matches nothing.
    TreeNoMatches => "(no matches - f cycles the filter, esc closes)",
    /// `/grants` when the project has no recorded grants.
    GrantsEmpty => "no grants recorded for this project - approve a prompt or run /permissions to add a rule",
    /// `/scoped-models` when no models are offered.
    ScopedModelsEmpty => "no models to scope - /login signs in",
    /// `/persona` when no bundles are defined.
    PersonasEmpty => "no personas defined - add [personas.<name>] to your config",
    /// A host `select` dialog whose filter matches nothing.
    DialogSelectNoMatches => "(no matches - esc closes, type to edit the filter)",
    /// Transcript search readout with no matches.
    TranscriptSearchNoMatches => "(no matches - esc closes the search)",
}

/// The copy for an empty surface.
#[must_use]
pub fn empty_state(surface: EmptySurface) -> &'static str {
    surface.text()
}

/// A collection-valued setting's one-line summary (gh #397 slice 4): `none`
/// when empty, otherwise `N configured`.
#[must_use]
pub fn collection_summary(count: usize) -> String {
    if count == 0 {
        "none".to_string()
    } else {
        format!("{count} configured")
    }
}
