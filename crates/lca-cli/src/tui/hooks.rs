//! Host hooks (S1): the `!`/`!!` shell runner, the external editor,
//! screen-mode persistence, the session tree/list/switch/fork surfaces,
//! and the clipboard/URL openers. Each was a closure capturing `run`'s
//! locals; each is now a method on [`Ui`].

use std::sync::{Arc, Mutex};

use lca_protocol::Record;
use lca_ui::{ShellEvent, ShellHandle, UiHooks};

use super::hooks_mcp::{to_ui_detail, to_ui_row};

/// Whether project-local extensions wait on trust (gh #138): the
/// directory exists and holds at least one entry, so there is
/// something for the trust prompt to gate. Empty or absent costs a
/// stat, never a prompt.
///
/// gh #463: from `$HOME`, `cwd/.lca/extensions` **is** `~/.lca/extensions`,
/// where installed extensions live. Counting those as "waiting" offered a
/// "Trust this project folder?" prompt for the user's own data home - the same
/// root confusion as the false `skipping project extension` warning, reached
/// through a second path. A directory that is the data home has nothing
/// project-local in it, so it does not wait.
fn project_extensions_wait(cwd: &std::path::Path, data_dir: &std::path::Path) -> bool {
    let dir = cwd.join(".lca").join("extensions");
    if crate::project_ext::same_path(&dir, &data_dir.join("extensions")) {
        return false;
    }
    std::fs::read_dir(dir)
        .map(|entries| entries.take(1).any(|entry| entry.is_ok()))
        .unwrap_or(false)
}

use super::Ui;
// Gh #543: the `ui.json` fullscreen flag and `/reload` moved to `reload.rs`;
// re-exported so `display.rs` and `commands.rs` keep reading `super::hooks::*`.
use super::clipboard::native_clipboard;
use super::collect_markdown_transformers;
use super::editor::external_editor;
pub(super) use super::reload::{
    UiJson, initial_screen_mode, persist_screen_mode, persist_ui_setting, read_ui_json,
};

/// Open a URL in the platform's browser (R6/S7, R3). Fire-and-forget:
/// returns `Err` with the reason when no launcher is available or every
/// candidate refused to start, so the notice can say why rather than just
/// "cannot". The implementation is shared with the OAuth flow
/// (`lca_tools::open_url`): no shell in the path, so a `&`-laden authorize
/// URL cannot be split by a command-line parser.
fn open_url(url: &str) -> Result<(), String> {
    lca_tools::open_url(url)
}

/// Read a child pipe into the shell sink until it closes (R4). Control
/// characters are sanitized so the card can never paint the terminal.
fn read_into<R: std::io::Read>(
    mut reader: Option<R>,
    sink: &std::sync::mpsc::SyncSender<ShellEvent>,
) {
    let Some(reader) = reader.as_mut() else {
        return;
    };
    let mut buf = [0u8; 4096];
    loop {
        match reader.read(&mut buf) {
            Ok(0) | Err(_) => break,
            Ok(n) => {
                let text = lca_ui::sanitize_block(&String::from_utf8_lossy(&buf[..n]));
                if sink.send(ShellEvent::Chunk(text)).is_err() {
                    break;
                }
            }
        }
    }
}

/// The levels `/thinking` offers (gh #41, gh #242): the user's
/// `[models.thinking_levels]` set wins; else the model's advertised
/// `thinking_levels` extras filter the canonical order (unknown names
/// drop); else everything, the historical behavior for unknowing
/// models. `Some("")` (advertised empty) means the model does not
/// reason: the empty offer makes the picker notice instead.
fn offered_levels(configured: Option<&[String]>, advertised: Option<&str>) -> Vec<String> {
    const ORDER: &[&str] = &["off", "minimal", "low", "medium", "high", "xhigh", "max"];
    if let Some(allowed) = configured {
        return ORDER
            .iter()
            .filter(|level| allowed.iter().any(|name| name == *level))
            .map(|level| (*level).to_string())
            .collect();
    }
    match advertised {
        Some(list) => {
            let advertised: Vec<&str> = list.split(',').map(str::trim).collect();
            ORDER
                .iter()
                .filter(|level| advertised.contains(level))
                .map(|level| (*level).to_string())
                .collect()
        }
        None => ORDER.iter().map(|level| (*level).to_string()).collect(),
    }
}

/// The live display tunables (gh #82): the config cell's values as the
/// renderer receives them, read fresh on every call so a `/settings` cycle
/// applies without a restart.
///
/// Split out of [`Ui::hooks`] (gh #538) because the closure was the only place
/// a production [`DisplayTuning`](lca_ui::state::DisplayTuning) was built, and a
/// closure cannot be called from a test. As a function it can, so the row that
/// pins "the configured value reaches the renderer" drives the same code the
/// interface does.
pub(super) fn display_tuning(config: &lca_config::Config) -> lca_ui::state::DisplayTuning {
    lca_ui::state::DisplayTuning {
        autocomplete_max_visible: config.ui_autocomplete_max_visible().clamp(3, 20) as u8,
        editor_padding_x: config.ui_editor_padding_x().min(3) as u8,
        spinner_frames: config.ui_spinner_frames().to_string(),
        output_pad: config.ui_output_pad().min(1) as u8,
        fullscreen_scrollbar: config.ui_fullscreen_scrollbar().to_string(),
        fullscreen_copy_on_select: config.ui_fullscreen_copy_on_select(),
        fullscreen_wheel_lines: config.ui_fullscreen_wheel_lines().to_string(),
        fullscreen_exit_output: config.ui_fullscreen_exit_output().to_string(),
        show_images: config.terminal_show_images(),
        image_width_cells: config.terminal_image_width_cells().max(1) as u16,
        show_progress: config.terminal_show_progress(),
        title_spinner: config.terminal_title_spinner(),
        notify_on_complete: config.terminal_notify_on_complete(),
        clear_on_shrink: config.terminal_clear_on_shrink(),
        show_hardware_cursor: config.ui_show_hardware_cursor(),
        auto_resize_images: config.images_auto_resize(),
        code_block_indent: config.markdown_code_block_indent().to_string(),
        mermaid: config.markdown_mermaid().to_string(),
        codeblock_border: config
            .markdown_codeblock_border()
            .parse()
            .unwrap_or_default(),
        // Gh #399: the setting's three spellings map onto the three rungs
        // here, so `lca-ui` never learns them.
        startup_header: match config.ui_quiet_startup() {
            "true" => lca_ui::state::StartupHeaderRung::Hidden,
            "header" => lca_ui::state::StartupHeaderRung::VersionOnly,
            _ => lca_ui::state::StartupHeaderRung::Full,
        },
        startup_version: (
            env!("PRODUCT_VERSION").to_string(),
            lca_session::ABI_VERSION.to_string(),
        ),
    }
}

