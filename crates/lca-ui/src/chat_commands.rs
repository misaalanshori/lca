//! The command language and the session-switch path, split from
//! `chat.rs` (the 1,200-line ceiling).

use std::sync::Arc;

use lca_tui::engine::keybindings::KeybindingsManager;
use lca_tui::engine::keys;

pub(crate) use crate::command_help_table::command_help;

use super::chat::Chat;
use crate::chat_pickers::ModelPicker;
use crate::chat_pickers::{
    SettingsPicker, ThemePicker, ThinkingPicker, TrustPicker, thinking_offered_all,
};
use crate::state::Action;
use crate::transcript::{Compacted, MetaCard};
/// Commands that must wait for the turn boundary (composer-polish
/// fold-in): they touch the session while a running turn may be appending
/// to it, so they queue as pending commands and run when the turn ends
/// instead of racing it. Everything else dispatches at once, even mid-turn.
pub(super) fn is_turn_boundary_command(line: &str) -> bool {
    let name = line
        .strip_prefix('/')
        .unwrap_or(line)
        .split([' ', '\t'])
        .next()
        .unwrap_or("");
    matches!(name, "compact")
}

impl Chat {
    /// Open the theme picker on the current theme (the `/theme` command
    /// and the `/settings` selector's `ui.theme` row both land here).
    pub(super) fn open_theme_picker(&mut self) {
        self.world.overlays.set(ThemePicker {
            selected: self
                .theme_names
                .iter()
                .position(|name| *name == self.theme_name)
                .unwrap_or(0),
            original: self.theme_name.clone(),
            preview_side: None,
        });
    }
    /// Open the thinking picker on the current level (`/thinking` and
    /// the `/settings` selector's `thinking` row): the host's offered
    /// set for the current model, every level without one (gh #41).
    pub(super) fn open_thinking_picker(&mut self) {
        let current = self.thinking_level();
        let offered = self
            .world
            .options
            .hooks
            .thinking_offered
            .as_ref()
            .map(|offer| offer());
        // Gh #242: an explicitly empty offer means the model does
        // not reason - notice instead of an empty picker. No hook
        // (or nothing configured anywhere) keeps the historical all.
        let Some(offered) = offered else {
            return self.open_thinking_picker_with(thinking_offered_all(), current);
        };
        if offered.is_empty() {
            self.say(format!(
                "Current model ({}) does not support thinking",
                self.model_label()
            ));
            return;
        }
        self.open_thinking_picker_with(offered, current);
    }
    /// Open the **stepped thinking wizard** (gh #397): the model, then its
    /// thinking level.
    ///
    /// This is the issue's example of a group a flat list cannot express. The
    /// second step's options depend on the first, so the wizard computes them from
    /// the *pending* model - not the applied one - or cancelling would leave the
    /// session describing a model it is not on. Nothing is written until the last
    /// step is confirmed, so `Esc` at step two changes nothing at all.
    ///
    /// A model that cannot reason still gets a wizard of one step, because the
    /// wizard's job here is the thinking level; the notice names the limitation
    /// rather than refusing to open.
    pub(super) fn open_thinking_wizard(&mut self) {
        let current_level = self.thinking_level().unwrap_or_default();
        let offered = self
            .world
            .options
            .hooks
            .thinking_offered
            .as_ref()
            .map(|offer| offer())
            .unwrap_or_else(thinking_offered_all);
        // A model that does not reason still gets the wizard: step one (which
        // model) is a real choice whether or not the current one reasons, and
        // the level step then says why it offers nothing rather than the wizard
        // refusing to open. Refusing here made the row look dead on exactly the
        // configuration where a user would go looking for the model step - found
        // in the `e2e_settings_selector` sandbox, whose mock model declares no
        // levels.
        let model = self.model_label();
        let steps = vec![
            crate::chat_pickers::WizardStep {
                key: "provider.model".to_string(),
                label: "Model".to_string(),
                value: model.clone(),
                // The model step offers the models the session can switch to;
                // without a host list the current model is the only stop, which
                // still lets step two be reached and is honest about what is
                // known.
                values: self.wizard_models(),
            },
            crate::chat_pickers::WizardStep {
                key: "thinking".to_string(),
                label: "Thinking level".to_string(),
                value: current_level,
                values: offered,
            },
        ];
        self.world
            .overlays
            .set(crate::chat_pickers::SteppedWizard::new("thinking", steps));
    }
    /// The models the thinking wizard's first step offers: the host's list when
    /// there is one, else just the current model.
    fn wizard_models(&self) -> Vec<String> {
        let current = self.model_label();
        let mut models = vec![current.clone()];
        // The live list when the host has one, the startup snapshot otherwise -
        // the same two sources `/model` reads, so the wizard cannot offer a
        // different set from the picker beside it.
        let live = self.world.options.hooks.models.as_ref().map(|list| list());
        // Gh #396: a `ModelRow` is a struct now (`id`, `label`, `provider`), so the
        // id is a field rather than the tuple's first slot.
        for entry in live.unwrap_or_else(|| self.world.options.models.clone()) {
            if !models.contains(&entry.id) {
                models.push(entry.id);
            }
        }
        models
    }

