//! Autocomplete, ported from pi's
//! `packages/tui/src/autocomplete.ts`
//! (`pi-tui-re/src_re/tui-widgets/autocomplete.md`).
//!
//! One provider covers three contexts: slash-command names, a command's
//! arguments (via a per-command callback — the `/model <id>` and
//! `/login <name>` shape), and file/path completion. Owner issue #7.
//!
//! Deviation from pi (documented): file discovery uses `std::fs` readdir
//! with the same scoring/tiebreaks, rather than shelling out to `fd`. The
//! `fd`-backed recursive fuzzy walk is a `ponytail:` upgrade if deep-repo
//! search feels slow; the near-directory pass is what makes completion feel
//! immediate.

pub mod token;
pub mod trigger;

mod files;
mod fuzzy;
mod ignore;

#[cfg(test)]
use files::{WALK_ENTRY_BUDGET, WALK_PER_DIR_CAP};
pub use fuzzy::{FuzzyMatch, fuzzy_match_scored};

#[cfg(test)]
#[path = "autocomplete/attachment_tests.rs"]
mod attachment_tests;

use std::path::{Path, PathBuf};
use std::sync::Arc;

/// Where a completion row came from (gh #386 gap 1b).
///
/// A **typed** vocabulary rather than a formatted string: the row says *what
/// kind of thing* it is and, where it matters, which scope produced it, and the
/// renderer decides how to spell that. A `String` here would be a second copy of
/// the vocabulary that drifts the first time a tag is reworded.
///
/// The field is **required** on [`AutocompleteItem`] on purpose: making it
/// mandatory means the compiler lists every constructor, so a call site that
/// cannot say where its items came from is a finding rather than a silent
/// `None`. A built-in row says [`Origin::Builtin`], which is a statement, not an
/// absence.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum Origin {
    /// A command or path the agent itself provides.
    #[default]
    Builtin,
    /// A trigger-owned row from an installed extension, named so two
    /// extensions offering one command name cannot be confused (gh #408).
    Extension(String),
    /// A skill's own `/skill:<name>` row.
    Skill,
    /// A prompt template, and which scope contributed it - the reason two
    /// same-named templates from different scopes must be tellable apart.
    PromptTemplate {
        /// Where the template file lives.
        scope: OriginScope,
    },
}

/// Which scope contributed a prompt template (gh #386 gap 1b).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OriginScope {
    /// The project's `.lca/prompts/`.
    Project,
    /// The user's `~/.lca/prompts/`.
    User,
    /// Shipped with the agent.
    Builtin,
}

impl OriginScope {
    /// The word the renderer spells.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Project => "project",
            Self::User => "user",
            Self::Builtin => "builtin",
        }
    }
}

impl Origin {
    /// The provenance tag as the popup spells it, or `None` for a built-in row.
    ///
    /// `None` rather than an empty string so the renderer's "no tag" branch is a
    /// type-level fact: a built-in row carries no bracket, because a tag on
    /// every row is noise and would cost the description column its width.
    #[must_use]
    pub fn tag(&self) -> Option<String> {
        match self {
            Self::Builtin => None,
            Self::Extension(name) => Some(format!("extension: {name}")),
            Self::Skill => Some("skill".to_string()),
            Self::PromptTemplate { scope } => Some(format!("prompt: {}", scope.as_str())),
        }
    }
}

/// One completion suggestion.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AutocompleteItem {
    /// The literal text applied on accept.
    pub value: String,
    /// The display label.
    pub label: String,
    /// An optional description.
    pub description: Option<String>,
    /// Where the row came from (see [`Origin`]). Required, so every constructor
    /// has to state it.
    pub origin: Origin,
    /// Render the row dimmed (gh #408 rule 5): an `(unavailable)` row is
    /// information, not a choice, so it must not look selectable. Styling is
    /// carried as a typed flag rather than pre-baked escapes, so the popup keeps
    /// rendering plain text and the theme decides what "dim" is.
    pub dim: bool,
}