impl Ui {
    /// The host hooks wired for this composition (S1).
    pub(super) fn hooks(self: &Arc<Self>) -> UiHooks {
        fn current_manager(
            cell: &Arc<Mutex<Arc<lca_mcp::manager::McpManager>>>,
        ) -> Arc<lca_mcp::manager::McpManager> {
            crate::lock(cell).clone()
        }
        // E2: keep the live theme cell in step with the persisted pick so
        // `/settings` shows the session value, like it does for thinking.
        let theme_cell = self.theme_cell.clone();
        let grants = self.grants.clone();
        let ui = self.clone();
        let persist_setting: lca_ui::state::SettingPersist = Arc::new(
            move |key: &str, value: Option<String>| -> Result<(), String> {
                if key == "ui.theme" {
                    *theme_cell.lock().unwrap_or_else(|p| p.into_inner()) =
                        value.clone().unwrap_or_else(|| "auto".to_string());
                }
                // gh #30 / ADR-0042: `permissions.mode` is grant-store
                // state as much as config state - the selector's edit
                // reaches the store through this one seam, the same way
                // `--yolo` applies it at startup. Without this the
                // footer would wear YOLO while every prompt still asked.
                if key == "permissions.mode"
                    && let Some(mode) = value
                        .as_deref()
                        .and_then(lca_permissions::PermissionMode::parse)
                {
                    grants
                        .lock()
                        .unwrap_or_else(|poisoned| poisoned.into_inner())
                        .set_permission_mode(mode);
                }
                // Gh #397 §4.3: the file's answer is the caller's to report. The
                // session has already taken the value by the time this runs (the
                // picker showed it on the frame it was chosen and queued the
                // write), so an `Err` says "not in the file", not "nothing
                // happened".
                let outcome = persist_ui_setting(key, value);
                if outcome.is_ok() {
                    // Gh #679: live display tunables read the merged config cell,
                    // so a successful write reloads it through the same precedence
                    // `/reload` uses. A failed write changes nothing in memory.
                    if let Err(err) = ui.refresh_config_cell() {
                        tracing::warn!(%err, key, "saved setting but could not reload the live config");
                    } else if let Err(err) = ui.refresh_live_agent_config() {
                        tracing::warn!(%err, key, "saved setting but could not refresh the agent config");
                    }
                }
                outcome
            },
        );
        UiHooks {
            // Gh #632 §1: the `/mcp` modal paints from a snapshot, and a landing
            // arrives on whichever thread looks next - the tick compares the
            // table's version, re-reads the snapshot when it moved, and asks for
            // the frame that paints it.
            mcp_version: {
                let ui = self.clone();
                Some(Arc::new(move || ui.mcp_manager().bridge().specs_version()) as Arc<_>)
            },
            run_shell: Some(self.shell_runner()),
            external_editor: Some(Arc::new(external_editor)),
            // Gh #407: an interactive `!` command inherits the terminal, the
            // same way `$EDITOR` does. The loop has already stopped the
            // interface (and its reader) before this runs, so the child gets the
            // real TTY rather than a pipe.
            run_interactive: {
                let cwd = self.cwd.clone();
                Some(Arc::new(move |command: &str| {
                    crate::tui::editor::interactive_run(&cwd, command)
                }) as lca_ui::state::InteractiveShell)
            },
            persist_screen_mode: Some(Arc::new(persist_screen_mode) as _),
            persist_setting: Some(persist_setting),
            // Gh #397: the project layer's own writer, and the trust bit that
            // says whether a write there can take effect. Both are honest about
            // failure: a picker that cannot write says so instead of showing a
            // state it did not reach.
            persist_project_setting: {
                let cwd = self.cwd.clone();
                Some(Arc::new(move |key: &str, value: Option<String>| {
                    crate::persist_project_setting(&cwd, key, value.as_deref())
                        .map_err(|err| err.to_string())
                }) as lca_ui::ProjectSettingPersist)
            },
            project_layer_trusted: {
                let grants = self.grants.clone();
                let cwd = self.cwd.clone();
                Some(Arc::new(move || crate::lock(&grants).is_trusted_here(&cwd))
                    as Arc<dyn Fn() -> bool + Send + Sync>)
            },
            settings_rows: super::display::settings_rows(self, self.data.clone()),
            persona_list: self.persona_list_hook(),
            persona_check: self.persona_check_hook(),
            persona_apply: self.persona_apply_hook(),
            cycle_model: {
                let ui = self.clone();
                Some(Arc::new(move |forward: bool| ui.cycle_model(forward)))
            },
            thinking_offered: {
                let ui = self.clone();
                // gh #41: the picker offers the current model's allowed
                // set in canonical order (a model without `high` never
                // shows it); models without a set offer everything.
                // Gh #242: the user's `[models.thinking_levels]` set
                // wins; else the model's advertised `thinking_levels`
                // extras filter the order (unknown names drop, empty
                // means no reasoning and the picker notices instead).
                Some(Arc::new(move || {
                    let model = ui
                        .model_cell
                        .lock()
                        .unwrap_or_else(|p| p.into_inner())
                        .id
                        .clone();
                    let config = crate::lock(&ui.config);
                    let advertised = ui
                        .all_models()
                        .into_iter()
                        .find(|info| info.id == model)
                        .and_then(|info| {
                            info.extras
                                .get(lca_protocol::THINKING_LEVELS_EXTRA)
                                .cloned()
                        });
                    offered_levels(
                        config.allowed_thinking_levels(&model),
                        advertised.as_deref(),
                    )
                }))
            },
            // Gh #42/#402: the loop asks after every turn; the helper reports
            // only a cause it has not reported yet, so quiet turns stay quiet.
            // The seen-cause set lives inside the hook (see `display`).
            cache_miss_notice: Some(Self::cache_miss_notice_hook(self)),
            set_thinking: {
                let ui = self.clone();
                Some(Arc::new(move |level: Option<&str>| {
                    let model = ui
                        .model_cell
                        .lock()
                        .unwrap_or_else(|p| p.into_inner())
                        .id
                        .clone();
                    // The clamp is the model's: a level outside its
                    // `models.thinking_levels` set becomes its default,
                    // and unset stays unset (the provider's choice).
                    let effective = crate::lock(&ui.config).clamp_thinking(level, &model);
                    let previous = ui
                        .thinking_cell
                        .lock()
                        .unwrap_or_else(|p| p.into_inner())
                        .clone();
                    *ui.thinking_cell.lock().unwrap_or_else(|p| p.into_inner()) = effective.clone();
                    let saved = crate::persist_setting("thinking", effective.as_deref());
                    let notice = match (level, effective.as_deref()) {
                        (Some(asked), Some(effort)) if asked != effort => {
                            format!("thinking: {effort} ({asked} is not offered by {model})")
                        }
                        (_, Some(effort)) => format!("thinking: {effort}"),
                        (_, None) => "thinking: provider default".to_string(),
                    };
                    // gh #47 review: the log's witness of the switch,
                    // like `model-change` - but only when the level
                    // actually moved.
                    if let Some(record) = crate::models::thinking_level_change_record(
                        previous.as_deref(),
                        effective.as_deref(),
                    ) {
                        let session = ui.session();
                        if let Err(err) = ui.store.append(&session, record) {
                            return format!("{notice} - not recorded: {err}");
                        }
                    }
                    match saved {
                        Ok(()) => notice,
                        Err(err) => format!("{notice} - not saved: {err}"),
                    }
                }))
            },
            // Gh #412: `/persona`. Three seams, and the split is the atomic
            // guarantee:
            //
            // - `persona_list` reads the config's bundles that apply here (an
            //   untrusted project's never loaded, so they cannot be listed).
            // - `persona_check` answers "is every field reachable **in this
            //   session**" - the model in the offered set, the level offered by
            //   *that* model, every tool registered. It writes nothing.
            // - `persona_apply` runs only after a clean check, and writes through
            //   the same paths `/model`, `/thinking` and the tool gate use.
            // Gh #396: mirrors `save_default_model` exactly - one key, one
            // notice shape, the same `persist_setting`. `thinking` is the startup
            // default (`Config::thinking`), so `None` (the picker's "unset")
            // removes the key and the provider decides.
            save_default_thinking: Some(Arc::new(
                |level: Option<&str>| match crate::persist_setting("thinking", level) {
                    Ok(()) => match level {
                        Some(level) => {
                            format!("default thinking saved: {level} - new sessions start here")
                        }
                        None => "default thinking cleared: new sessions use the provider default"
                            .to_string(),
                    },
                    Err(err) => format!("could not save the default thinking level: {err}"),
                },
            )),
            save_default_model: Some(Arc::new(|id: &str| {
                // One key: `model` is the startup default
                // (`resolve_model_id`), the provider extension is the
                // configured one, and a model's *profile* rides its entry
                // in the models list (gh #31) - so the saved default is
                // complete without a second key.
                match crate::persist_setting("model", Some(id)) {
                    Ok(()) => format!("default model saved: {id} - new sessions start here"),
                    Err(err) => format!("could not save the default model: {err}"),
                }
            })),
            models: {
                let ui = self.clone();
                Some(Arc::new(move || {
                    super::display::model_rows(&ui.offered_models(), &ui.live_name())
                }))
            },
            prompt_templates: {
                let ui = self.clone();
                Some(Arc::new(move || {
                    lca_tools::prompts::collect(&crate::prompt_roots(&ui.cwd, ui.is_trusted()))
                }))
            },
            double_escape_action: {
                let ui = self.clone();
                // Reads the live cell: a `/settings` cycle applies to
                // the next Esc Esc without a restart.
                Some(Arc::new(move || {
                    crate::lock(&ui.config)
                        .ui_double_escape_action()
                        .to_string()
                }))
            },
            display_tuning: Some(Arc::new({
                let ui = self.clone();
                move || display_tuning(&crate::lock(&ui.config))
            })),
            current_session_id: {
                let ui = self.clone();
                Some(Arc::new(move || {
                    crate::lock(&ui.current_session).id().to_string()
                }))
            },
            scoped_models: {
                let ui = self.clone();
                Some(Arc::new(move || {
                    let live = ui.live_name();
                    let scope = crate::lock(&ui.config).models_enabled().to_vec();
                    ui.all_models()
                        .iter()
                        .filter_map(|model| {
                            let row = super::display::model_label(model, &live)?;
                            Some(lca_ui::state::ScopedModelRow {
                                id: row.id,
                                label: row.label,
                                context: model.context_window,
                                enabled: crate::models::in_scope(model, &scope),
                            })
                        })
                        .collect()
                }))
            },
            save_scoped_models: {
                let ui = self.clone();
                Some(Arc::new(move |ids: Vec<String>| {
                    // pi's normalize rule: a set covering every offered
                    // model is no restriction - persist the empty scope.
                    let all: Vec<String> =
                        ui.all_models().into_iter().map(|model| model.id).collect();
                    let ids = if !all.is_empty() && all.iter().all(|id| ids.contains(id)) {
                        Vec::new()
                    } else {
                        ids
                    };
                    if let Err(err) = crate::persist_setting_list("models.enabled", &ids) {
                        return format!("could not persist models.enabled: {err}");
                    }
                    super::apply_models_scope(&ui.config, ids.clone());
                    if ids.is_empty() {
                        "rotation covers every model (models.enabled cleared)".to_string()
                    } else {
                        format!(
                            "rotation: {} model{} in scope",
                            ids.len(),
                            if ids.len() == 1 { "" } else { "s" }
                        )
                    }
                }))
            },
            trust_needed: {
                let grants = self.grants.clone();
                let cwd = self.cwd.clone();
                let registry = self.registry().clone();
                Some(Arc::new(move || {
                    // gh #80: a startup override settles the question
                    // before any vote or prompt: forced distrust and a
                    // session refusal both mean no ask.
                    {
                        let store = grants.lock().unwrap_or_else(|p| p.into_inner());
                        if store.is_force_untrusted() || store.is_refused_for_session(&cwd) {
                            return false;
                        }
                    }
                    // Gh #45's vote runs before the operator is asked:
                    // the first yes/no decides (remembered or not),
                    // undecided falls through to the prompt below.
                    let cwd_text = cwd.to_string_lossy().into_owned();
                    let voter = registry.clone();
                    let (vote, remember) =
                        lca_core::drive_blocking(
                            async move { voter.project_trust(&cwd_text).await },
                        );
                    match vote {
                        lca_protocol::TrustVote::Yes | lca_protocol::TrustVote::No => {
                            let trusted = vote == lca_protocol::TrustVote::Yes;
                            let mut store = grants.lock().unwrap_or_else(|p| p.into_inner());
                            if remember {
                                let _ = store.set_trusted(&cwd, trusted);
                            } else if trusted {
                                store.trust_for_session(&cwd);
                            } else {
                                // Gh #630: an unremembered "no" used to record
                                // nothing, so the vote that answered the
                                // question did not suppress the question and
                                // the next check asked again.
                                store.distrust_for_session(&cwd);
                            }
                            return false;
                        }
                        lca_protocol::TrustVote::Undecided => {}
                    }
                    // Prompt only when there is something to gate: a project
                    // `.lca/config.toml` that is not trusted yet (ADR-0039),
                    // or project-local extensions waiting on that same
                    // trust (gh #138).
                    let trusted = grants
                        .lock()
                        .unwrap_or_else(|p| p.into_inner())
                        .is_trusted_here(&cwd);
                    // gh #463: the same `cwd == data_dir` check the extension
                    // scan makes, because a project config file is also the
                    // user's own when the project root is the data home.
                    let data_dir = crate::data_dir();
                    let project_config_is_the_user_file =
                        crate::project_ext::same_path(&cwd.join(".lca"), &data_dir);
                    !trusted
                        && !project_config_is_the_user_file
                        && (cwd.join(".lca").join("config.toml").is_file()
                            || project_extensions_wait(&cwd, &data_dir))
                }))
            },
            stage_bug: {
                // Gh #411: stage a **scrubbed copy** of the transcript from the
                // reporter's answers, show the user what it contains, and write
                // only if they confirm. The closure owns the whole plan, so the
                // interface holds a string and a decision and never sees a secret
                // or a zip.
                let cwd = self.cwd.clone();
                let store = self.store.clone();
                let current_session = self.current_session.clone();
                Some(Arc::new(move |description: &lca_ui::BugDescription| {
                    let data = crate::data_dir();
                    let description = crate::bug::Description {
                        what_happened: description.what_happened.clone(),
                        expected: description.expected.clone(),
                    };
                    // Read the live session handle at choice time: a fresh
                    // session is still a lazy pending handle with no directory,
                    // which `session()` by id cannot resolve.
                    let session = crate::lock(&current_session).clone();
                    let plan = crate::bug::stage_session_with(
                        &store,
                        &session,
                        &data,
                        &cwd,
                        &cwd,
                        &description,
                    )
                    .map_err(|err| format!("bug failed: {err}"))?;
                    Ok(super::bug::inspection_from_plan(plan))
                }))
            },
            start_bug_summary: {
                let (start, _, _) = self.bug_summary_hooks();
                Some(start)
            },
            poll_bug_summary: {
                let (_, poll, _) = self.bug_summary_hooks();
                Some(poll)
            },
            cancel_bug_summary: {
                let (_, _, cancel) = self.bug_summary_hooks();
                Some(cancel)
            },
            trust_apply: {
                let grants = self.grants.clone();
                let cwd = self.cwd.clone();
                let ui = self.clone();
                Some(Arc::new(move |choice: lca_ui::state::TrustChoice| {
                    let mut notice = {
                        let mut store = grants.lock().unwrap_or_else(|p| p.into_inner());
                        match choice {
                            lca_ui::state::TrustChoice::Persist(trusted) => {
                                if let Err(err) = store.set_trusted(&cwd, trusted) {
                                    return format!("could not save trust: {err}");
                                }
                                if trusted {
                                    store.set_force_untrusted(false);
                                }
                                if trusted {
                                    format!("trusted {} (remembered)", cwd.display())
                                } else {
                                    format!("{} marked untrusted", cwd.display())
                                }
                            }
                            lca_ui::state::TrustChoice::Session(trusted) => {
                                if trusted {
                                    store.set_force_untrusted(false);
                                    store.trust_for_session(&cwd);
                                    format!("trusted {} for this session", cwd.display())
                                } else {
                                    store.distrust_for_session(&cwd);
                                    format!("{} stays untrusted for this session", cwd.display())
                                }
                            }
                        }
                    };
                    // Gh #677: project selection rules and prompt templates
                    // follow the live trust answer; rebuild the next turn's
                    // roots now so `/trust` and revoking it take effect.
                    if let Err(err) = ui.refresh_live_agent_config() {
                        tracing::warn!(%err, "trust changed but agent config refresh failed");
                    }
                    // Gh #192 P3: js-host's project `.js` tools/hooks/commands
                    // are gated on the same live trust answer, and the registry
                    // plans tool specs once per build - rebuild the registry so
                    // trusting loads them and revoking hides them without a
                    // restart.
                    let report = ui.reload();
                    if report.notice.starts_with("reload failed") {
                        notice.push('\n');
                        notice.push_str(&report.notice);
                    }
                    notice
                }))
            },
            session_list: Some(self.session_list()),
            start_session_stream: Some(self.start_session_stream()),
            poll_session_stream: Some(self.poll_session_stream()),
            // Gh #395 slice 5: the conversation index, lazily, through the same
            // channel and poll as the listing.
            session_index: Some(self.session_index()),
            switch_session: Some(self.switch_session()),
            // Gh #395 slice 4: a row from another project is named by the
            // command that opens it there, not by a switch this run cannot make.
            resume_elsewhere: Some(self.resume_elsewhere()),
            // Gh #409 §4.1: the mode's one cell, its log write, and the
            // audit-view read a resume needs when a compaction hid the entry.
            plan_mode: self.plan_mode.clone(),
            persist_plan_mode: Some(self.persist_plan_mode()),
            resume_plan_mode: Some(self.resume_plan_mode()),
            // Gh #675: a --no-session run owns a temp store dropped at exit,
            // so the interface's own resume hints must stay silent.
            volatile: self._volatile.is_some(),
            // Gh #635: the teardown flag, shared with this host's blocking
            // seams (the prompt and dialog installers above).
            shutdown: self.shutdown.clone(),
            // Gh #135: publish the live session snapshot and drain queued
            // session-control actions each loop iteration.
            session_control: Some(self.session_control_poll()),
            // Gh #168: publish each painted frame and drain queued raw keys.
            screen_publisher: Some(self.screen_publisher()),
            key_injector: Some(self.key_injector()),
            // Gh #635: the turn's write target, distinct from the display
            // switch above - see `BindSession`'s doc comment.
            bind_session: Some(self.bind_session()),
            load_attachment: Some(self.load_attachment()),
            copy_to_clipboard: Some(Arc::new(|text: &str| native_clipboard(text))),
            read_clipboard: Some(super::attach::read_clipboard_hook()),
            read_clipboard_files: Some(super::attach::read_clipboard_files_hook()),
            open_url: Some(Arc::new(open_url)),
            session_tree: Some(self.entry_tree()),
            new_session: Some(self.new_session()),
            tree_filter_mode: Some(self.tree_filter_mode()),
            label_record: Some(self.label_record()),
            branch_here: Some(self.branch_here()),
            record_turn: Some(self.record_turn()),
            rename_session: Some(self.rename_session()),
            fork_at: Some(self.fork_at()),
            fork_record: Some(self.fork_record()),
            set_label: Some(self.set_label()),
            list_labels: Some(self.list_labels()),
            delete_session: Some(self.delete_session()),
            clone_session: Some(self.clone_session()),
            reload: Some(self.reload_hook()),
            grants: Some(self.grants()),
            revoke_grant: Some(self.revoke_grant()),
            // gh #53: the MCP manager behind the verb hooks. The cell
            // swaps on `/reload`; the bridge rebuilds in place.
            mcp_action: {
                let mcp = self.mcp.clone();
                Some(Arc::new(move |verb: &str, target: &str| {
                    current_manager(&mcp).act(verb, target)
                }) as lca_ui::McpAction)
            },
            poll_mcp: {
                let mcp = self.mcp.clone();
                Some(Arc::new(move || current_manager(&mcp).poll()) as lca_ui::McpPoll)
            },
            // Gh #418 Phase G: the `/mcp` modal reads data rows and notices,
            // never widgets - `lca-mcp` composes no display (ADR-0047), so the
            // conversion to the UI's own types happens here, in the host.
            mcp_list: {
                let mcp = self.mcp.clone();
                let warnings = self.mcp_warnings.clone();
                Some(Arc::new(move || {
                    let snapshot = current_manager(&mcp).modal_rows(&warnings);
                    lca_ui::McpSnapshot {
                        rows: snapshot.rows.into_iter().map(to_ui_row).collect(),
                        warnings: snapshot.warnings,
                    }
                }) as lca_ui::McpList)
            },
            mcp_detail: {
                let mcp = self.mcp.clone();
                Some(Arc::new(move |server: &str| {
                    current_manager(&mcp).modal_detail(server).map(to_ui_detail)
                }) as lca_ui::McpDetail)
            },
            mcp_begin_sign_in: {
                let mcp = self.mcp.clone();
                Some(Arc::new(move |server: &str| {
                    current_manager(&mcp).begin_interactive_sign_in(server)
                }) as lca_ui::McpBeginSignIn)
            },
            mcp_submit_redirect: {
                let mcp = self.mcp.clone();
                Some(Arc::new(move |server: &str, redirect: &str| {
                    current_manager(&mcp).submit_redirect(server, redirect)
                }) as lca_ui::McpSubmitRedirect)
            },
            mcp_cancel_sign_in: {
                let mcp = self.mcp.clone();
                Some(Arc::new(move |server: &str| {
                    current_manager(&mcp).cancel_sign_in(server);
                }) as lca_ui::McpCancelSignIn)
            },
            // Gh #397 slice 3: `/config` reads local resource trees and writes
            // one selection file synchronously; the host side is `resources.rs`.
            list_config: {
                let ui = self.clone();
                Some(Arc::new(move || ui.config_resources()) as lca_ui::ListConfig)
            },
            persist_resource_rule: {
                let ui = self.clone();
                Some(Arc::new(move |write: &lca_ui::ResourceRuleWrite| {
                    crate::ext::persist_resource_rule(&ui.data, &ui.cwd, ui.is_trusted(), write)?;
                    // Gh #669: `/config` toggles packaged skills; rebuild the
                    // next turn's loadout/prompt from the fresh selection files.
                    if let Err(err) = ui.refresh_live_agent_config() {
                        tracing::warn!(%err, package = %write.package, "resource rule saved but agent config refresh failed");
                    }
                    Ok(())
                }) as lca_ui::PersistResourceRule)
            },
            // gh #3: the `/ext` manager reads local state (registry +
            // grant store + config), so every hook is synchronous.
            // Built beside the row assembly; assigned here.
            list_managed: {
                let (list, _, _) = self.extman_hooks();
                Some(list)
            },
            toggle_managed: {
                let (_, toggle, _) = self.extman_hooks();
                Some(toggle)
            },
            set_managed_strategy: {
                let (_, _, strategy) = self.extman_hooks();
                Some(strategy)
            },
            // #227: the hub fetches rows on the chat-spawned worker
            // and installs through consent; both polls below keep the
            // interface painting while each runs.
            fetch_extensions: {
                let (fetch, _, _) = self.hub_hooks();
                Some(fetch)
            },
            confirm_install: {
                let (_, confirm, _) = self.hub_hooks();
                Some(confirm)
            },
            poll_install: {
                let (_, _, poll) = self.hub_hooks();
                Some(poll)
            },
            // R4: a background login/identity step reports back through the
            // loop's poll instead of blocking the input thread on a
            // 300-second OAuth callback; Escape cancels it.
            poll_login: {
                let ui = self.clone();
                Some(Arc::new(move || ui.poll_login()) as lca_ui::LoginPoll)
            },
            cancel_login: {
                let ui = self.clone();
                Some(Arc::new(move || ui.cancel_login()) as lca_ui::LoginCancel)
            },
            // `/compact` summarizes on its own thread; the loop polls the
            // state so the interface keeps painting (and the separator can
            // say `Working`) for the whole model round-trip.
            poll_compact: {
                let state = self.compact_state.clone();
                Some(Arc::new(move || {
                    let mut guard = state
                        .lock()
                        .unwrap_or_else(|poisoned| poisoned.into_inner());
                    // Hand off a finished compaction once, the way
                    // `poll_login` takes its result; `Running` stays put
                    // until there is something to hand over.
                    match guard.clone() {
                        lca_ui::CompactState::Done(notice) => {
                            *guard = lca_ui::CompactState::Idle;
                            lca_ui::CompactState::Done(notice)
                        }
                        ongoing => ongoing,
                    }
                }) as lca_ui::CompactPoll)
            },
            // Gh #601: the `/tree` `s` key's host side. Same shape as
            // `poll_compact` above - the closure spawns and returns, the poll
            // hands a finished state over once.
            start_branch_summary: {
                let (start, _) = self.branch_summary_hooks();
                Some(start)
            },
            poll_branch_summary: {
                let (_, poll) = self.branch_summary_hooks();
                Some(poll)
            },
            // gh #12: the transcript's pre-parse markdown pipeline rides
            // whatever native extensions provide, in registration order.
            open_sessions: self.open_sessions.clone(),
            live_commands: {
                let ui = self.clone();
                Some(Arc::new(move || lca_ui::state::CommandTable {
                    slash_commands: ui.slash_commands(),
                    dialog_commands: ui.dialog_commands(),
                    command_completions: ui.registry().command_completions(),
                }))
            },
            markdown_transformers: collect_markdown_transformers(&self.registry().handles()),
            // Gh #408: populated by `Ui::options` from the registry; `hooks()`
            // itself stays pure because persona and other seams call it too.
            autocomplete_triggers: Vec::new(),
            // Gh #373 gap 6: the panel takes 40 of the terminal's columns, so below
            // 90 it hides itself rather than squeezing the transcript to nothing -
            // pi's responsive-side-panel shape (`w >= 90`). The predicate is asked
            // every frame and again before a key is routed to the panel, so a HUD
            // hidden by this breakpoint never owns the keyboard.
            panel_visible: Some(Arc::new(|cols: u16, _rows: u16| cols >= 90)),
        }
    }