    fn open_thinking_picker_with(&mut self, offered: Vec<String>, current: Option<String>) {
        let selected = match current.as_deref() {
            None => 0,
            Some(level) => offered
                .iter()
                .position(|name| name == level)
                .map_or(0, |index| index + 1),
        };
        self.world
            .overlays
            .set(ThinkingPicker { selected, offered });
    }
    /// Toggle plan mode (gh #409 §4.1): the `/plan` command and the
    /// `Ctrl+Alt+P` key both land here.
    ///
    /// The write lands **before** the in-memory mode, so a failed append
    /// leaves the badge honest for this run and says why. A turn already
    /// running is refused: the mode is snapshotted into the turn's config at
    /// start, and a badge that changed under a running turn would describe a
    /// guard that turn is not using.
    ///
    /// Slice 3 made the mode three phases, so the toggle's meaning is: off ->
    /// planning, and **anything else -> off**. Pressing it while a plan is
    /// executing stops the tracker and clears the plan, which is the one way
    /// out that does not need the dialog.
    pub(crate) fn toggle_plan_mode(&mut self) -> Action {
        if self.turn_running || self.tabs.iter().any(|tab| tab.running) {
            self.say(
                "a turn is running; finish or cancel it before changing plan mode".to_string(),
            );
            return Action::Continue;
        }
        let phase = self.world.options.hooks.plan_mode.phase();
        let next = phase == lca_protocol::plan::PlanPhase::Off;
        let change = lca_protocol::plan::PlanModeChange::Toggle(next);
        if let Some(persist) = self.world.options.hooks.persist_plan_mode.clone()
            && let Err(reason) = persist(change)
        {
            self.say(format!(
                "plan mode not changed: the session could not record it ({reason})"
            ));
            return Action::Continue;
        }
        self.world.options.hooks.plan_mode.set_enabled(next);
        // A toggle closes an open execute-choice: with the mode off there is
        // nothing to choose, and a dialog that outlived the mode would be a
        // question about a plan the session no longer tracks.
        self.world
            .overlays
            .clear::<crate::chat_plan_choice::PlanChoicePicker>();
        self.say(if next {
            "plan mode on: read-only exploration. Write tools are withheld; \
             /plan (or Ctrl+Alt+P) leaves it."
                .to_string()
        } else if phase == lca_protocol::plan::PlanPhase::Executing {
            "plan tracking off: the plan is cleared; full access remains.".to_string()
        } else {
            "plan mode off: full access restored.".to_string()
        });
        Action::Continue
    }
    /// Record what an export needs from this interface (gh #404 slice 1): the
    /// tool cards the reader has open and the live theme's colour variables.
    ///
    /// Called when `/export` is dispatched, because the two facts are the
    /// interface's alone (the session log deliberately keeps no view state), and
    /// the host writes the page. The expansion asked of the transcript is the
    /// **effective** one - a card's own override over the global Ctrl+O - so a
    /// card the reader opened exports open even after a global collapse.
    fn refresh_export_view(&self) {
        let view = crate::state::ExportView {
            expanded: self.transcript.expanded_call_ids(),
            theme_vars: crate::theme::css_vars(&self.theme),
            cards: self.transcript.override_cards_for_export(),
        };
        if let Ok(mut cell) = self.world.options.export_view.lock() {
            *cell = view;
        }
    }

    /// Re-ask the tool-card renderer after a `/reload` (gh #407 §4.4). The
    /// renderer closure reads the live registry cell, so installing the same
    /// view is enough; dropping the transcript cache is what makes the next
    /// frame actually call through it.
    pub(crate) fn invalidate_tool_card_cache(&mut self) {
        let renderer = self.world.options.tool_cards.clone();
        self.transcript.set_tool_card_renderer(renderer);
    }

    /// Re-read the live slash-command table and rebuild the editor's
    /// autocomplete chain (gh #664): a newly installed command dispatches and
    /// completes without a restart.
    pub(crate) fn refresh_live_commands(&mut self) {
        let Some(hook) = self.world.options.hooks.live_commands.clone() else {
            return;
        };
        let table = hook();
        self.world.options.slash_commands = table.slash_commands;
        self.world.options.dialog_commands = table.dialog_commands;
        self.world.options.command_completions = table.command_completions;
        self.editor
            .set_autocomplete(Arc::new(crate::autocomplete_provider::provider_for(
                &self.world.options,
            )));
    }

    /// Refresh every interface-side view of the extension registry after a
    /// live change (gh #664): model cache, tool-card renderer and command table.
    pub(crate) fn refresh_registry_views(&mut self) {
        self.invalidate_tool_card_cache();
        self.invalidate_models();
        self.refresh_live_commands();
    }

    /// The host's `/mcp` verb seam (gh #418): read here so the router body
    /// stays one closure while structural guards still see the hook lookup.
    fn mcp_action_hook(&self) -> Option<crate::state::McpAction> {
        self.world.options.hooks.mcp_action.clone()
    }

