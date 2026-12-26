//! Key definitions and string-form parsing (ceiling split): the
//! known-key table, the per-key vocabularies, and the flag/environment
//! string parser. The TOML layer and the merge live in `lib.rs`.

use std::collections::BTreeMap;

use super::{ColorMode, ConfigError};

/// The thinking levels a model can be asked for (`thinking`), matching pi's
/// `ThinkingLevel` vocabulary (`packages/agent/src/types.ts`). `off` disables
/// reasoning; the rest scale it. An unknown value is refused at load.
pub const THINKING_LEVELS: &[&str] = &["off", "minimal", "low", "medium", "high", "xhigh", "max"];

/// The `shell.tool` vocabulary (ADR-0041): `auto` plus each interpreter the
/// ladder knows how to resolve exactly.
pub const SHELL_TOOLS: &[&str] = &["auto", "bash", "pwsh", "powershell", "cmd"];

/// The `permissions.mode` vocabulary (ADR-0042).
pub const PERMISSION_MODES: &[&str] = &["ask", "yolo"];

/// The queue delivery vocabulary (gh #76, pi's `steeringMode` /
/// `followUpMode` names verbatim).
pub const QUEUE_MODES: &[&str] = &["all", "one-at-a-time"];

/// What a rejected catalog id should say: the rule, in one place.
pub const CATALOG_ID_RULE: &str = "a catalog id may use only ASCII letters, digits, `-`, and `_`";

/// Whether a catalog id may name a cache file (gh #348): non-empty, ASCII
/// alphanumerics plus `-`/`_`. A charset rule, not a traversal blocklist -
/// `.`, `/`, and `\` are simply not in the vocabulary, so no encoding
/// trick reaches the path builder.
///
/// The same rule is enforced where the path is built
/// (`lca_registry::is_valid_catalog_id`), because this crate must not
/// depend on the registry. Both copies are pinned by a regression row.
pub fn is_valid_catalog_id(id: &str) -> bool {
    !id.is_empty()
        && id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

/// One user-configured custom extension catalog (#227): an id, a
/// display name, and the catalog document URL. Parsed from the
/// `extensions.catalogs` array; the hub merges these behind the
/// official catalog with their own provenance.
///
/// **`#[non_exhaustive]` (gh #546)**: callers build one through
/// [`CustomCatalog::new`], so a field added later (a TTL, a signature) does not
/// break exhaustive construction outside this crate.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct CustomCatalog {
    /// Stable id (`acme`); names the TTL cache file.
    pub id: String,
    /// Display name (`Acme Corp`).
    pub name: String,
    /// The catalog document URL.
    pub url: String,
}

impl CustomCatalog {
    /// A custom catalog declaration.
    #[must_use]
    pub fn new(id: impl Into<String>, name: impl Into<String>, url: impl Into<String>) -> Self {
        CustomCatalog {
            id: id.into(),
            name: name.into(),
            url: url.into(),
        }
    }
}

/// The shapes `markdown.codeblock_border` accepts (gh #32).
pub const CODEBLOCK_BORDERS: &[&str] = &["full", "horizontal", "none"];

/// The `ui.thinking` vocabulary (R6): how much of a reasoning run
/// the transcript shows, separate from `thinking`'s effort level.
pub const THINKING_VISIBILITIES: &[&str] = &["snippet", "full", "hidden"];

/// The `ui.double_escape_action` vocabulary (gh #132, pi's
/// `doubleEscapeAction`).
pub const DOUBLE_ESCAPE_ACTIONS: &[&str] = &["tree", "fork", "none"];

/// Fullscreen scrollbar behavior (gh #82, pi's `fullscreenScrollbar`).
pub const FULLSCREEN_SCROLLBARS: &[&str] = &["auto", "always", "hidden"];

/// Fullscreen exit behavior (gh #82, pi's `fullscreenExitOutput`).
pub const FULLSCREEN_EXIT_OUTPUTS: &[&str] = &["transcript", "resume-hint"];

/// Mermaid rendering modes (gh #82, pi's `markdown.mermaid`).
pub const MERMAID_MODES: &[&str] = &["off", "final", "streaming"];

/// Pi's `treeFilterMode` vocabulary (gh #132, wired by gh #231): the
/// `/tree` navigator opens on this mode.
pub const TREE_FILTER_MODES: &[&str] = &["default", "no-tools", "user-only", "labeled-only", "all"];