    /// The project's grants (S8), in the store's own granularity: extension
    /// enablement and the approved proposal set are install consent (their
    /// revoke path is `ext disable` / re-consent); the ad hoc patterns are
    /// revocable in place.
    fn grants(&self) -> lca_ui::state::GrantList {
        let grants = self.grants.clone();
        let cwd = self.cwd.clone();
        Arc::new(move || {
            let store = grants.lock().unwrap_or_else(|p| p.into_inner());
            let mut out: Vec<lca_ui::state::GrantEntry> = Vec::new();
            // ADR-0039: the trust decision and the rules come first, so the
            // view explains why commands do (or do not) prompt.
            out.push(lca_ui::state::GrantEntry {
                install_consent: true,
                subject: "trust".to_string(),
                // Gh #630: the resolved state in the user's words, so
                // "refused for this session" and "nobody has answered" are not
                // the same line (both used to read "untrusted").
                detail: match store.project_trust(&cwd) {
                    lca_permissions::ProjectTrust::Untrusted => {
                        "untrusted (run /trust)".to_string()
                    }
                    state => state.word().to_string(),
                },
                revocable: false,
                rule: None,
            });
            out.extend(crate::permission_rules::public_sites_rows(&store, &cwd));
            for rule in store.rules(&cwd) {
                let scope = match rule.scope {
                    lca_permissions::RuleScope::Session => "session",
                    lca_permissions::RuleScope::Project => "project",
                    lca_permissions::RuleScope::Global => "global",
                };
                let decision = match rule.decision {
                    lca_permissions::RuleDecision::Allow => "allow",
                    lca_permissions::RuleDecision::Deny => "deny",
                };
                // Gh #630: the grants view says which kind each rule is
                // about, so a `read` rule cannot read as a broad one.
                let detail = format!("{decision} {}", rule.label());
                out.push(lca_ui::state::GrantEntry {
                    install_consent: false,
                    subject: format!("rule [{scope}]"),
                    detail,
                    revocable: true,
                    rule: Some(rule),
                });
            }
            for (name, enabled) in store.extensions(&cwd) {
                out.push(lca_ui::state::GrantEntry {
                    install_consent: true,
                    subject: name,
                    detail: if enabled {
                        "enabled".to_string()
                    } else {
                        "disabled".to_string()
                    },
                    revocable: false,
                    rule: None,
                });
            }
            for pattern in store.proposal_patterns(&cwd) {
                out.push(lca_ui::state::GrantEntry {
                    install_consent: true,
                    subject: "approved proposal".to_string(),
                    detail: pattern,
                    revocable: false,
                    rule: None,
                });
            }
            for pattern in store.patterns(&cwd) {
                out.push(lca_ui::state::GrantEntry {
                    install_consent: false,
                    subject: "ad hoc".to_string(),
                    detail: pattern,
                    revocable: true,
                    rule: None,
                });
            }
            for pattern in store.net_patterns(&cwd) {
                out.push(lca_ui::state::GrantEntry {
                    install_consent: false,
                    subject: "ad hoc net".to_string(),
                    detail: pattern,
                    revocable: true,
                    rule: None,
                });
            }
            for (extension, grant) in store.all_fs_path_grants(&cwd) {
                out.push(lca_ui::state::GrantEntry {
                    install_consent: false,
                    subject: "ad hoc fs path".to_string(),
                    detail: format!(
                        "{} {} {} {}",
                        extension,
                        grant.scope,
                        grant.path.display(),
                        match grant.mode {
                            lca_permissions::FsMode::Read => "read",
                            lca_permissions::FsMode::ReadWrite => "read-write",
                        }
                    ),
                    revocable: true,
                    rule: None,
                });
            }
            out
        })
    }