    /// Dispatch a slash command line.
    pub(crate) fn dispatch_command(&mut self, line: &str) -> Action {
        // Gh #635 + #661: a command acts on the visible conversation while its
        // own host calls run, and a background turn keeps its owner binding.
        self.with_live_session(|chat| {
            let command_line = line.strip_prefix('/').unwrap_or(line);
            let mut parts = command_line.splitn(2, ' ');
            let name = parts.next().unwrap_or("").to_string();
            let argument = parts.next().unwrap_or("").to_string();
            // Gh #404 slice 1: `/export` is answered by the host, and what the page
            // must carry (open cards, live colours) only this side knows. Snapshot
            // it here, at the one moment the reader asked, rather than keeping a
            // cell in sync on every toggle.
            if name == "export" {
                chat.refresh_export_view();
            }
            // gh #43: pi's `/skill:name` colon form routes like the space
            // form (`/skill name`), so both reach the host's `skill` command.
            // Only the `skill` head splits: other commands keep their colons.
            let (name, argument) = match name.split_once(':') {
                Some(("skill", rest)) => {
                    let argument = if argument.is_empty() {
                        rest.to_string()
                    } else {
                        format!("{rest} {argument}")
                    };
                    ("skill".to_string(), argument)
                }
                _ => (name, argument),
            };
            match name.as_str() {
                // gh #53: the MCP manager - verbs, no picker. The status
                // block lists the verbs; each answer lands as a notice.
                // Shell management waits for #171 (0.7); files stay
                // hand-editable, and `/reload` re-reads them.
                // Gh #418 Phase G: bare `/mcp` (and `/mcp list`) opens the manager
                // modal; every other verb keeps its direct route. The modal is an
                // addition, not a replacement - `/mcp login echo` and friends are
                // the scriptable form and must keep answering with a notice, which
                // is what `mcp_verbs_route_through_the_hooks` still pins.
                //
                // No match guard on the arm: the `/help` guard reads arms textually,
                // and a guard's own string literal would be read as a command name.
                // `/mcp list` is handled inside the verb arm below.
                "mcp" if argument.trim().is_empty() => {
                    return chat.open_mcp_manager();
                }
                "mcp" => {
                    // `/mcp list` is the same screen as bare `/mcp`: a user who
                    // reached for a verb name gets the manager rather than an
                    // "unknown verb" refusal, and the direct verbs keep their route.
                    if argument.trim() == "list" {
                        return chat.open_mcp_manager();
                    }
                    let Some(act) = chat.mcp_action_hook() else {
                        chat.say("no MCP servers configured (see the authoring guide)".to_string());
                        return Action::Continue;
                    };
                    let mut words = argument.splitn(2, ' ');
                    let verb = words.next().unwrap_or("").to_string();
                    let target = words.next().unwrap_or("").trim().to_string();
                    chat.say(act(&verb, &target));
                    return Action::Continue;
                }
                "help" => {
                    // Gh #58: template commands list with their descriptions.
                    let mut commands = chat.world.options.slash_commands.clone();
                    if let Some(templates) = chat.world.options.hooks.prompt_templates.as_ref() {
                        for template in templates() {
                            commands.push(format!("/{}", template.name));
                        }
                    }
                    chat.push_output(help_notice(&commands));
                    return Action::Continue;
                }
                // Gh #411: `/bug` asks what happened and what was expected, offers
                // the transcript or a model summary, stages a **scrubbed copy**, and
                // shows the inspection screen before writing. Escape at any step
                // aborts cleanly and leaves nothing on disk. A host with `stage_bug`
                // owns staging and the zip; this side owns the questions, the choice
                // and the confirm/cancel keys. A host without it falls through to the
                // registry below, which keeps the one-shot `lca bug` spelling.
                "bug" if chat.world.options.hooks.stage_bug.is_some() => {
                    chat.world.overlays.set(crate::state::BugReview::describe());
                    return Action::Continue;
                }
                // Gh #412: `/persona` is the bundle, not a new interaction. With no
                // argument it lists what each persona carries; with a name it validates
                // the **whole** bundle against this session and applies only if every
                // field is reachable. A half-applied persona is worse than a refusal,
                // because the user believes they are in a persona they are not in.
                "persona" => {
                    chat.dispatch_persona(&argument);
                    return Action::Continue;
                }
                "hotkeys" => {
                    chat.push_output(crate::chat_notices::hotkeys_notice(&chat.keybindings));
                    return Action::Continue;
                }
                // Gh #374: copy the last (or last N) assistant turn(s), emitting
                // both the native clipboard write and OSC 52. The loop owns the
                // terminal and the host hooks, so this returns the text for it.
                "copy" => {
                    let arg = argument.trim();
                    let count = if arg.is_empty() {
                        1usize
                    } else {
                        match arg.parse::<usize>() {
                            Ok(n) if n >= 1 => n,
                            _ => {
                                chat.say(
                                    "usage: /copy [N] - N is a positive turn count".to_string(),
                                );
                                return Action::Continue;
                            }
                        }
                    };
                    let turns = chat.transcript.last_assistant_texts(count);
                    if turns.is_empty() {
                        chat.say("No agent messages to copy yet.".to_string());
                        return Action::Continue;
                    }
                    let text = turns
                        .into_iter()
                        .map(lca_tui::engine::text::strip_terminal_sequences)
                        .collect::<Vec<_>>()
                        .join("\n\n");
                    return Action::CopyText(text);
                }
                "fullscreen" => {
                    chat.screen_mode = !chat.screen_mode;
                    if let Some(persist) = &chat.world.options.hooks.persist_screen_mode
                        && let Err(reason) = persist(chat.screen_mode)
                    {
                        // Gh #397 §4.3: the mode is in force for this session, and the
                        // reader is told the file did not take it.
                        chat.say(format!(
                            "could not save the screen mode ({reason}) - it lasts for this session"
                        ));
                    }
                    chat.say(format!(
                        "screen mode: {}",
                        if chat.screen_mode {
                            "app-owned screen (fullscreen)"
                        } else {
                            "terminal scrollback"
                        }
                    ));
                    return Action::Continue;
                }
                // Gh #409 §4.1: the same toggle the key runs, so `/plan` works in
                // a host with no key binding and every script/notice agrees.
                "plan" => {
                    return chat.toggle_plan_mode();
                }
                "theme" => {
                    chat.open_theme_picker();
                    return Action::Continue;
                }
                "thinking" => {
                    chat.open_thinking_picker();
                    return Action::Continue;
                }
                "trust" => {
                    chat.world.overlays.set(TrustPicker { selected: 0 });
                    return Action::Continue;
                }
                // gh #30 (EFG-030): the interactive selector, pi's shape on
                // our picker chrome. The guard keeps the host's read-only
                // dump reachable for a host that ships no rows (FR-CFG-2's
                // command half).
                "settings" if chat.world.options.hooks.settings_rows.is_some() => {
                    let rows = chat.settings_rows();
                    chat.world.overlays.set(SettingsPicker {
                        prior_selection: None,
                        rows,
                        selected: crate::chat_pickers::RawIdx(0),
                        editing: None,
                        query: String::new(),
                        remembered: std::collections::BTreeMap::new(),
                    });
                    return Action::Continue;
                }
                // gh #233: the catalog enumerates lazily here only (every
                // other command dispatches without touching providers), and
                // the snapshot behind it invalidates on login, switch,
                // grant, reload, and scope events. An empty list falls
                // through to the extension `model` command below, which
                // runs endpoint consent (gh #31) instead of reporting
                // nothing - short-circuiting here would amputate that.
                "model" if argument.trim().is_empty() => {
                    // gh #232: instant open, never a blocking enumerate -
                    // the snapshot answers or a loader shows while the
                    // background thread runs. An empty discovery closes the
                    // loader and falls through to consent below.
                    chat.open_model_picker();
                    if chat.world.overlays.has::<ModelPicker>() {
                        return Action::Continue;
                    }
                }
                "tree" => {
                    chat.open_tree_picker();
                    return Action::Continue;
                }
                // #227: the Extension Hub opens like the model picker -
                // host rows through hooks, never a blocking fetch here.
                "extensions" | "marketplace" => {
                    chat.dispatch_extensions();
                    return Action::Continue;
                }
                // gh #3: the extension manager (enable/disable plus the
                // compaction-strategy picker) - the Hub discovers.
                "ext" => {
                    chat.dispatch_ext();
                    return Action::Continue;
                }
                // Gh #397 slice 3: the `/config` resource manager.
                "config" => {
                    chat.dispatch_config();
                    return Action::Continue;
                }
                "resume" => {
                    chat.open_resume_picker();
                    return Action::Continue;
                }
                "grants" => {
                    let Some(list) = chat.world.options.hooks.grants.as_ref() else {
                        chat.say("grants are not available in this host".to_string());
                        return Action::Continue;
                    };
                    let entries = list();
                    if entries.is_empty() {
                        chat.say(crate::empty_states::empty_state(
                            crate::empty_states::EmptySurface::GrantsEmpty,
                        ));
                    } else {
                        chat.world.overlays.set(crate::chat_pickers::GrantPicker {
                            entries,
                            selected: 0,
                        });
                    }
                    return Action::Continue;
                }
                // Gh #130: re-run discovery without restarting. Refused
                // mid-turn like a session switch: a reload must not land
                // between a turn's declare and its dispatch.
                "reload" => {
                    if chat.turn_running {
                        chat.say(
                            "a turn is running; finish or cancel it before reloading".to_string(),
                        );
                        return Action::Continue;
                    }
                    let Some(reload) = chat.world.options.hooks.reload.clone() else {
                        chat.say("reloading is not available in this host".to_string());
                        return Action::Continue;
                    };
                    let report = reload();
                    // Gh #407 §4.7: `/reload` replaces the registry, so every lease
                    // an old extension instance held is revoked with it - a poll or
                    // watcher from the replaced handle must not keep painting, and a
                    // delivery it stamped is dropped by the same bump.
                    chat.world.options.ui_host.begin_session();
                    // Gh #407 §4.4: a `/reload` replaces the handles behind the
                    // tool-card renderer, so the cached cards must re-ask the new
                    // registry (and a removed renderer must fall back to generic).
                    chat.invalidate_tool_card_cache();
                    // gh #233: a rebuilt registry offers a new catalog.
                    chat.invalidate_models();
                    // Gh #664: a rebuilt registry may add/remove commands.
                    chat.refresh_live_commands();
                    // Interface-owned state refreshes here; the host did
                    // the files, the registry, and the agent config.
                    chat.world.options.themes = report.themes;
                    // Gh #387 gap 5: re-apply the **active** theme, not just refresh
                    // the picker's list. The host hook re-reads the theme directory
                    // and reports the names it found; the palette on screen is
                    // interface state, so an edited `<name>.toml` only took effect on
                    // restart while this notice claimed "themes" had been reloaded.
                    // Found by this batch's live verification: set one parent role,
                    // edit it, `/reload`, and nothing on screen changed.
                    let setting = chat.theme_setting().to_string();
                    if !setting.is_empty() && !chat.theme_follows_detection() {
                        chat.set_theme(&setting);
                    }
                    // Gh #410: a rebind has to reach the labels, not just the key
                    // handler. `set_keybindings` keeps the transcript's hint manager
                    // in step; assigning the field alone left every rendered hint on
                    // the manager it was built with, so `/reload` changed which keys
                    // *worked* while the hints kept naming the old ones. Found by
                    // driving a real pane: the tool card still said `ctrl+o` after
                    // reloading a `ctrl+e` binding.
                    chat.set_keybindings(Arc::new(KeybindingsManager::with_user_bindings(
                        report.key_bindings,
                    )));
                    chat.world.options.keybinding_error = report.keybinding_error;
                    chat.say(report.notice);
                    return Action::Continue;
                }
                // Gh #203: bare `/fork` opens the user-message picker;
                // `/fork <n>` forks directly. Both switch in-process with
                // the message text restored into the editor.
                "fork" => {
                    if argument.trim().is_empty() {
                        chat.open_fork_picker();
                    } else {
                        match argument.trim().parse::<usize>() {
                            Ok(index) => chat.fork_and_switch(index),
                            Err(_) => chat.say("usage: /fork <message-index>".to_string()),
                        }
                    }
                    return Action::Continue;
                }
                // Gh #205: duplicate the tip and switch in one step (no
                // picker). The hook duplicates; the switch path replays.
                "clone" => {
                    if !chat.can_switch_tab(chat.active_tab) {
                        chat.say(
                            "this tab's turn is still running; Ctrl+C cancels it before cloning"
                                .to_string(),
                        );
                        return Action::Continue;
                    }
                    let Some(clone) = chat.world.options.hooks.clone_session.clone() else {
                        chat.say("cloning is not available in this host".to_string());
                        return Action::Continue;
                    };
                    let name = argument.trim();
                    let name = (!name.is_empty()).then(|| name.to_string());
                    match clone(name) {
                        Ok((id, title)) => {
                            chat.switch_or_announce(&id);
                            // Gh #678: always announce the created clone even
                            // if the switch cannot land - never a silent orphan.
                            // Gh #680: in a volatile run the clone is run-only.
                            let note = chat.volatile_session_note();
                            chat.say(format!("cloned session as '{title}' ({id}){note}"));
                        }
                        Err(err) => chat.say(err),
                    }
                    return Action::Continue;
                }
                // Gh #37: bookmark the nth user message (`/label <n>
                // <name>), defaulting to the latest (`/label <name>`).
                "label" => {
                    let Some(set_label) = chat.world.options.hooks.set_label.clone() else {
                        chat.say("labeling is not available in this host".to_string());
                        return Action::Continue;
                    };
                    let users = chat
                        .transcript
                        .entries()
                        .iter()
                        .filter(|entry| matches!(entry, crate::transcript::Entry::User(_)))
                        .count();
                    // An explicit index plus a name, or just a name for the
                    // latest message: the host counts the same nth user
                    // record as `/fork` (FR-SESS-10).
                    let (index, name) = match argument.trim().split_once(char::is_whitespace) {
                        Some((head, tail)) => match head.parse::<usize>() {
                            Ok(index) => (index, tail.trim().to_string()),
                            Err(_) => (users.saturating_sub(1), argument.trim().to_string()),
                        },
                        None => (users.saturating_sub(1), argument.trim().to_string()),
                    };
                    if users == 0 || name.is_empty() {
                        chat.say("usage: /label [message-index] <name>".to_string());
                        return Action::Continue;
                    }
                    match set_label(index, &name) {
                        Ok(target) => {
                            chat.say(format!("bookmarked '{name}' at {target}"));
                        }
                        Err(err) => chat.say(err),
                    }
                    return Action::Continue;
                }
                // Gh #37: list every live bookmark, oldest name first.
                "labels" => {
                    let Some(list_labels) = chat.world.options.hooks.list_labels.clone() else {
                        chat.say("labeling is not available in this host".to_string());
                        return Action::Continue;
                    };
                    let marks = list_labels();
                    if marks.is_empty() {
                        chat.say(
                            "no bookmarks yet; /label <name> marks the latest message".to_string(),
                        );
                    } else {
                        chat.push_output(
                            marks
                                .iter()
                                .map(|(name, target)| format!("{name} -> {target}"))
                                .collect::<Vec<_>>()
                                .join("\n"),
                        );
                    }
                    return Action::Continue;
                }
                // Gh #37: branch at a bookmark and switch (ADR-0046:
                // navigation is fork-plus-switch until the tree phase).
                "jump" => {
                    if !chat.can_switch_tab(chat.active_tab) {
                        chat.say(
                            "this tab's turn is still running; Ctrl+C cancels it before jumping"
                                .to_string(),
                        );
                        return Action::Continue;
                    }
                    let (Some(list_labels), Some(fork_record)) = (
                        chat.world.options.hooks.list_labels.clone(),
                        chat.world.options.hooks.fork_record.clone(),
                    ) else {
                        chat.say("labeling is not available in this host".to_string());
                        return Action::Continue;
                    };
                    let name = argument.trim();
                    // First match on the name-sorted listing: deterministic.
                    // True latest-wins lives in `store.resolve_label`; two
                    // live targets sharing a name is pathological.
                    let target = list_labels()
                        .into_iter()
                        .find_map(|(mark, target)| (mark == name).then_some(target));
                    let Some(target) = target else {
                        chat.say(format!("no bookmark named '{name}'"));
                        return Action::Continue;
                    };
                    let report = fork_record(&target);
                    match &report.id {
                        Some(id) => {
                            chat.switch_or_announce(id);
                            // Gh #678: the branch artifact is always reported.
                            // Gh #680: in a volatile run it is run-only.
                            let note = chat.volatile_session_note();
                            chat.say(format!("branched at '{name}' (session: {id}){note}"));
                        }
                        None => chat.say(report.notice),
                    }
                    return Action::Continue;
                }
                // Gh #37: rename the live session (the entry trails in the
                // log as `session-info`; `/resume` keeps showing the title).
                // Gh #75: pi's `/name` is the same verb under its own name.
                //
                // Gh #395 slice 4: the hook names the **session** now, not "the
                // host's current cell", because `/resume`'s `Ctrl+R` renames any row
                // through it. One rule for the name itself (`resume::session_name`)
                // so this verb and the inline input cannot disagree about empty,
                // trimmed, or too long.
                "rename" | "name" => {
                    let Some(rename) = chat.world.options.hooks.rename_session.clone() else {
                        chat.say("renaming is not available in this host".to_string());
                        return Action::Continue;
                    };
                    let name = match crate::resume::session_name(&argument) {
                        Ok(name) => name,
                        Err(line) => {
                            chat.say(line);
                            return Action::Continue;
                        }
                    };
                    let Some(id) = chat.visible_session_id() else {
                        chat.say("renaming is not available in this host".to_string());
                        return Action::Continue;
                    };
                    match rename(&id, &name) {
                        Ok(notice) => {
                            // Gh #671: the tab bar paints a cached title, so a
                            // slash rename refreshes it at once from the same
                            // listing `/resume` Ctrl+R reads.
                            chat.refresh_tab_title(&id);
                            chat.say(notice);
                        }
                        Err(err) => chat.say(err),
                    }
                    return Action::Continue;
                }
                // Gh #204: the quick-cycle checklist - toggles flip rows,
                // enter saves (persists `models.enabled` + live rotation),
                // escape discards.
                "scoped-models" => {
                    let Some(list) = chat.world.options.hooks.scoped_models.clone() else {
                        chat.say("scoped models are not available in this host".to_string());
                        return Action::Continue;
                    };
                    let rows = list();
                    if rows.is_empty() {
                        chat.say(crate::empty_states::empty_state(
                            crate::empty_states::EmptySurface::ScopedModelsEmpty,
                        ));
                    } else {
                        chat.world
                            .overlays
                            .set(crate::chat_pickers::ScopedModelsPicker::new(rows));
                    }
                    return Action::Continue;
                }
                // Gh #131: the embedded changelog's latest released section.
                "changelog" => {
                    let section = crate::chat_notices::latest_changelog_section();
                    if section.is_empty() {
                        chat.say("no released changes yet".to_string());
                    } else {
                        chat.push_output(section);
                    }
                    return Action::Continue;
                }
                "quit" | "exit" => return Action::Exit,
                _ => {}
            }

            // gh #25: only the bare `/login` belongs to the options seam. A
            // namespaced `<provider>.login` is that provider's identity `login`
            // export (FR-PROV-10), which the host's command dispatch below owns -
            // intercepting it here sent every provider through the preset picker,
            // including the ones that have no presets to show.
            if name == "login"
                && let Some(login) = chat.world.options.login.clone()
            {
                let next = login(argument.as_str());
                chat.apply_login_next(next);
                return Action::Continue;
            }

            let full = format!("/{name}");
            if chat
                .world
                .options
                .slash_commands
                .iter()
                .any(|command| command == &full)
            {
                return chat.dispatch_extension_command(&name, &argument);
            }
            // Gh #58: prompt templates fill the editor (reviewable, never
            // auto-submitted). Extensions keep precedence: their names
            // resolve through invoke_command above.
            if let Some(expanded) = chat.expand_template(&name, &argument) {
                chat.editor.insert_str(&expanded);
                return Action::Continue;
            }
            chat.say(crate::state::sanitize_text(&format!(
                "unknown command /{name}"
            )));
            Action::Continue
        })
    }
    /// Pi's double-escape window in milliseconds.
    pub(crate) const DOUBLE_ESCAPE_MS: u64 = 500;