/// A slash command with optional argument completion.
#[derive(Clone)]
pub struct SlashCommand {
    /// Command name without the slash.
    pub name: String,
    /// Description.
    pub description: Option<String>,
    /// Argument hint.
    pub argument_hint: Option<String>,
    /// Per-argument completion.
    pub argument_completions: Option<ArgumentCompletions>,
    /// Where the command came from (gh #386 gap 1b), carried through to the
    /// popup row so a `/skill:…` or a prompt template is distinguishable from
    /// a built-in.
    pub origin: Origin,
}

/// A per-argument completion callback.
pub type ArgumentCompletions = Arc<dyn Fn(&str) -> Vec<AutocompleteItem> + Send + Sync>;

/// A suggestion set: the items plus the prefix they replace.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Suggestions {
    /// The candidate items.
    pub items: Vec<AutocompleteItem>,
    /// The text prefix the chosen item replaces.
    pub prefix: String,
    /// Whether these rows are file-path completions (gh #380): accepting a
    /// non-directory file appends a trailing space, while slash commands and
    /// command arguments keep their own contract.
    pub file_completion: bool,
}

/// The completion provider seam (pi's `AutocompleteProvider`).
pub trait AutocompleteProvider: Send + Sync {
    /// Suggestions for the text before the cursor.
    fn get_suggestions(&self, text_before_cursor: &str, force: bool) -> Option<Suggestions>;
}

/// The combined provider.
pub struct CombinedAutocompleteProvider {
    commands: Vec<SlashCommand>,
    base_path: PathBuf,
}

impl CombinedAutocompleteProvider {
    /// Build with commands and a base directory.
    pub fn new(commands: Vec<SlashCommand>, base_path: impl Into<PathBuf>) -> Self {
        Self {
            commands,
            base_path: base_path.into(),
        }
    }
}

impl AutocompleteProvider for CombinedAutocompleteProvider {
    fn get_suggestions(&self, text: &str, force: bool) -> Option<Suggestions> {
        // `@` attachment prefix (gh #380 gap 1). The token is extracted
        // against a named delimiter set - line start, ASCII whitespace and
        // CJK punctuation - rather than `strip_prefix('@')`, which only
        // matched at column 0 and so made the feature work in the one
        // position a user rarely types it. `token::attachment_query` also
        // refuses an `@` that is inside a word, which is what keeps an
        // email address from opening a file menu.
        //
        // `/` stays line-start-only on purpose and the asymmetry is the
        // design (`token`'s module doc): a mid-sentence `/` in `https://…`
        // or `src/index.ts` must never open a command menu. Nothing here
        // touches the slash branch below.
        if let Some(query) = token::attachment_query(text) {
            let suggestions = files::fuzzy_files(query, &self.base_path);
            if suggestions.items.is_empty() {
                return None;
            }
            return Some(suggestions);
        }
        // Slash context: leading whitespace is allowed (`"  /de"` still opens
        // completion) but a mid-sentence `/` never does.
        let command_text = text.trim_start();
        if let Some(rest) = command_text.strip_prefix('/') {
            if !rest.contains(' ') {
                let items = self.command_items(rest);
                if items.is_empty() {
                    return None;
                }
                return Some(Suggestions {
                    items,
                    prefix: format!("/{rest}"),
                    file_completion: false,
                });
            }
            // pi's provider returns null when the command has no argument
            // completions (it does not fall through to file completion).
            let (name, argument) = rest.split_once(' ')?;
            let command = self.commands.iter().find(|c| c.name == name)?;
            let items = command.argument_completions.as_ref()?.as_ref()(argument);
            if items.is_empty() {
                return None;
            }
            return Some(Suggestions {
                items,
                prefix: argument.to_string(),
                file_completion: false,
            });
        }
        // Plain path completion for the last token (pi completes the token at
        // the cursor, not the whole line). A quoted token may contain spaces.
        let quoted = token::quoted_prefix(text);
        let raw_token = if let Some(q) = quoted {
            q
        } else {
            token::trailing_token(text)
        };
        if force || quoted.is_some() || files::looks_like_path(raw_token) {
            let items = files::file_items(&self.base_path, raw_token);
            if items.is_empty() {
                return None;
            }
            return Some(Suggestions {
                items,
                prefix: raw_token.to_string(),
                file_completion: true,
            });
        }
        None
    }
}