    /// Revoke one ad hoc grant through the store's own write path (S8).
    fn revoke_grant(&self) -> lca_ui::state::GrantRevoke {
        let grants = self.grants.clone();
        let cwd = self.cwd.clone();
        Arc::new(move |entry: &lca_ui::state::GrantEntry| -> String {
            let mut store = grants.lock().unwrap_or_else(|p| p.into_inner());
            if let Some(rule) = &entry.rule {
                return crate::permission_rules::remove_row(&mut store, &cwd, rule);
            }
            if entry.subject == "public sites" {
                return crate::permission_rules::revoke_public_sites(
                    &mut store,
                    &cwd,
                    &entry.detail,
                );
            }
            let result = if entry.subject == "ad hoc net" {
                store.revoke_net_pattern(&cwd, &entry.detail)
            } else if entry.subject == "ad hoc fs path" {
                let mut parts = entry.detail.splitn(3, ' ');
                match (parts.next(), parts.next()) {
                    (Some(extension), Some(scope)) => store.revoke_fs_path(&cwd, extension, scope),
                    _ => return format!("could not revoke {}: unreadable grant", entry.detail),
                }
            } else {
                store.revoke_pattern(&cwd, &entry.detail)
            };
            match result {
                Ok(()) if entry.subject == "ad hoc fs path" => {
                    format!("revoked {} - the next call will refuse it", entry.detail)
                }
                Ok(()) => format!("revoked {} - the next action will ask again", entry.detail),
                Err(err) => format!("could not revoke {}: {err}", entry.detail),
            }
        })
    }

