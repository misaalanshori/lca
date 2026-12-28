//! `/reload`: re-running discovery without restarting, and the two pieces of
//! persisted interface state it re-reads.
//!
//! Split out of `tui/hooks.rs` at gate 11's 1,200-line ceiling (gh #543). The
//! seam is **what a restart would refresh**: `/reload` (gh #130) rebuilds the
//! registry, the prompt-bearing agent config, the keybindings and the theme
//! list; `persist_ui_setting` is the write half of the `/theme`//`/thinking`
//! picks it re-applies; `persist_screen_mode`/`read_ui_json`/
//! `initial_screen_mode` are the `ui.json` fullscreen flag (FR-UI-21) a fresh
//! start and a reload both read.
//!
//! What deliberately does *not* live here: `hooks()` (the `UiHooks` literal that
//! wires every seam), `grants`, `revoke_grant` and `shell_runner`, which stay in
//! `hooks.rs`. A `Ui` method may live in any module of the crate, so `impl Ui` is
//! partitioned - same `impl`, two files, no widening.

use super::Ui;

/// Re-read the merged configuration into `cell` (gh #679): same precedence as
/// `/reload`, with an injectable user-file path so the live-cell rows can use
/// a scratch file rather than the process data directory.
pub(super) fn refresh_config_cell_with(
    cell: &std::sync::Mutex<lca_config::Config>,
    cwd: &std::path::Path,
    grants: &lca_permissions::GrantStore,
    yolo: bool,
    flags: &crate::CliFlags,
    user_file: Option<&std::path::Path>,
) -> Result<(), String> {
    let config =
        crate::trust::load_config_flags_with_user_file(cwd, grants, false, yolo, flags, user_file)
            .map_err(|err| err.to_string())?;
    *crate::lock(cell) = config;
    Ok(())
}

impl Ui {
    /// Re-read the merged configuration into the live cell after a successful
    /// `/settings` write, with the same precedence `/reload` uses (`--yolo` and
    /// CLI flags still win, and an untrusted project layer stays gated).
    pub(super) fn refresh_config_cell(&self) -> Result<(), String> {
        let user_file = crate::config_file();
        let user_file = user_file.exists().then_some(user_file);
        refresh_config_cell_with(
            &self.config,
            &self.cwd,
            &crate::lock(&self.grants),
            self.yolo,
            &self.flags,
            user_file.as_deref(),
        )
    }

    pub(super) fn reload_hook(self: &std::sync::Arc<Self>) -> lca_ui::state::Reload {
        let ui = self.clone();
        std::sync::Arc::new(move || ui.reload())
    }

    pub(super) fn reload(&self) -> lca_ui::state::ReloadReport {
        use lca_ui::state::ReloadReport;
        let fail = |reason: String| ReloadReport {
            notice: format!("reload failed: {reason}"),
            themes: Vec::new(),
            key_bindings: Default::default(),
            keybinding_error: None,
        };
        let grants_warning = self.reread_grants();
        let config = match crate::load_config_flags(
            &self.cwd,
            &crate::lock(&self.grants),
            false,
            self.yolo,
            &self.flags,
        ) {
            Ok(config) => config,
            Err(err) => return fail(err.to_string()),
        };
        let trusted = crate::lock(&self.grants).is_trusted_here(&self.cwd);
        let mut report = self.apply_registry_change(super::activation::RegistryChange::Reloaded {
            config: Box::new(config),
        });
        if let Some(err) = report.error {
            return fail(err);
        }
        if let Some(warning) = grants_warning {
            report.warnings.insert(0, warning);
        }
        let mut notice = format!(
            "reloaded: {} extensions, settings, prompts, themes, keybindings",
            report.extensions
        );
        for warning in report.warnings {
            notice.push_str("\nwarning: ");
            notice.push_str(&warning);
        }
        for line in report.notices {
            notice.push('\n');
            notice.push_str(&line);
        }
        let (bindings, bindings_error) = crate::load_user_keybindings(&self.data);
        ReloadReport {
            notice,
            themes: lca_ui::theme::theme_names_all(&crate::invoke::theme_extra_dirs(
                &self.flags,
                &self.cwd,
                &self.data,
                trusted,
            )),
            key_bindings: bindings,
            keybinding_error: bindings_error,
        }
    }
}

