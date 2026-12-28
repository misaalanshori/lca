//! The interface's options (S1): the static inputs and closures handed to the
//! loop. Split from `commands.rs` at gate 11's 1,200-line ceiling; an inherent
//! `impl Ui` may live in a sibling file.

use std::sync::Arc;

use lca_config::ColorMode;
use lca_ui::UiOptions;

use super::Ui;

impl Ui {
    /// Commands the interface runs on a worker thread because they may open
    /// host dialogs (gh #224): the registry's declaration plus host aliases.
    pub(super) fn dialog_commands(&self) -> Vec<String> {
        let registry = self.registry();
        let listed = registry.dialog_commands();
        let mut dialog_commands = listed.clone();
        for full in listed {
            if let Some(alias) = super::commands::dialog_alias(&full) {
                dialog_commands.push(alias.to_string());
            }
        }
        dialog_commands
    }

    /// The interface's options (S1): the static inputs plus the closure the
    /// interface calls for every slash command.
    pub(super) fn options(self: &Arc<Self>) -> UiOptions {
        let ui = self.clone();
        // Snapshot the cells up front: a `crate::lock` temporary inside
        // the literal below would live until the whole struct builds,
        // deadlocking the first later field that locks the same cell
        // (std Mutex is not reentrant).
        let config = crate::lock(&self.config).clone();
        let yolo =
            crate::lock(&self.grants).permission_mode() == lca_permissions::PermissionMode::Yolo;
        let (keybinding_overrides, keybinding_error) =
            crate::load_user_keybindings(&crate::data_dir());
        let trusted = crate::lock(&self.grants).is_trusted_here(&self.cwd);
        // Gh #408: enabled extensions that declared `autocomplete-trigger`.
        // Discovery is one guest call per such handle; a refused prefix or a
        // failed enumeration lands as a startup warning line naming the cause.
        let mut hooks = self.hooks();
        let (triggers, trigger_warnings) = super::autocomplete_triggers::collected(&self.registry);
        hooks.autocomplete_triggers = triggers;
        // Gh #224: the commands the interface must run off its own thread
        // because they may open host dialogs. The registry records the
        // declaration; the `/revert` alias shares the revert command's leaf.
        let dialog_commands = self.dialog_commands();
        let invoke_command: lca_ui::CommandInvoker =
            // Gh #123: the invoker answers with an **ordered plan**. A guest
            // command's plan is passed through untouched (the registry's table is
            // where those names live); a built-in is the one-element case.
            Arc::new(move |name, argument| ui.dispatch_command_plan(name, argument));
        UiOptions {
            model_label: self.label_cell.clone(),
            context_window: self.context_window_cell.clone(),
            thinking: self.thinking_cell.clone(),
            theme: config.ui_theme().unwrap_or("auto").to_string(),
            // Gh #404 slice 1: the interface writes this when `/export` is
            // dispatched; the host reads it to write the page.
            export_view: self.export_view.clone(),
            // R7: themes live with the rest of the agent's data;
            // gh #70 runs add their explicit `--theme` dirs first.
            theme_extra_dirs: crate::invoke::theme_extra_dirs(
                &self.flags,
                &self.cwd,
                &crate::data_dir(),
                trusted,
            ),
            themes: {
                let dirs = crate::invoke::theme_extra_dirs(
                    &self.flags,
                    &self.cwd,
                    &crate::data_dir(),
                    trusted,
                );
                lca_ui::theme::theme_names_all(&dirs)
            },
            initial_lines: self.initial_head.clone(),
            initial_header: self.initial_header.clone(),
            initial_records: self.initial_records.clone(),
            initial_tail_lines: {
                let mut lines = self.initial_tail.clone();
                lines.extend(trigger_warnings);
                lines
            },
            initial_messages: self.initial_messages.clone(),
            models: super::display::model_rows(&self.offered_models(), &self.live_name()),
            // The session's prompt channel (run publishes its sender here)
            // and the consent flow's rows for the picker (gh #31 review).
            prompt_slot: self.prompt_slot.clone(),
            dialog_slot: self.dialog_slot.clone(),
            pending_models: Some({
                let ui = self.clone();
                Arc::new(move || ui.take_pending_models())
            }),
            plain: config.ui_color() == ColorMode::Never,
            // Gh #600: the rung the session theme is built at. `ui.color = never`
            // sits above it (the ladder rule), so a `never` session paints
            // nothing whatever this says.
            color_depth: lca_tui::engine::colors::current_color_depth(
                config.ui_color() == ColorMode::Never,
            ),
            yolo,
            // Gh #400: hand the pre-load terminal and its buffer to the loop
            // exactly once; a second `options()` gets `None` and would start
            // its own terminal, which only a bug would reach.
            early_input: crate::lock(&self.early_input).take(),
            thinking_visibility: config
                .thinking_visibility()
                .and_then(lca_ui::transcript::ThinkingVisibility::parse)
                .unwrap_or_default(),
            // gh #32: the configured shape, with the shipped frame as
            // the answer to anything the config layer already refused.
            codeblock_border: config
                .markdown_codeblock_border()
                .parse()
                .unwrap_or_default(),
            invoke_command,
            render_regions: self.render_regions.clone(),
            tool_cards: self.tool_cards.clone(),
            editor_component: self.editor_component.clone(),
            fleet: Some(self.fleet.clone()),
            ui_events: self.ui_events.clone(),
            ui_host: self.shared_ui.clone(),
            update_notice: Some(self.update_notice.clone()),
            login: Some(self.login_options()),
            pick_login: Some(self.login_pick()),
            complete_login: Some(self.login_complete()),
            confirm_login_grant: Some(self.login_confirm()),
            confirm_switch: Some(self.switch_confirm()),
            hooks,
            // Gh #110: bare `-r` opens the picker over the fresh session.
            open_resume_picker: self.resume_picker,
            // FR-UI-21/R2: a fresh session starts on the main screen (the
            // terminal's own selection); `/fullscreen` opts into the
            // alt-screen renderer and persists in `ui.json`, which wins
            // over the config file's `ui.fullscreen` when present (gh
            // #112; the malformed warning rides the transcript head).
            fullscreen: super::hooks::initial_screen_mode(
                &crate::data_dir(),
                config.ui_fullscreen(),
            )
            .0,
            // gh #76: queued follow-ups flush per `queue.follow_up_mode`.
            follow_up_mode: lca_protocol::QueueMode::parse(config.queue_follow_up_mode())
                .unwrap_or_default(),
            slash_commands: self.slash_commands(),
            dialog_commands,
            // Gh #123: each extension command's typed argument completion, from the
            // same registry snapshot the names come from.
            command_completions: self.registry().command_completions(),
            workspace: self.cwd.clone(),
            // gh #66: the user key file sits beside the config (the
            // settings ladder's user rung - below flags and env, which
            // have no key surface, and above the built-in defaults).
            keybinding_overrides,
            keybinding_error,
        }
    }
}