/// Prompt-cache warming modes (gh #42, pi's `cacheWarming` minus
/// `streaming`: no background timers in core). `off` never warms;
/// `idle` may refresh an eligible cache past its TTL.
pub const CACHE_WARMING_MODES: &[&str] = &["off", "idle"];

/// Pi's `defaultProjectTrust` vocabulary (gh #80): the fallback project-trust
/// behavior when no stored decision exists. User file or environment only;
/// a project file that granted its own trust would defeat FR-PERM-9.
pub const TRUST_DEFAULTS: &[&str] = &["ask", "always", "never"];

/// Keys that only the user may set, each with the other places that work (gh #760). A project file
/// that holds one stops the load: each decides what runs without a question, or where code comes from.
pub const USER_ONLY_KEYS: &[(&str, &str)] = &[
    (
        "trust.default_project",
        " or with LCA_TRUST_DEFAULT_PROJECT",
    ),
    (
        "permissions.mode",
        ", with LCA_PERMISSIONS_MODE or with --yolo",
    ),
    ("shell.path", " or with LCA_SHELL_PATH"),
    ("shell.command_prefix", " or with LCA_SHELL_COMMAND_PREFIX"),
    ("extensions.catalogs", ""),
];

/// Every configuration key an `LCA_` environment variable can set.
/// `docs/configuration.md` documents two more that have no environment
/// form because they are tables, not single values: `models.thinking_levels`
/// (per-model lists), `thinking.budgets` (per-level token counts), and
/// `permissions.proposals`.
/// `extensions.catalogs` (custom catalog list) likewise has no flag or
/// environment form: it is file-only.
pub const KNOWN_KEYS: &[&str] = &[
    "provider",
    "model",
    "models.enabled",
    "compaction.threshold",
    "compaction.enabled",
    "compaction.strategy",
    "compaction.reserve_tokens",
    "compaction.keep_recent_tokens",
    "provider.retry_limit",
    "provider.retry_base_delay_ms",
    "provider.retry_max_delay_ms",
    "tool.timeout_seconds",
    "tool.result_limit_bytes",
    "tool.max_iterations",
    "tool.edit_requires_read",
    "cache.noise_floor_tokens",
    "cache.warming",
    "cache.miss_notices",
    "extensions.log_limit_bytes",
    "extensions.catalogs",
    "update.check",
    "ui.fullscreen",
    "ui.quiet_startup",
    "ui.double_escape_action",
    "ui.tree_filter_mode",
    "ui.autocomplete_max_visible",
    "ui.editor_padding_x",
    "ui.output_pad",
    "ui.spinner_frames",
    "ui.fullscreen_scrollbar",
    "ui.fullscreen_copy_on_select",
    "ui.fullscreen_wheel_lines",
    "ui.fullscreen_exit_output",
    "ui.show_hardware_cursor",
    "terminal.show_images",
    "terminal.image_width_cells",
    "terminal.clear_on_shrink",
    "terminal.show_progress",
    "terminal.title_spinner",
    "terminal.notify_on_complete",
    "terminal.hyperlinks",
    "terminal.images",
    "terminal.true_color",
    "images.auto_resize",
    "images.block_images",
    "markdown.code_block_indent",
    "markdown.mermaid",
    "ui.color",
    "ui.theme",
    "thinking",
    "shell.tool",
    "shell.path",
    "shell.command_prefix",
    "permissions.mode",
    "queue.steering_mode",
    "queue.follow_up_mode",
    "trust.default_project",
    "ui.thinking",
    "markdown.codeblock_border",
    // Gh #272: this key existed everywhere but here, so
    // `LCA_SKILLS_INJECT_MATCHED` was silently inert - the environment
    // loop below iterates this list, and `parse_typed` already knew the
    // key. The regression rows for the drift live in
    // `crates/lca-config/tests/keys.rs`.
    "skills.inject_matched",
];

/// The documented keys whose value is a table rather than a scalar (gh
/// #273). Their subtree is **user-shaped** - level names, model ids,
/// catalog entries, proposal notes - so the unknown-key walk stops
/// descending at them and the key's own parser validates the contents.
///
/// Three of these cannot appear in [`KNOWN_KEYS`] because they have no
/// single-value form (no flag, no `LCA_*` variable); `extensions.catalogs`
/// is listed there for a different reason and is repeated here because it
/// is equally a table. Keeping one list of table-shaped keys is what makes
/// the walk and the catalogue agree by construction.
pub const TABLE_KEYS: &[&str] = &[
    // Gh #412: persona names are user-shaped, and each one's fields are validated
    // by `persona::parse_personas` rather than by the generic walk.
    "personas",
    "thinking.budgets",
    "models.thinking_levels",
    "extensions.catalogs",
    "permissions.proposals",
];