    /// Act on a lone Escape with an empty editor (gh #132): the second
    /// one inside the window opens the tree or the fork picker per the
    /// host's action (`tree` when the host says nothing, pi's default);
    /// `none` never acts. Either way the window re-arms.
    pub(crate) fn double_escape(&mut self) -> Action {
        let armed = self
            .last_escape
            .is_some_and(|at| at.elapsed().as_millis() < Self::DOUBLE_ESCAPE_MS as u128);
        self.last_escape = Some(std::time::Instant::now());
        if !armed {
            return Action::Continue;
        }
        self.last_escape = None;
        let action = self
            .world
            .options
            .hooks
            .double_escape_action
            .as_ref()
            .map(|get| get())
            .unwrap_or_else(|| "tree".to_string());
        match action.as_str() {
            "fork" => self.open_fork_picker(),
            "none" => {}
            _ => self.open_tree_picker(),
        }
        Action::Continue
    }

    /// Poll a background `/compact` (the command summarizes on its own
    /// thread, so the interface never freezes for it - the failure this
    /// replaced typed a character and only saw it appear 3.5 s later).
    /// `Running` raises the working state and says so; `Done` posts the
    /// summary or the refusal and rests it (chrome.md's compaction
    /// indicator, in LCA's generic working state).
    ///
    /// Returns `true` when something on screen changed.
    pub fn poll_compact(&mut self) -> bool {
        let Some(poll) = self.world.options.hooks.poll_compact.clone() else {
            return false;
        };
        match poll() {
            crate::state::CompactState::Idle => {
                if !self.compacting {
                    return false;
                }
                let owner = self.compacting_owner();
                self.compacting = false;
                self.compacting_tab = None;
                self.compaction_settled = Some(true);
                // Gh #401: a compaction that ended without a `Done` handoff (a
                // host that only raises/lowers the state) still owes the queue
                // its flush - on the tab that owns it (gh #635).
                self.with_tab_state(owner, |chat| {
                    chat.separator.idle();
                    chat.flush_compaction_queue();
                });
                true
            }
            crate::state::CompactState::Running(reason) => {
                if self.compacting {
                    return false;
                }
                self.compacting = true;
                // Gh #635: the tab that asked for it owns the result. Recorded
                // once, when the run starts, because the reader may move before
                // it finishes.
                self.compacting_tab = Some(self.live_tab);
                // Gh #388 gap 2: a compaction is a first-class separator state,
                // not "working with a notice elsewhere". The reason rides
                // through from the host so a threshold cut the user did not ask
                // for says so.
                self.separator.compacting(reason);
                true
            }
            crate::state::CompactState::Done(outcome) => {
                let owner = self.compacting_owner();
                self.compacting = false;
                self.compacting_tab = None;
                // Gh #369: the resting badge follows the compaction outcome.
                self.compaction_settled =
                    Some(matches!(outcome, crate::state::CompactOutcome::Summary(_)));
                // Gh #635: the summary card, the refusal, and the queue flush
                // all land on the tab that started the compaction. Session 0's
                // summary used to be painted into Tab 1's transcript.
                self.with_tab_state(owner, |chat| {
                    chat.separator.idle();
                    chat.paint_compaction_outcome(outcome);
                });
                true
            }
        }
    }