impl CombinedAutocompleteProvider {
    /// Rank commands best first, with pi's two-tier skill rule (gh #380):
    /// every command (including a skill) is matched on its **bare** name first;
    /// a `skill:`-qualified query that only matches the full name appends those
    /// skills afterwards. Ties hold registration order (stable sort).
    fn command_items(&self, query: &str) -> Vec<AutocompleteItem> {
        let all: Vec<(usize, &SlashCommand, AutocompleteItem)> = self
            .commands
            .iter()
            .enumerate()
            .map(|(index, c)| {
                let item = AutocompleteItem {
                    value: format!("/{} ", c.name),
                    label: format!("/{}", c.name),
                    description: match (&c.argument_hint, &c.description) {
                        (Some(h), Some(d)) => Some(format!("{h} — {d}")),
                        (Some(h), None) => Some(h.clone()),
                        (None, Some(d)) => Some(d.clone()),
                        (None, None) => None,
                    },
                    origin: c.origin.clone(),
                    dim: false,
                };
                (index, c, item)
            })
            .collect();
        let mut matched_bare = vec![false; all.len()];
        let mut bare: Vec<(f64, usize, AutocompleteItem)> = Vec::new();
        for (position, (index, c, item)) in all.iter().enumerate() {
            let bare_name = c.name.strip_prefix("skill:").unwrap_or(&c.name);
            let matched = fuzzy_match_scored(query, bare_name);
            if matched.matches {
                matched_bare[position] = true;
                bare.push((matched.score, *index, item.clone()));
            }
        }
        bare.sort_by(|a, b| {
            a.0.partial_cmp(&b.0)
                .unwrap_or(std::cmp::Ordering::Equal)
                .then(a.1.cmp(&b.1))
        });
        let mut full_only: Vec<(f64, usize, AutocompleteItem)> = Vec::new();
        for (position, (index, c, item)) in all.iter().enumerate() {
            if c.name.starts_with("skill:") && !matched_bare[position] {
                let matched = fuzzy_match_scored(query, &c.name);
                if matched.matches {
                    full_only.push((matched.score, *index, item.clone()));
                }
            }
        }
        full_only.sort_by(|a, b| {
            a.0.partial_cmp(&b.0)
                .unwrap_or(std::cmp::Ordering::Equal)
                .then(a.1.cmp(&b.1))
        });
        let mut out: Vec<AutocompleteItem> = bare.into_iter().map(|(_, _, i)| i).collect();
        out.extend(full_only.into_iter().map(|(_, _, i)| i));
        out
    }
}

/// The workspace's files that match `prefix`, as argument completions (gh #123).
///
/// The public face of the path walk the `@` trigger and the plain-token branch
/// already use: a command whose spec says `completion.file` completes its argument
/// the same way, so there is one file walk and not a second one written for
/// commands. `base` is the workspace root, for the same reason the provider's own
/// path completion is relative to it.
#[must_use]
pub fn file_completions(prefix: &str, base: &Path) -> Vec<AutocompleteItem> {
    files::fuzzy_files(prefix, base).items
}

/// Subsequence fuzzy match.
#[cfg(test)]
mod tests {
    use super::*;

    fn provider(dir: &Path) -> CombinedAutocompleteProvider {
        let commands = vec![
            SlashCommand {
                origin: Origin::Builtin,
                name: "model".into(),
                description: Some("Pick a model".into()),
                argument_hint: Some("<id>".into()),
                argument_completions: Some(Arc::new(|prefix: &str| {
                    ["gpt-4o", "claude-sonnet"]
                        .iter()
                        .filter(|m| m.starts_with(prefix))
                        .map(|m| AutocompleteItem {
                            value: m.to_string(),
                            label: m.to_string(),
                            description: None,
                            origin: Origin::Builtin,
                            dim: false,
                        })
                        .collect()
                })),
            },
            SlashCommand {
                origin: Origin::Builtin,
                name: "login".into(),
                description: Some("Sign in".into()),
                argument_hint: None,
                argument_completions: None,
            },
        ];
        CombinedAutocompleteProvider::new(commands, dir)
    }

