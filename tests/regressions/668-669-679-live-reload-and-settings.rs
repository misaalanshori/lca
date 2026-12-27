//! Gh #668, #669, #679: one live apply for `/reload`, `/config` and `/settings`.
//!
//! These structural guards pin the exact seams that made the three P1s the same
//! defect - copied startup state in `UiOptions`/`Ui.config` and a reload path
//! that skipped parts of startup composition. The behavioural receipts are the
//! real-pane rows: `e2e_reload_668.rs`, `e2e_reload_669.rs`,
//! `e2e_settings_live_679.rs`, plus the unit cell row
//! `the_live_config_cell_refreshes_every_display_tunable`.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

fn read(rel: &str) -> String {
    let path = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join(rel);
    std::fs::read_to_string(&path).unwrap_or_else(|err| panic!("read {path:?}: {err}"))
}

fn production(rel: &str) -> String {
    let source = read(rel);
    match source.find("\n#[cfg(test)]") {
        Some(at) => source[..at].to_string(),
        None => source,
    }
}

// Verifies: gh #668 - `/reload` keeps the run-scoped tool selection and
// rebuilds the provider adapter/name/model from the fresh registry/config,
// instead of holding the startup live provider while only replacing the agent
// config.
#[test]
fn reload_recomposes_tool_selection_provider_and_identity() {
    let activation = production("crates/lca-cli/src/tui/activation.rs");
    let reload = production("crates/lca-cli/src/tui/reload.rs");
    assert!(
        activation.contains("apply_tool_selection(&fresh, &self.flags)"),
        "the fresh reload registry re-applies the run's tool selection"
    );
    assert!(
        activation.contains("cells::resolve_provider(&fresh, &provider_name, &self.settings_cell)")
            && activation.contains("reload_model_choice("),
        "the reload resolves the configured provider/model against the fresh registry"
    );
    assert!(
        activation.contains("live.name = provider_name")
            && activation.contains("live.provider = provider"),
        "the live provider adapter and name move to the fresh generation"
    );
    assert!(
        reload.contains("apply_registry_change("),
        "`/reload` still goes through the one activation seam"
    );
    let mod_rs = production("crates/lca-cli/src/tui/mod.rs");
    assert!(
        mod_rs.contains("cells::resolve_provider(&registry, config.provider(), &settings_cell)"),
        "startup shares the same provider resolution helper"
    );
}

// Verifies: gh #669 - every registry/config change refreshes the copied command
// tables (including dialog commands), rebuilds autocomplete, and refreshes the
// agent config so `/config` skill toggles affect the next turn.
#[test]
fn registry_and_config_changes_refresh_live_commands_and_agent_config() {
    let state = production("crates/lca-ui/src/state.rs");
    let commands = production("crates/lca-ui/src/chat_commands.rs");
    let hooks = production("crates/lca-cli/src/tui/hooks.rs");
    let options = production("crates/lca-cli/src/tui/commands_options.rs");
    let config = production("crates/lca-ui/src/chat_config.rs");
    assert!(
        state.contains("pub dialog_commands: Vec<String>"),
        "CommandTable carries dialog commands for live refresh"
    );
    assert!(
        commands.contains("self.world.options.dialog_commands = table.dialog_commands"),
        "refresh_live_commands updates dialog commands too"
    );
    assert!(
        hooks.contains("dialog_commands: ui.dialog_commands()")
            && options.contains("pub(super) fn dialog_commands(&self)"),
        "the host has one dialog-command computation shared by startup and refresh"
    );
    assert!(
        config.contains("self.refresh_registry_views();"),
        "`/config` writes pull Chat's command/autocomplete views back live"
    );
    assert!(
        hooks.contains("ui.refresh_live_agent_config()"),
        "resource-rule writes rebuild the next turn's agent config"
    );
}

// Verifies: gh #679 - a successful `/settings` write refreshes the live config
// cell through the same precedence loader as `/reload`, and the code-block
// border rides the live display tuning (not only the startup snapshot).
#[test]
fn settings_writes_refresh_the_live_config_cell_and_tuning() {
    let hooks = production("crates/lca-cli/src/tui/hooks.rs");
    let reload = production("crates/lca-cli/src/tui/reload.rs");
    let trust = production("crates/lca-cli/src/trust.rs");
    let state = production("crates/lca-ui/src/state.rs");
    let transcript = production("crates/lca-ui/src/transcript/mod.rs");
    let commands = production("crates/lca-ui/src/chat_commands.rs");
    assert!(
        hooks.contains("ui.refresh_config_cell()"),
        "the persist hook refreshes the live config cell after a successful write"
    );
    assert!(
        reload.contains("refresh_config_cell_with(")
            && reload.contains("load_config_flags_with_user_file("),
        "the refresh uses the merged-config loader with `/reload` precedence"
    );
    assert!(
        trust.contains("pub(crate) fn load_config_flags_with_user_file(")
            && trust.contains("let mut flags: BTreeMap<String, String> = cli.layer();"),
        "flags/env/yolo precedence stays in the shared loader"
    );
    assert!(
        state.contains("pub codeblock_border: lca_tui::widgets::markdown::CodeBlockBorder")
            && hooks.contains("codeblock_border: config")
            && transcript.contains("self.codeblock_border = tuning.codeblock_border;"),
        "markdown codeblock_border reaches the live transcript tuning"
    );
    assert!(
        commands.contains("let live = matches!(")
            && commands
                .contains("\"ui.thinking\" | \"thinking\" | \"ui.theme\" | \"permissions.mode\""),
        "only in-memory-applied keys claim live-session failure wording"
    );
}