    /// Take the last settled compaction's success (gh #369).
    pub(crate) fn take_compaction_settled(&mut self) -> Option<bool> {
        self.compaction_settled.take()
    }

    /// The tab that owns the running compaction (gh #635).
    fn compacting_owner(&self) -> usize {
        self.compacting_tab
            .filter(|tab| *tab < self.tabs.len())
            .unwrap_or(self.active_tab)
    }

    /// Paint one compaction outcome into the **live** transcript (gh #635).
    fn paint_compaction_outcome(&mut self, outcome: crate::state::CompactOutcome) {
        match outcome {
            // Gh #393: the summary is a meta event, so it is painted as the
            // folded card every other meta event gets - the manual path used to
            // dump it into the dock, which is the wall this issue was filed
            // about, one channel over. pi paints the same card here.
            crate::state::CompactOutcome::Summary(summary) => {
                self.transcript
                    .push_meta_card(MetaCard::compaction(&Compacted::manual(&summary)));
            }
            // A failure is a refusal to act, not history: the dock says it once,
            // where the reader is looking.
            crate::state::CompactOutcome::Failed(notice) => self.say(notice),
        }
        // Gh #401 (pi's `flushCompactionQueue`): what the user typed while it
        // ran now goes where it belongs.
        self.flush_compaction_queue();
    }