/// Whether `path` names a complete documented key (scalar or table).
pub fn is_documented_key(path: &str) -> bool {
    KNOWN_KEYS.contains(&path) || TABLE_KEYS.contains(&path)
}

/// Whether `path` is the head of a documented table (gh #273): `models`
/// heads `models.enabled` and `models.thinking_levels`, `ui` heads the
/// dozen `ui.*` keys.
///
/// Used only to decide whether an *empty* table is a typo or a harmless
/// no-op: `[models]` with nothing under it is legal TOML and changes
/// nothing, so refusing it would be hostile, while `[modles]` is a
/// misspelling of a real section and must be reported.
pub fn is_section_head(path: &str) -> bool {
    let prefix = format!("{path}.");
    KNOWN_KEYS
        .iter()
        .chain(TABLE_KEYS.iter())
        .any(|key| key.starts_with(&prefix))
}

pub(crate) fn csv(raw: &str) -> Vec<String> {
    raw.split(',')
        .map(str::trim)
        .filter(|part| !part.is_empty())
        .map(str::to_string)
        .collect()
}

/// Validate and type a single string value for a key (gh #82 fix):
/// the settings writer runs cycle values through this so bools and
/// numbers persist typed instead of as quoted strings the loader
/// would refuse. `label` names the source in refusal errors.
pub fn parse_typed(key: &str, raw: &str, label: &str) -> Result<TypedValue, ConfigError> {
    let invalid = |reason: String| ConfigError::InvalidValue {
        key: key.to_string(),
        label: label.to_string(),
        reason,
    };
    match key {
        "provider" | "model" => Ok(TypedValue::Text(raw.to_string())),
        // The flag/environment form of a list key is a comma list.
        "models.enabled" => Ok(TypedValue::List(csv(raw))),
        "ui.double_escape_action" => match raw {
            _ if DOUBLE_ESCAPE_ACTIONS.contains(&raw) => Ok(TypedValue::Text(raw.to_string())),
            _ => Err(invalid(format!(
                "expected {}, got `{raw}`",
                DOUBLE_ESCAPE_ACTIONS.join(", ")
            ))),
        },
        "trust.default_project" => match raw {
            _ if TRUST_DEFAULTS.contains(&raw) => Ok(TypedValue::Text(raw.to_string())),
            _ => Err(invalid(format!(
                "expected {}, got `{raw}`",
                TRUST_DEFAULTS.join(", ")
            ))),
        },
        "ui.tree_filter_mode" => match raw {
            _ if TREE_FILTER_MODES.contains(&raw) => Ok(TypedValue::Text(raw.to_string())),
            _ => Err(invalid(format!(
                "expected {}, got `{raw}`",
                TREE_FILTER_MODES.join(", ")
            ))),
        },
        "cache.warming" => match raw {
            _ if CACHE_WARMING_MODES.contains(&raw) => Ok(TypedValue::Text(raw.to_string())),
            _ => Err(invalid(format!(
                "expected {}, got `{raw}`",
                CACHE_WARMING_MODES.join(", ")
            ))),
        },
        "ui.autocomplete_max_visible" => match raw.parse::<u64>() {
            Ok(n) if (3..=20).contains(&n) => Ok(TypedValue::Count(n)),
            _ => Err(invalid(format!("expected an integer 3-20, got `{raw}`"))),
        },
        "ui.editor_padding_x" => match raw.parse::<u64>() {
            Ok(n) if n <= 3 => Ok(TypedValue::Count(n)),
            _ => Err(invalid(format!("expected an integer 0-3, got `{raw}`"))),
        },
        "ui.spinner_frames" => {
            if raw.contains(['\n', '\r']) {
                Err(invalid(
                    "expected a single-line comma-separated frame list".to_string(),
                ))
            } else {
                Ok(TypedValue::Text(raw.to_string()))
            }
        }
        "ui.output_pad" => match raw {
            "0" => Ok(TypedValue::Count(0)),
            "1" => Ok(TypedValue::Count(1)),
            _ => Err(invalid(format!("expected 0 or 1, got `{raw}`"))),
        },
        "ui.fullscreen_scrollbar" => match raw {
            _ if FULLSCREEN_SCROLLBARS.contains(&raw) => Ok(TypedValue::Text(raw.to_string())),
            _ => Err(invalid(format!(
                "expected {}, got `{raw}`",
                FULLSCREEN_SCROLLBARS.join(", ")
            ))),
        },
        "ui.fullscreen_wheel_lines" => match raw {
            "auto" => Ok(TypedValue::Text(raw.to_string())),
            _ => match raw.parse::<u64>() {
                Ok(n) if (1..=100).contains(&n) => Ok(TypedValue::Text(raw.to_string())),
                _ => Err(invalid(format!(
                    "expected auto or an integer 1-100, got `{raw}`"
                ))),
            },
        },
        "ui.fullscreen_exit_output" => match raw {
            _ if FULLSCREEN_EXIT_OUTPUTS.contains(&raw) => Ok(TypedValue::Text(raw.to_string())),
            _ => Err(invalid(format!(
                "expected {}, got `{raw}`",
                FULLSCREEN_EXIT_OUTPUTS.join(", ")
            ))),
        },
        "terminal.image_width_cells" => match raw.parse::<u64>() {
            Ok(n) if n >= 1 => Ok(TypedValue::Count(n)),
            _ => Err(invalid(format!("expected a positive integer, got `{raw}`"))),
        },
        "terminal.hyperlinks" | "terminal.true_color" => match raw {
            "true" | "false" | "auto" => Ok(TypedValue::Text(raw.to_string())),
            _ => Err(invalid(format!(
                "expected true, false, or auto, got `{raw}`"
            ))),
        },
        "terminal.images" => match raw {
            "kitty" | "iterm2" | "auto" | "false" => Ok(TypedValue::Text(raw.to_string())),
            _ => Err(invalid(format!(
                "expected kitty, iterm2, auto, or false, got `{raw}`"
            ))),
        },
        "markdown.code_block_indent" => match raw {
            _ if !raw.contains('\n') && raw.len() <= 8 => Ok(TypedValue::Text(raw.to_string())),
            _ => Err(invalid("expected a short single-line indent".to_string())),
        },
        "markdown.mermaid" => match raw {
            _ if MERMAID_MODES.contains(&raw) => Ok(TypedValue::Text(raw.to_string())),
            _ => Err(invalid(format!(
                "expected {}, got `{raw}`",
                MERMAID_MODES.join(", ")
            ))),
        },
        "ui.fullscreen_copy_on_select"
        | "ui.show_hardware_cursor"
        | "terminal.show_images"
        | "terminal.clear_on_shrink"
        | "terminal.show_progress"
        | "terminal.title_spinner"
        | "terminal.notify_on_complete"
        | "images.auto_resize"
        | "images.block_images" => raw
            .parse::<bool>()
            .map(TypedValue::Bool)
            .map_err(|_| invalid(format!("expected a boolean, got `{raw}`"))),
        "ui.quiet_startup" => match raw {
            "true" | "false" | "header" => Ok(TypedValue::Text(raw.to_string())),
            _ => Err(invalid(format!(
                "expected true, false, or \"header\", got `{raw}`"
            ))),
        },
        "update.check" | "ui.fullscreen" | "tool.edit_requires_read" | "cache.miss_notices" => raw
            .parse::<bool>()
            .map(TypedValue::Bool)
            .map_err(|_| invalid(format!("expected a boolean, got `{raw}`"))),
        "compaction.threshold" => {
            let value: f64 = raw
                .parse()
                .map_err(|_| invalid(format!("expected a number, got `{raw}`")))?;
            if !(0.0..=1.0).contains(&value) {
                return Err(invalid(format!(
                    "expected a fraction in 0.0..=1.0, got {value}"
                )));
            }
            Ok(TypedValue::Number(value))
        }
        "ui.color" => Ok(TypedValue::Color(
            raw.parse::<ColorMode>().map_err(invalid)?,
        )),
        "ui.theme" => Ok(TypedValue::Text(raw.to_string())),
        "shell.path" | "shell.command_prefix" => Ok(TypedValue::Text(raw.to_string())),
        "markdown.codeblock_border" => {
            if CODEBLOCK_BORDERS.contains(&raw) {
                Ok(TypedValue::Text(raw.to_string()))
            } else {
                Err(invalid(format!(
                    "expected one of {}, got `{raw}`",
                    CODEBLOCK_BORDERS.join(", ")
                )))
            }
        }
        "ui.thinking" => {
            if THINKING_VISIBILITIES.contains(&raw) {
                Ok(TypedValue::Text(raw.to_string()))
            } else {
                Err(invalid(format!(
                    "expected one of {}, got `{raw}`",
                    THINKING_VISIBILITIES.join(", ")
                )))
            }
        }
        "skills.inject_matched" => raw
            .parse::<bool>()
            .map(TypedValue::Bool)
            .map_err(|_| invalid(format!("expected a boolean, got `{raw}`"))),
        "compaction.enabled" => raw
            .parse::<bool>()
            .map(TypedValue::Bool)
            .map_err(|_| invalid(format!("expected a boolean, got `{raw}`"))),
        // gh #3: any non-empty extension name; an unknown name falls
        // back to automatic at selection time, so validation stays
        // syntactic here.
        "compaction.strategy" => {
            if raw.trim().is_empty() {
                Err(invalid(
                    "expected an extension name, got an empty string".to_string(),
                ))
            } else {
                Ok(TypedValue::Text(raw.to_string()))
            }
        }
        "permissions.mode" => {
            if PERMISSION_MODES.contains(&raw) {
                Ok(TypedValue::Text(raw.to_string()))
            } else {
                Err(invalid(format!(
                    "expected one of {}, got `{raw}`",
                    PERMISSION_MODES.join(", ")
                )))
            }
        }
        "queue.steering_mode" | "queue.follow_up_mode" => {
            if QUEUE_MODES.contains(&raw) {
                Ok(TypedValue::Text(raw.to_string()))
            } else {
                Err(invalid(format!(
                    "expected one of {}, got `{raw}`",
                    QUEUE_MODES.join(", ")
                )))
            }
        }
        "shell.tool" => {
            if SHELL_TOOLS.contains(&raw) {
                Ok(TypedValue::Text(raw.to_string()))
            } else {
                Err(invalid(format!(
                    "expected one of {}, got `{raw}`",
                    SHELL_TOOLS.join(", ")
                )))
            }
        }
        "thinking" => {
            if THINKING_LEVELS.contains(&raw) {
                Ok(TypedValue::Text(raw.to_string()))
            } else {
                Err(invalid(format!(
                    "expected one of {}, got `{raw}`",
                    THINKING_LEVELS.join(", ")
                )))
            }
        }
        "provider.retry_limit"
        | "provider.retry_base_delay_ms"
        | "provider.retry_max_delay_ms"
        | "tool.timeout_seconds"
        | "tool.result_limit_bytes"
        | "tool.max_iterations"
        | "cache.noise_floor_tokens"
        | "extensions.log_limit_bytes"
        | "compaction.reserve_tokens"
        | "compaction.keep_recent_tokens" => raw
            .parse::<u64>()
            .map(TypedValue::Count)
            .map_err(|_| invalid(format!("expected a non-negative integer, got `{raw}`"))),
        other => Err(invalid(format!("unknown configuration key `{other}`"))),
    }
}

/// A config value in transit, before `Config::apply` files it. The
/// settings writer maps these to typed TOML so the file stays
/// loadable (gh #82 fix).
#[derive(Debug, Clone)]
pub enum TypedValue {
    /// Free text or a validated vocabulary word.
    Text(String),
    /// A list of strings (`models.enabled`), whose flag/environment form
    /// is a comma list.
    List(Vec<String>),
    /// Per-model allowed thinking levels (`models.thinking_levels`).
    ThinkingLevels(BTreeMap<String, Vec<String>>),
    /// Per-level token-budget overrides (`thinking.budgets`).
    Budgets(BTreeMap<String, u64>),
    /// User-configured custom extension catalogs
    /// (`extensions.catalogs`, file-only).
    Catalogs(Vec<CustomCatalog>),
    /// A validated non-negative integer.
    Count(u64),
    /// A validated floating-point number.
    Number(f64),
    /// A validated boolean.
    Bool(bool),
    /// A validated color mode.
    Color(ColorMode),
    /// The `[personas]` bundles (gh #412), as written. The layer is carried
    /// alongside by `Config::apply_personas`, because whether a persona may apply
    /// depends on which file defined it (FR-PERM-9).
    Personas(BTreeMap<String, crate::persona::Persona>),
}