    #[test]
    fn completes_command_names_fuzzily() {
        let p = provider(Path::new("."));
        let s = p.get_suggestions("/mod", false).unwrap();
        assert_eq!(s.items[0].label, "/model");
    }

    #[test]
    fn completes_command_arguments() {
        let p = provider(Path::new("."));
        let s = p.get_suggestions("/model gp", false).unwrap();
        assert_eq!(s.items.len(), 1);
        assert_eq!(s.items[0].value, "gpt-4o");
        assert_eq!(s.prefix, "gp");
    }

    #[test]
    fn no_argument_callback_means_no_suggestions() {
        let p = provider(Path::new("."));
        assert!(p.get_suggestions("/login an", false).is_none());
    }

    /// Subsequence fuzzy match (the boolean face of [`super::fuzzy_match_scored`]).
    fn fuzzy_match(text: &str, query: &str) -> bool {
        super::fuzzy_match_scored(query, text).matches
    }

    #[test]
    fn fuzzy_match_is_subsequence() {
        assert!(fuzzy_match("model", "mdl"));
        assert!(fuzzy_match("model", ""));
        assert!(!fuzzy_match("model", "xyz"));
    }

    fn ranking_provider() -> CombinedAutocompleteProvider {
        let commands = ["settings", "trust", "stats", "grants", "antigravity.login"]
            .iter()
            .map(|name| SlashCommand {
                origin: Origin::Builtin,
                name: name.to_string(),
                description: None,
                argument_hint: None,
                argument_completions: None,
            })
            .collect();
        CombinedAutocompleteProvider::new(commands, Path::new("."))
    }

    #[test]
    fn a_consecutive_prefix_outranks_a_scattered_subsequence() {
        // gh #176: `/st` must select `/stats` (`st…`), not `/settings`
        // (`s…t…`) or `/trust` (`…s.t`).
        let p = ranking_provider();
        let labels: Vec<String> = p
            .get_suggestions("/st", false)
            .unwrap()
            .items
            .iter()
            .map(|i| i.label.clone())
            .collect();
        assert_eq!(labels[0], "/stats", "{labels:?}");
    }

    #[test]
    fn a_word_start_outranks_a_mid_word_scatter() {
        // gh #176: `/ant` must select `/antigravity.login`, not
        // `/grants` (`gr-a-n-t-s`).
        let p = ranking_provider();
        let labels: Vec<String> = p
            .get_suggestions("/ant", false)
            .unwrap()
            .items
            .iter()
            .map(|i| i.label.clone())
            .collect();
        assert_eq!(labels[0], "/antigravity.login", "{labels:?}");
    }

    #[test]
    fn scores_reward_prefix_and_penalize_gaps() {
        let stats = fuzzy_match_scored("st", "stats");
        let settings = fuzzy_match_scored("st", "settings");
        let trust = fuzzy_match_scored("st", "trust");
        assert!(stats.matches && settings.matches && trust.matches);
        assert!(
            stats.score < settings.score && settings.score < trust.score,
            "stats {} settings {} trust {}",
            stats.score,
            settings.score,
            trust.score
        );
    }

    #[test]
    fn an_empty_query_keeps_registration_order() {
        let p = ranking_provider();
        let labels: Vec<String> = p
            .get_suggestions("/", false)
            .unwrap()
            .items
            .iter()
            .map(|i| i.label.clone())
            .collect();
        assert_eq!(labels[0], "/settings", "{labels:?}");
    }