    /// The `!`/`!!` runner (R4): the command runs on its own thread in its
    /// own process group, streamed to the card, cancellable by Escape.
    fn shell_runner(&self) -> lca_ui::ShellRunner {
        let store = self.store.clone();
        let session_cell = self.current_session.clone();
        let cwd = self.cwd.clone();
        Arc::new(
            move |command: &str,
                  excluded: bool,
                  sink: std::sync::mpsc::SyncSender<ShellEvent>|
                  -> ShellHandle {
                let session = session_cell
                    .lock()
                    .unwrap_or_else(|p| p.into_inner())
                    .clone();
                // `!` is context; `!!` is not (FR-UI-14).
                if !excluded {
                    let _ = store.append(
                        &session,
                        Record::User {
                            v: lca_protocol::FORMAT_VERSION,
                            ts: lca_session::now_ms(),
                            id: lca_session::new_record_id(),
                            parent: None,
                            content: format!("!{command}"),
                            attachments: Vec::new(),
                            queue: None,
                        },
                    );
                }
                // R4: the command runs on its own thread, in its own
                // process group (`spawn_direct`), so a long command
                // never freezes the interface and Escape can kill the
                // whole tree.
                let mut child = match lca_tools::spawn_direct(
                    "sh",
                    &["-c".to_string(), command.to_string()],
                    &cwd,
                ) {
                    Ok(child) => child,
                    Err(err) => {
                        let _ = sink.send(ShellEvent::Chunk(format!("shell failed: {err}")));
                        let _ = sink.send(ShellEvent::Done(Some(1)));
                        return Arc::new(|| {});
                    }
                };
                let stdout = child.stdout();
                let stderr = child.stderr();
                let child = Arc::new(Mutex::new(child));
                let cancel_child = child.clone();
                let cancel: ShellHandle = Arc::new(move || {
                    if let Ok(mut child) = cancel_child.lock() {
                        child.kill_tree();
                    }
                });
                let out_sink = sink.clone();
                let err_sink = sink.clone();
                std::thread::spawn(move || {
                    let out = std::thread::spawn(move || read_into(stdout, &out_sink));
                    let err = std::thread::spawn(move || read_into(stderr, &err_sink));
                    // Poll rather than hold the lock across `wait()`:
                    // the cancel closure needs the lock to kill the
                    // tree, and a blocking `wait()` holding it would
                    // deadlock a long-running command (R4).
                    let code = loop {
                        let status = {
                            let mut child = child.lock().unwrap_or_else(|p| p.into_inner());
                            child.try_wait()
                        };
                        match status {
                            Ok(Some(code)) => break Some(code),
                            Ok(None) => {
                                std::thread::sleep(std::time::Duration::from_millis(50));
                            }
                            Err(_) => break None,
                        }
                    };
                    let _ = out.join();
                    let _ = err.join();
                    let _ = sink.send(ShellEvent::Done(code));
                });
                cancel
            },
        )
    }
}