/// Persist a `/theme`/`/thinking` pick to the config file (E2); a write
/// failure is a warning the user can still act on, never a crash.
/// Persist one setting to the user's config file, **reporting** the outcome
/// (gh #397 §4.3).
///
/// It used to log and return `()`, which made a failed write invisible to the
/// reader: the picker had already painted the chosen value, the row re-read the
/// old one, and the only word about it was a `tracing::warn` nobody sees. The
/// caller says what happened now.
pub(super) fn persist_ui_setting(key: &str, value: Option<String>) -> Result<(), String> {
    crate::persist_setting(key, value.as_deref()).map_err(|err| err.to_string())
}

/// Persist the screen mode across runs (FR-UI-21).
pub(super) fn persist_screen_mode(fullscreen: bool) -> Result<(), String> {
    let path = crate::data_dir().join("ui.json");
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|err| err.to_string())?;
    }
    std::fs::write(&path, format!("{{\"fullscreen\":{fullscreen}}}")).map_err(|err| err.to_string())
}

/// The screen mode a fresh session starts in (FR-UI-21).
///
/// **The default is the main-screen (terminal scrollback) renderer (S1).**
/// S1 ported pi's bottom-anchored incremental append contract so that real
/// scrollback history survives in the terminal and the terminal's native
/// selection and scrollbar just work. The alt screen is the app-owned-selection
/// opt-in (`ui.fullscreen = true` or `/fullscreen`).
///
/// Precedence (gh #112): a persisted `ui.json` wins when present, so an
/// explicit `/fullscreen` choice survives either way; else the config
/// file's `ui.fullscreen`; else scrollback. ADR-0037 carries the dated
/// annotations.
///
/// What `ui.json` says, if anything: typed, so `{"fullscreen": false,
/// "other": true}` stays scrollback instead of matching a substring.
pub(super) enum UiJson {
    /// No file: nothing persisted.
    Absent,
    /// The persisted choice.
    Fullscreen(bool),
    /// Unparseable or non-boolean: the message names the problem.
    Malformed(String),
}

pub(super) fn read_ui_json(config_dir: &std::path::Path) -> UiJson {
    let text = match std::fs::read_to_string(config_dir.join("ui.json")) {
        Ok(text) => text,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return UiJson::Absent,
        Err(err) => return UiJson::Malformed(format!("cannot read ui.json: {err}")),
    };
    let value: serde_json::Value = match serde_json::from_str(&text) {
        Ok(value) => value,
        Err(err) => return UiJson::Malformed(format!("ui.json is not JSON: {err}")),
    };
    match value.get("fullscreen").and_then(|flag| flag.as_bool()) {
        Some(fullscreen) => UiJson::Fullscreen(fullscreen),
        None => UiJson::Malformed("ui.json has no boolean \"fullscreen\"".to_string()),
    }
}

/// The startup renderer plus an optional warning for the transcript
/// head: `(fullscreen, warning)`. Malformed persistence falls back to
/// the config file (then scrollback) and says so loudly.
pub(super) fn initial_screen_mode(
    config_dir: &std::path::Path,
    config_fullscreen: Option<bool>,
) -> (bool, Option<String>) {
    match read_ui_json(config_dir) {
        UiJson::Absent => (config_fullscreen.unwrap_or(false), None),
        UiJson::Fullscreen(fullscreen) => (fullscreen, None),
        UiJson::Malformed(problem) => (
            config_fullscreen.unwrap_or(false),
            Some(format!("warning: {problem}; using the config default")),
        ),
    }
}