    /// Route an informational multi-line output to the transcript (gh
    /// #234): the dock is a 1-2 line anchor, never a document viewer -
    /// unbounded outputs (`/help`, `/hotkeys`, `/changelog`, a bookmark
    /// list) scroll as transcript entries pi's way, while short
    /// confirmations and errors stay dock notices.
    pub(crate) fn push_output(&mut self, text: String) {
        self.transcript.push_notice(text);
    }
}

/// Decode the printable text a key inserts, if any.
pub(crate) fn printable(data: &str) -> Option<String> {
    if let Some(text) = keys::decode_printable_key(data) {
        return Some(text);
    }
    match keys::parse_key(data) {
        Some(key) if key.chars().count() == 1 => Some(key),
        Some(key) if key == "space" => Some(" ".to_string()),
        _ => None,
    }
}

/// The flattened text of a bracketed paste, if `data` is one (R1). Every
/// single-line surface — the masked secret field, the base-URL and
/// model-id fields, the picker search boxes, the transcript search —
/// routes through this, so a paste behaves the same everywhere and a
/// multi-line paste is flattened rather than dropped.
pub(crate) fn paste_text(data: &str) -> Option<String> {
    lca_tui::widgets::paste::bracketed_paste_content(data).map(lca_tui::widgets::paste::flatten)
}