#[cfg(test)]
#[path = "ambient_settings_tests.rs"]
mod ambient_settings_tests;

#[cfg(test)]
#[path = "settings_live_tests.rs"]
mod settings_live_tests;

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    // Verifies: S1 (ADR-0037 third annotation) - a fresh session defaults
    // to the main-screen renderer (terminal scrollback), and a persisted
    // `/fullscreen` choice still wins either way.
    #[test]
    fn the_fresh_screen_mode_is_scrollback_and_a_persisted_pick_wins() {
        let root = lca_testkit::scratch_path("lca-screen-mode");
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).expect("mkdir");
        // No ui.json: scrollback (main screen, false) is the default.
        assert_eq!(initial_screen_mode(&root, None), (false, None));
        // A persisted fullscreen pick is honored.
        std::fs::write(root.join("ui.json"), "{\"fullscreen\":true}").expect("write");
        assert_eq!(initial_screen_mode(&root, None), (true, None));
        std::fs::write(root.join("ui.json"), "{\"fullscreen\":false}").expect("write");
        assert_eq!(initial_screen_mode(&root, None), (false, None));
        let _ = std::fs::remove_dir_all(&root);
    }

    // Verifies: gh #112 - an unrelated `true` in ui.json does not
    // enable fullscreen (the old substring parse did); the config
    // file fills in only when nothing persisted.
    #[test]
    fn an_unrelated_true_does_not_enable_fullscreen() {
        let root = lca_testkit::scratch_path("lca-screen-mode-112");
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).expect("mkdir");
        std::fs::write(
            root.join("ui.json"),
            "{\"fullscreen\": false, \"other\": true}",
        )
        .expect("write");
        assert_eq!(initial_screen_mode(&root, Some(true)), (false, None));
        std::fs::remove_file(root.join("ui.json")).expect("remove");
        assert_eq!(initial_screen_mode(&root, Some(true)), (true, None));
        assert_eq!(initial_screen_mode(&root, Some(false)), (false, None));
        assert_eq!(initial_screen_mode(&root, None), (false, None));
        let _ = std::fs::remove_dir_all(&root);
    }

    // Verifies: gh #112 - malformed persistence falls back and says so
    // loudly instead of substring-matching its way fullscreen.
    #[test]
    fn malformed_persistence_falls_back_with_a_warning() {
        let root = lca_testkit::scratch_path("lca-screen-mode-bad");
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).expect("mkdir");
        for body in ["not json", "{\"fullscreen\": \"yes\"}", "{}"] {
            std::fs::write(root.join("ui.json"), body).expect("write");
            let (mode, warning) = initial_screen_mode(&root, None);
            assert!(!mode, "scrollback fallback: {body}");
            assert!(
                warning.as_deref().unwrap_or_default().contains("ui.json"),
                "loud: {body}"
            );
        }
        let _ = std::fs::remove_dir_all(&root);
    }

    // The python probe mirrors scripts/traceability.sh: the repo already
    // requires a python on PATH, so the mock editor is one everywhere
    // (Windows CI included).
    pub(crate) fn python_on_path_for_tests() -> String {
        python_on_path()
    }

    fn python_on_path() -> String {
        for candidate in ["python3", "python", "py"] {
            let probing = std::process::Command::new(candidate)
                .arg("-c")
                .arg("pass")
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .status();
            if probing.is_ok_and(|status| status.success()) {
                return candidate.to_string();
            }
        }
        panic!("a python is required on PATH (scripts/traceability.sh needs one too)");
    }
}

// Verifies: gh #242 - the offered set resolves user config first,
// then the model's advertised extras, then everything: an empty
// advertisement means no reasoning (the picker notices instead).
#[test]
fn offered_levels_prefer_config_then_extras_then_all() {
    assert_eq!(
        offered_levels(Some(&["low".to_string()]), Some("low,medium,high")),
        vec!["low".to_string()],
        "config wins over extras"
    );
    assert_eq!(
        offered_levels(None, Some("high,low")),
        vec!["low".to_string(), "high".to_string()],
        "extras filter to canonical order"
    );
    assert_eq!(
        offered_levels(None, Some("bogus")),
        Vec::<String>::new(),
        "unknown names drop"
    );
    assert_eq!(
        offered_levels(None, Some("")),
        Vec::<String>::new(),
        "advertised empty means no reasoning"
    );
    assert_eq!(offered_levels(None, None).len(), 7, "unknown offers all");
}
