//! The rows `/settings` offers, in order: section, key, and the values it cycles through
//! (none = edited as text). Data, so a test can ask who reads each one (gh #752).

use lca_config::{
    CODEBLOCK_BORDERS, DOUBLE_ESCAPE_ACTIONS, FULLSCREEN_EXIT_OUTPUTS, FULLSCREEN_SCROLLBARS,
    MERMAID_MODES, PERMISSION_MODES, SHELL_TOOLS, THINKING_VISIBILITIES, TREE_FILTER_MODES,
};

/// Pi's `fullscreenWheelScrollLines` presets
/// (`settings-selector.ts`, `1, 2, 3, 5, 10`).
///
/// Gh #397: a numeric row needs a preset list to be a *cycle* at all. The list is
/// only the offered stops - the picker unions the value the file holds, so a
/// hand-set `4` is reachable too rather than being clobbered.
const WHEEL_LINE_PRESETS: &[&str] = &["1", "2", "3", "5", "10"];

/// Pi's `imageWidthCells` presets (`settings-selector.ts`, `60, 80, 120`).
const IMAGE_WIDTH_PRESETS: &[&str] = &["60", "80", "120"];

pub(super) const SETTINGS_ROWS: &[(&str, &str, &[&str])] = &[
    ("Display & Appearance", "ui.theme", &[]),
    ("Display & Appearance", "ui.color", &["auto", "never"]),
    // Gh #371 bug 4: pi places its hardware-cursor row in the display
    // group; same place here, and `false` first so the default is the
    // row's own starting point.
    (
        "Display & Appearance",
        "ui.show_hardware_cursor",
        &["false", "true"],
    ),
    ("Display & Appearance", "ui.fullscreen", &["false", "true"]),
    (
        "Display & Appearance",
        "ui.quiet_startup",
        &["false", "true", "header"],
    ),
    ("Display & Appearance", "ui.autocomplete_max_visible", &[]),
    ("Display & Appearance", "ui.editor_padding_x", &[]),
    ("Display & Appearance", "ui.spinner_frames", &[]),
    ("Display & Appearance", "ui.output_pad", &["1", "0"]),
    (
        "Display & Appearance",
        "markdown.codeblock_border",
        CODEBLOCK_BORDERS,
    ),
    ("Model & Reasoning", "thinking", &[]),
    ("Model & Reasoning", "ui.thinking", THINKING_VISIBILITIES),
    (
        "Permissions & Security",
        "permissions.mode",
        PERMISSION_MODES,
    ),
    (
        "Context & Compaction",
        "compaction.enabled",
        &["false", "true"],
    ),
    ("Context & Compaction", "compaction.threshold", &[]),
    ("Context & Compaction", "compaction.reserve_tokens", &[]),
    ("Context & Compaction", "compaction.keep_recent_tokens", &[]),
    ("Terminal & Execution", "shell.tool", SHELL_TOOLS),
    ("Terminal & Execution", "shell.path", &[]),
    ("Terminal & Execution", "shell.command_prefix", &[]),
    ("Terminal & Execution", "tool.timeout_seconds", &[]),
    ("Terminal & Execution", "tool.result_limit_bytes", &[]),
    ("Terminal & Execution", "tool.max_iterations", &[]),
    ("Terminal & Execution", "provider.retry_limit", &[]),
    (
        "Terminal & Execution",
        "tool.edit_requires_read",
        &["false", "true"],
    ),
    (
        "Terminal & Execution",
        "ui.double_escape_action",
        DOUBLE_ESCAPE_ACTIONS,
    ),
    (
        "Terminal & Execution",
        "ui.tree_filter_mode",
        TREE_FILTER_MODES,
    ),
    (
        "Terminal & Execution",
        "ui.fullscreen_scrollbar",
        FULLSCREEN_SCROLLBARS,
    ),
    (
        "Terminal & Execution",
        "ui.fullscreen_copy_on_select",
        &["true", "false"],
    ),
    // Gh #397: the numeric rows cycle pi's presets, so a value the
    // presets do not contain is a *stop on the cycle* rather than a
    // free-text edit. That is the issue's own example
    // (`fullscreenWheelScrollLines: 4` against `1, 2, 3, 5, 10`), and
    // without a preset list here the row never takes the cycle path at
    // all - found in a live pane, where `→` opened the editor instead.
    (
        "Terminal & Execution",
        "ui.fullscreen_wheel_lines",
        WHEEL_LINE_PRESETS,
    ),
    (
        "Terminal & Execution",
        "ui.fullscreen_exit_output",
        FULLSCREEN_EXIT_OUTPUTS,
    ),
    (
        "Terminal & Execution",
        "terminal.show_images",
        &["true", "false"],
    ),
    (
        "Terminal & Execution",
        "terminal.image_width_cells",
        IMAGE_WIDTH_PRESETS,
    ),
    (
        "Terminal & Execution",
        "terminal.show_progress",
        &["true", "false"],
    ),
    (
        "Terminal & Execution",
        "terminal.title_spinner",
        &["false", "true"],
    ),
    (
        "Terminal & Execution",
        "terminal.notify_on_complete",
        &["false", "true"],
    ),
    // Gh #538: pi places its clear-on-shrink row right after terminal
    // progress; same order here.
    (
        "Terminal & Execution",
        "terminal.clear_on_shrink",
        &["false", "true"],
    ),
    (
        "Terminal & Execution",
        "images.auto_resize",
        &["true", "false"],
    ),
    ("Terminal & Execution", "markdown.code_block_indent", &[]),
    ("Terminal & Execution", "markdown.mermaid", MERMAID_MODES),
    ("Data & Updates", "cache.noise_floor_tokens", &[]),
    ("Data & Updates", "cache.miss_notices", &["false", "true"]),
    ("Data & Updates", "extensions.log_limit_bytes", &[]),
    ("Data & Updates", "update.check", &["false", "true"]),
];

#[cfg(test)]
#[path = "settings_inventory_tests.rs"]
mod tests;