pub(crate) use crate::autocomplete_provider::provider_for;

/// The product changelog, baked in at build time (gh #131): `/changelog`
/// reads it without reaching the network or the filesystem.
pub(crate) const CHANGELOG_TEXT: &str = include_str!("../../../CHANGELOG.md");

/// The latest released section: the first `## [` block that is not
/// `[Unreleased]`, through the next `## [` or the end.
/// The `/help` text: the commands the interface offers, then the keys.
fn help_notice(commands: &[String]) -> String {
    let mut sorted: Vec<&String> = commands.iter().collect();
    sorted.sort();
    sorted.dedup();
    let mut out = String::from("commands:\n");
    for command in sorted {
        out.push_str("  ");
        out.push_str(command);
        let help = command_help(command);
        if !help.is_empty() {
            out.push_str(" - ");
            out.push_str(help);
        }
        out.push('\n');
    }
    out.push_str("Enter sends, Shift+Enter adds a line, Tab completes, Ctrl+C cancels");
    out
}

impl Chat {
    /// The `/settings` rows (gh #30): the host's hook - key, value,
    /// winning source, cycle values - with the three session-owned
    /// values mirrored from where they actually live (the theme, the
    /// thinking level, the transcript's thinking visibility), the same
    /// live-over-file rule `settings_text` had.
    pub(super) fn settings_rows(&self) -> Vec<crate::state::SettingRow> {
        let rows = self
            .world
            .options
            .hooks
            .settings_rows
            .as_ref()
            .map(|rows| rows())
            .unwrap_or_default();
        rows.into_iter()
            .map(|mut row| {
                match row.key.as_str() {
                    "ui.theme" => row.value = self.theme_name.clone(),
                    "thinking" => {
                        row.value = self
                            .thinking_level()
                            .unwrap_or_else(|| "provider default".to_string());
                    }
                    "ui.thinking" => {
                        row.value = match self.transcript.thinking_visibility() {
                            crate::transcript::ThinkingVisibility::Snippet => "snippet",
                            crate::transcript::ThinkingVisibility::Full => "full",
                            crate::transcript::ThinkingVisibility::Hidden => "hidden",
                        }
                        .to_string();
                    }
                    _ => {}
                }
                row
            })
            .collect()
    }

    /// Re-read the `/settings` rows (gh #30): a sub-picker's write
    /// (theme, thinking) lands outside the cycle path, so the selector
    /// restored underneath would otherwise show the value it had before
    /// it stepped aside. Value and source both come from the fresh read.
    pub(super) fn refresh_settings_rows(&mut self) {
        let rows = self.settings_rows();
        if let Some(picker) = self.world.overlays.get_mut::<SettingsPicker>() {
            picker.rows = rows;
            picker.clamp_selection();
        }
    }