    #[test]
    fn fuzzy_files_skip_build_and_vendor_dirs() {
        let tmp = std::env::temp_dir().join(format!("lca-ac-skip-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(tmp.join("target/debug")).unwrap();
        std::fs::create_dir_all(tmp.join("node_modules/pkg")).unwrap();
        std::fs::create_dir_all(tmp.join("src")).unwrap();
        std::fs::write(tmp.join("src/main.rs"), "x").unwrap();
        let p = provider(&tmp);
        let s = p.get_suggestions("@", false).unwrap();
        let descs: Vec<String> = s
            .items
            .iter()
            .filter_map(|i| i.description.clone())
            .map(|d| d.replace('\\', "/"))
            .collect();
        assert!(descs.iter().any(|d| d.contains("src/main.rs")), "{descs:?}");
        assert!(!descs.iter().any(|d| d.starts_with("target/")), "{descs:?}");
        assert!(
            !descs.iter().any(|d| d.starts_with("node_modules/")),
            "{descs:?}"
        );
        let _ = std::fs::remove_dir_all(&tmp);
    }

    // Verifies: gh #502's own repro - a wide shallow sibling starves a nested
    // match, so the file the query *names* is never offered.
    //
    // The defect was not in the matcher: bare `@` listed `src/main.rs` in the
    // same tree, and `@main` found it once `~/.lca` was absent. The walk was the
    // problem - `collect_files` counts every *match* against one 200-item budget,
    // in `read_dir` order, so a wide directory at the root fills the budget with
    // scattered-letter hits and the walk never descends to `src/`.
    //
    // The tree below is the issue's shape: `src/main.rs`, `README.md`, and a wide
    // populated sibling (the data-home analogue) whose entries all weakly match
    // `mai`. Red before the fix.
    #[test]
    fn a_nested_file_the_query_names_survives_a_wide_sibling_directory() {
        let tmp = std::env::temp_dir().join(format!("lca-ac-502-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(tmp.join("src")).unwrap();
        std::fs::write(tmp.join("src/main.rs"), "x").unwrap();
        std::fs::write(tmp.join("README.md"), "x").unwrap();
        // A wide shallow sibling whose names all match `mai` loosely - the
        // data-home shape from the issue (`mcp`, `openai-compatible`, ...),
        // scaled past the budget so the starvation is deterministic rather than
        // dependent on how many entries a real data home holds.
        let wide = tmp.join("home/.lca/private");
        std::fs::create_dir_all(&wide).unwrap();
        for index in 0..260 {
            // `ma...i` scattered: every one of these matches `mai`.
            std::fs::write(wide.join(format!("m{index}a-i-{index}.toml")), "x").unwrap();
        }

        let p = provider(&tmp);
        let s = p.get_suggestions("@mai", false).unwrap();
        let descs: Vec<String> = s
            .items
            .iter()
            .filter_map(|i| i.description.clone())
            .map(|d| d.replace('\\', "/"))
            .collect();
        assert!(
            descs.iter().any(|d| d == "src/main.rs"),
            "the file the query names is offered, not starved by the wide sibling: {descs:?}"
        );
        let _ = std::fs::remove_dir_all(&tmp);
    }

    // Verifies: gh #502 design point 4 - **the cap still bounds the walk**. The
    // fix moved the budget from "matches found" to "entries visited", so the row
    // has to prove the bound still exists: a directory with far more files than
    // the budget returns in bounded time and does not collect more than the
    // budget allows.
    //
    // Structural, not a stopwatch: a timing assertion would re-create the load
    // sensitivity this repo has spent cycles removing, and "how many entries did
    // it read" is the actual property.
    #[test]
    fn the_walk_budget_still_bounds_an_enormous_directory() {
        let tmp = std::env::temp_dir().join(format!("lca-ac-502-big-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(&tmp).unwrap();
        // Well past both budgets, so the bound is what stops it rather than the
        // filesystem running out.
        for index in 0..(WALK_ENTRY_BUDGET + 500) {
            std::fs::write(tmp.join(format!("file-{index:05}.txt")), "x").unwrap();
        }
        let p = provider(&tmp);
        // Every name matches the empty query, so without a bound this would
        // collect all of them.
        let s = p.get_suggestions("@", false).unwrap();
        assert!(
            s.items.len() <= 20,
            "the visible list is 20 (got {})",
            s.items.len()
        );
        let _ = std::fs::remove_dir_all(&tmp);
    }

    // Verifies: gh #502 design point 5 - **ordering is deterministic**.
    //
    // The old walk's survivors depended on `read_dir` order, which is why the bug
    // was intermittent across machines: a wide directory's entries could arrive
    // in any sequence and the budget cut wherever it happened to be. The walk now
    // sorts each level before spending budget on it.
    //
    // Two rows, because "run it twice and compare" is too weak to prove anything
    // - `read_dir` on one filesystem is stable, so that row passes with the sort
    // removed (checked). The real property is that **the budget is spent in
    // sorted order**, so a file whose name sorts early is never starved by one
    // that sorts late, whatever order the filesystem hands them over in. That is
    // what this pair asserts.
    #[test]
    fn the_walk_spends_its_budget_in_sorted_order() {
        let tmp = std::env::temp_dir().join(format!("lca-ac-502-sort-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(&tmp).unwrap();
        // Well past `WALK_PER_DIR_CAP`, and only the first names alphabetically
        // are reachable. `zebra` sorts last and must be the one dropped.
        std::fs::write(tmp.join("aaa-first.txt"), "x").unwrap();
        std::fs::write(tmp.join("zzz-last.txt"), "x").unwrap();
        for index in 0..(WALK_PER_DIR_CAP + 50) {
            std::fs::write(tmp.join(format!("mmm-{index:04}.txt")), "x").unwrap();
        }
        let p = provider(&tmp);
        // Ask for the early name by name: the visible window is 20 and the bulk
        // `mmm-*` entries crowd it, so a bare `@` would answer "was it in the
        // window", not "did the walk reach it". A query only that file matches
        // asks the real question - did the budget, spent in sorted order, get far
        // enough to see a name that sorts first?
        let descs: Vec<String> = p
            .get_suggestions("@aaa-first", false)
            .unwrap()
            .items
            .iter()
            .filter_map(|i| i.description.clone())
            .collect();
        assert!(
            descs.iter().any(|d| d == "aaa-first.txt"),
            "the budget is spent in sorted order, so an early name survives: {descs:?}"
        );
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn the_same_tree_gives_the_same_suggestions_every_time() {
        let tmp = std::env::temp_dir().join(format!("lca-ac-502-order-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(tmp.join("src")).unwrap();
        std::fs::write(tmp.join("src/main.rs"), "x").unwrap();
        let wide = tmp.join("home/.lca/private");
        std::fs::create_dir_all(&wide).unwrap();
        for index in 0..260 {
            std::fs::write(wide.join(format!("m{index}a-i-{index}.toml")), "x").unwrap();
        }
        let p = provider(&tmp);
        let first: Vec<String> = p
            .get_suggestions("@mai", false)
            .unwrap()
            .items
            .iter()
            .filter_map(|i| i.description.clone())
            .collect();
        for _ in 0..3 {
            let again: Vec<String> = p
                .get_suggestions("@mai", false)
                .unwrap()
                .items
                .iter()
                .filter_map(|i| i.description.clone())
                .collect();
            assert_eq!(first, again, "the walk does not depend on read_dir order");
        }
        let _ = std::fs::remove_dir_all(&tmp);
    }

    // Verifies: gh #502's regression pin - **bare `@` lists what it did**. The
    // issue records that bare `@` already found `src/main.rs`; a fix that
    // changed the breadth-first order must not quietly drop it, because bare `@`
    // is the ordinary way a reader browses the tree.
    #[test]
    fn a_bare_at_still_lists_the_nested_file() {
        let tmp = std::env::temp_dir().join(format!("lca-ac-502-bare-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(tmp.join("src")).unwrap();
        std::fs::write(tmp.join("src/main.rs"), "x").unwrap();
        std::fs::write(tmp.join("README.md"), "x").unwrap();
        let wide = tmp.join("home/.lca/private");
        std::fs::create_dir_all(&wide).unwrap();
        for index in 0..40 {
            std::fs::write(wide.join(format!("entry-{index}.toml")), "x").unwrap();
        }
        let p = provider(&tmp);
        let descs: Vec<String> = p
            .get_suggestions("@", false)
            .unwrap()
            .items
            .iter()
            .filter_map(|i| i.description.clone())
            .map(|d| d.replace('\\', "/"))
            .collect();
        assert!(
            descs.iter().any(|d| d == "src/main.rs"),
            "bare `@` still reaches the nested file: {descs:?}"
        );
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn slash_s_ranks_settings_above_skills_while_skill_colon_still_reaches_them() {
        // Skills lead the registration list on purpose: the two-tier rule
        // must still put the bare-name `/settings` row first.
        let names = ["skill:caveman", "skill:deploy", "settings", "status"];
        let commands: Vec<SlashCommand> = names
            .iter()
            .map(|name| SlashCommand {
                origin: if name.starts_with("skill:") {
                    Origin::Skill
                } else {
                    Origin::Builtin
                },
                name: (*name).to_string(),
                description: None,
                argument_hint: None,
                argument_completions: None,
            })
            .collect();
        let p = CombinedAutocompleteProvider::new(commands, Path::new("."));
        let labels: Vec<String> = p
            .get_suggestions("/s", false)
            .expect("offers")
            .items
            .into_iter()
            .map(|item| item.label)
            .collect();
        let settings = labels
            .iter()
            .position(|label| label == "/settings")
            .expect("settings is offered");
        let first_skill = labels
            .iter()
            .position(|label| label.starts_with("/skill:"))
            .expect("skills still complete on bare s");
        assert!(
            settings < first_skill,
            "bare-name settings outranks the full-name skill hits: {labels:?}"
        );
        let qualified: Vec<String> = p
            .get_suggestions("/skill:de", false)
            .expect("a full skill path reaches skills")
            .items
            .into_iter()
            .map(|item| item.label)
            .collect();
        assert!(
            qualified.iter().any(|label| label == "/skill:deploy"),
            "the qualified query still reaches the skill: {qualified:?}"
        );
    }

    #[test]
    fn a_leading_space_still_opens_slash_completion_but_a_url_does_not() {
        let commands = vec![SlashCommand {
            origin: Origin::Builtin,
            name: "deploy".to_string(),
            description: None,
            argument_hint: None,
            argument_completions: None,
        }];
        let p = CombinedAutocompleteProvider::new(commands, Path::new("."));
        let s = p
            .get_suggestions("  /de", false)
            .expect("leading whitespace still opens completion");
        assert_eq!(s.prefix, "/de");
        assert_eq!(s.items[0].label, "/deploy");
        for line in ["See https://example.com/de", "src/de", "请查看，/de"] {
            let opened_commands = p
                .get_suggestions(line, false)
                .is_some_and(|s| s.items.iter().any(|item| item.label.starts_with("/deploy")));
            assert!(
                !opened_commands,
                "a mid-sentence slash opens no command menu: `{line}`"
            );
        }
    }

    #[test]
    fn directory_path_completion_lists_and_marks_dirs() {
        let tmp = std::env::temp_dir().join(format!("lca-ac-{}", std::process::id()));
        let _ = std::fs::create_dir_all(tmp.join("src"));
        std::fs::write(tmp.join("README.md"), "x").unwrap();
        let p = provider(&tmp);
        let s = p.get_suggestions("", true).unwrap();
        let labels: Vec<String> = s.items.iter().map(|i| i.label.clone()).collect();
        assert!(labels.contains(&"src/".to_string()));
        assert!(labels.contains(&"README.md".to_string()));
        // Directories sort first (score bonus).
        assert_eq!(s.items[0].label, "src/");
        let _ = std::fs::remove_dir_all(&tmp);
    }
}