    /// One `/settings` edit, **as the effect it has on the session** (gh #30,
    /// gh #397 §4.3): what the reader is told, whether the running session already
    /// uses the value, and which file the write belongs in.
    ///
    /// This function writes nothing. The write is queued and flushed after the
    /// frame that shows the choice (`Chat::flush_pending_settings`), because a
    /// display that waits for the disk is a display that lags its own keypress -
    /// and, with the file unwritable, freezes. The honest split is therefore:
    /// **here** the session changes and says so, **there** the file does or the
    /// reader is told it did not.
    ///
    /// `live` is the distinction a failed write needs: `ui.theme`, `thinking`,
    /// `permissions.mode` and `ui.fullscreen` are already in force when the write
    /// fails, while `ui.color`/`shell.tool` resolve at startup and a display
    /// tunable re-reads on the tick *after* the write - for those, a failure means
    /// nothing happened at all.
    pub(super) fn apply_setting_change(
        &mut self,
        key: &str,
        value: Option<&str>,
    ) -> crate::chat_setting_write::SettingChange {
        use crate::chat_setting_write::{SettingChange, SettingTarget};
        // `None` is the `default` stop: the key is removed, so the built-in
        // default wins and no runtime cell needs touching (the session keeps the
        // value it had until the next load, which is the pre-existing contract
        // for an unset live key).
        let Some(value) = value else {
            return SettingChange {
                notice: format!("{key} = default (the key is removed)"),
                live: false,
                target: SettingTarget::Config,
            };
        };
        let notice = match key {
            "ui.thinking" => {
                if let Some(visibility) = crate::transcript::ThinkingVisibility::parse(value) {
                    self.transcript.set_thinking_visibility(visibility);
                }
                format!("ui.thinking = {value}")
            }
            "thinking" => {
                *self
                    .world
                    .options
                    .thinking
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(value.to_string());
                format!("thinking: {value}")
            }
            "ui.theme" => {
                // The theme picker previews live and commits here, so the session
                // is already wearing it; applying it again is what makes a
                // chained or command-driven write show the same value.
                self.set_theme(value);
                format!("ui.theme = {value}")
            }
            "ui.fullscreen" => {
                let on = value.parse::<bool>().unwrap_or(false);
                self.screen_mode = on;
                // The runtime choice's own file (FR-UI-21): `ui.json`, written by
                // the same seam `/fullscreen` uses.
                return SettingChange {
                    notice: format!(
                        "fullscreen {} (stored in ui.json)",
                        if on { "on" } else { "off" }
                    ),
                    live: true,
                    target: SettingTarget::ScreenMode,
                };
            }
            "permissions.mode" => {
                // ADR-0042: the mode is grant-store state as much as config
                // state - the host's persist hook applies it to the store, the
                // footer marker follows here.
                let yolo = value == "yolo";
                self.world.options.yolo = yolo;
                self.footer.yolo = yolo;
                if yolo {
                    "permissions.mode = yolo - every prompt is auto-approved and \
                     recorded, explicit deny rules still deny"
                        .to_string()
                } else {
                    "permissions.mode = ask - prompts are asked again".to_string()
                }
            }
            "ui.color" | "shell.tool" => {
                return SettingChange {
                    notice: format!("{key} = {value} (applies to the next session)"),
                    live: false,
                    target: SettingTarget::Config,
                };
            }
            other => format!("{other} = {value}"),
        };
        // A display tunable takes effect when the write lands and the host
        // reloads its config cell; if the write fails, nothing changed. These
        // four keys have already applied to the running session above.
        let live = matches!(
            key,
            "ui.thinking" | "thinking" | "ui.theme" | "permissions.mode"
        );
        SettingChange {
            notice,
            live,
            target: SettingTarget::Config,
        }
    }
}

/// Display tunables (gh #82), split from `chat.rs` (the 1,200-line ceiling).
impl Chat {
    /// The live display tunables (gh #82): the host's hook, or the
    /// product defaults when it says nothing.
    pub(crate) fn display_tuning(&self) -> crate::state::DisplayTuning {
        self.world
            .options
            .hooks
            .display_tuning
            .as_ref()
            .map(|tuning| tuning())
            .unwrap_or_default()
    }

    /// Sync the tunables into the editor and transcript (gh #82): the
    /// tick calls this every frame, so a `/settings` cycle applies
    /// without a restart.
    pub(super) fn sync_display_tuning(&mut self) {
        let tuning = self.display_tuning();
        self.editor.max_visible = tuning.autocomplete_max_visible.clamp(3, 20) as usize;
        self.editor.padding_x = tuning.editor_padding_x.min(3) as usize;
        self.separator
            .set_frames(crate::separator::parse_spinner_frames(
                &tuning.spinner_frames,
            ));
        let interrupt_key = self.keybindings.display_keys("app.interrupt");
        self.separator.set_interrupt_key(&interrupt_key);
        // Gh #371 bug 4: the caret's *form* is a tuning now, so a `/settings`
        // cycle applies without a restart. This is also the one place the
        // painted-caret decision is made, which fixes a pre-existing gap: a
        // theme switched at runtime (`/theme plain`) used to keep painting,
        // because `set_paint_caret` ran only in `Chat::new`.
        self.editor.set_paint_caret(self.paints_caret());
        self.transcript.apply_display(&tuning);
    }
}

/// Poll a background `/mcp login` (gh #53): a finished sign-in posts
/// its notice once, like the login poll. Split from `run.rs` (the
/// 1,200-line ceiling); the loop calls it every frame.
pub(crate) fn poll_mcp(chat: &mut Chat) -> bool {
    let Some(poll) = chat.world.options.hooks.poll_mcp.clone() else {
        return false;
    };
    match poll() {
        Some(notice) => {
            chat.say(notice);
            true
        }
        None => false,
    }
}
