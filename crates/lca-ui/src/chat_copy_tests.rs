//! Empty-state and collection-summary copy (gh #397 slice 4): every list's
//! empty branch names the next action, and a collection value renders as
//! `none` or `N configured`. Table-driven over [`EmptySurface::ALL`], which is
//! generated from the one catalogue declaration.

use std::sync::Arc;

use lca_tui::engine::keybindings::KeybindingsManager;

use super::{chat, strip};
use crate::empty_states::{EmptySurface, collection_summary, empty_state};
use crate::state::Action;

fn setting_row(key: &str) -> crate::state::SettingRow {
    crate::state::SettingRow {
        section: "Test".to_string(),
        key: key.to_string(),
        label: key.to_string(),
        description: "description".to_string(),
        value: "auto".to_string(),
        source: "default".to_string(),
        masked: false,
        values: vec!["auto".to_string(), "never".to_string()],
        project: None,
    }
}

fn hub_row(name: &str) -> crate::chat_pickers::HubRow {
    crate::chat_pickers::HubRow {
        name: name.to_string(),
        version: "1.0.0".to_string(),
        capabilities: Vec::new(),
        description: "A demo row".to_string(),
        oci_ref: String::new(),
        source_name: "Test".to_string(),
        source_url: String::new(),
        official: true,
        installed: false,
    }
}

fn resume_entry(id: &str, title: &str) -> crate::resume::SessionEntry {
    crate::resume::SessionEntry {
        id: id.to_string(),
        title: title.to_string(),
        messages: 1,
        age: "now".to_string(),
        labels: Vec::new(),
        modified_ms: 0,
        parent: None,
        project: None,
    }
}

/// A chat on the plain theme, ready for an overlay render.
fn paint_chat() -> crate::Chat {
    let mut chat = chat();
    chat.screen_mode = true;
    chat.world.size = (120, 32);
    chat
}

fn painted(chat: &mut crate::Chat) -> String {
    strip(&chat.viewport(120, 32, 0)).join("\n")
}

/// Render the production surface for one catalogue entry. Exhaustive so a new
/// `EmptySurface` variant fails to compile here until it has a render row.
fn rendered(surface: EmptySurface) -> String {
    let mut chat = paint_chat();
    match surface {
        EmptySurface::ModelNoModels => {
            chat.world
                .overlays
                .set(crate::chat_pickers::ModelPicker::new(Vec::new()));
            painted(&mut chat)
        }
        EmptySurface::ModelNoMatches => {
            let mut picker = crate::chat_pickers::ModelPicker::new(vec![crate::ModelRow::from((
                "alpha".to_string(),
                "alpha".to_string(),
            ))]);
            picker.query = "zzz".to_string();
            picker.refilter();
            chat.world.overlays.set(picker);
            painted(&mut chat)
        }
        EmptySurface::SettingsNoMatches => {
            let mut picker = crate::chat_pickers::SettingsPicker {
                prior_selection: None,
                rows: vec![setting_row("ui.color")],
                selected: crate::chat_pickers::RawIdx(0),
                editing: None,
                query: "zzz".to_string(),
                remembered: std::collections::BTreeMap::new(),
            };
            picker.query = "zzz".to_string();
            chat.world.overlays.set(picker);
            painted(&mut chat)
        }
        EmptySurface::ExtensionsNoMatches => {
            let mut hub = crate::chat_hub::ExtensionHub::ready(vec![hub_row("demo")]);
            hub.query = "zzz".to_string();
            hub.refilter();
            chat.world.overlays.set(hub);
            painted(&mut chat)
        }
        EmptySurface::ExtensionsEmpty => {
            chat.world
                .overlays
                .set(crate::chat_hub::ExtensionHub::ready(Vec::new()));
            painted(&mut chat)
        }
        EmptySurface::McpNoServers => {
            chat.world
                .overlays
                .set(crate::chat_mcp::McpManager::ready(Vec::new(), Vec::new()));
            painted(&mut chat)
        }
        EmptySurface::McpNoTools => {
            let mut manager = crate::chat_mcp::McpManager::ready(Vec::new(), Vec::new());
            manager.screen = crate::chat_mcp::McpScreen::Tools {
                server: "srv".to_string(),
            };
            manager.detail = Some(crate::state::McpServerDetail {
                name: "srv".to_string(),
                state: "connected".to_string(),
                detail: "connected".to_string(),
                target: "srv".to_string(),
                source_path: "~/.lca/mcp.json".to_string(),
                override_path: None,
                effective_exposure: "direct".to_string(),
                configured_exposure: "direct".to_string(),
                enabled: true,
                project_override: false,
                project_toggle_available: false,
                needs_sign_in: false,
                has_oauth: false,
                stderr_tail: None,
                tools: Vec::new(),
            });
            chat.world.overlays.set(manager);
            painted(&mut chat)
        }
        EmptySurface::ConfigNoResources => {
            chat.world
                .overlays
                .set(crate::chat_config::ConfigManager::ready(
                    crate::chat_config::ConfigData::default(),
                ));
            painted(&mut chat)
        }
        EmptySurface::ResumeNoSessionsHere => {
            chat.world
                .overlays
                .set(crate::resume::ResumePicker::new(Vec::new()));
            painted(&mut chat)
        }
        EmptySurface::ResumeNoSessionsAnywhere => {
            let mut picker = crate::resume::ResumePicker::new(Vec::new());
            picker.scope = crate::resume::ResumeScope::All;
            chat.world.overlays.set(picker);
            painted(&mut chat)
        }
        EmptySurface::ResumeNoMatchesHere => {
            let mut picker = crate::resume::ResumePicker::new(vec![resume_entry("a", "Alpha")]);
            picker.query = "zzz".to_string();
            picker.refilter();
            chat.world.overlays.set(picker);
            painted(&mut chat)
        }
        EmptySurface::ResumeNoMatchesAnywhere => {
            let mut picker = crate::resume::ResumePicker::new(vec![resume_entry("a", "Alpha")]);
            picker.scope = crate::resume::ResumeScope::All;
            picker.query = "zzz".to_string();
            picker.refilter();
            chat.world.overlays.set(picker);
            painted(&mut chat)
        }
        EmptySurface::ResumeOpenEmpty => {
            let mut opts = super::options();
            opts.hooks.session_list = Some(Arc::new(|_: crate::resume::ResumeScope| Vec::new()));
            let mut chat = crate::Chat::new(opts, Arc::new(KeybindingsManager::new()));
            chat.dispatch_command("/resume");
            chat.last_notice().unwrap_or_default()
        }
        EmptySurface::TreeNoMatches => {
            chat.world.overlays.set(crate::chat_tree::TreePicker::new(
                Vec::new(),
                crate::chat_pickers::TreeFilter::Default,
            ));
            painted(&mut chat)
        }
        EmptySurface::GrantsEmpty => {
            let mut opts = super::options();
            opts.hooks.grants = Some(Arc::new(Vec::new));
            let mut chat = crate::Chat::new(opts, Arc::new(KeybindingsManager::new()));
            chat.dispatch_command("/grants");
            chat.last_notice().unwrap_or_default()
        }
        EmptySurface::ScopedModelsEmpty => {
            let mut opts = super::options();
            opts.hooks.scoped_models = Some(Arc::new(Vec::new));
            let mut chat = crate::Chat::new(opts, Arc::new(KeybindingsManager::new()));
            chat.dispatch_command("/scoped-models");
            chat.last_notice().unwrap_or_default()
        }
        EmptySurface::PersonasEmpty => {
            let mut opts = super::options();
            opts.hooks.persona_list = Some(Arc::new(Vec::new));
            let mut chat = crate::Chat::new(opts, Arc::new(KeybindingsManager::new()));
            chat.dispatch_command("/persona");
            chat.last_notice().unwrap_or_default()
        }
        EmptySurface::DialogSelectNoMatches => {
            let (respond, _response) = std::sync::mpsc::sync_channel(1);
            chat.world.overlays.set(crate::state::DialogModal {
                exchange: crate::state::DialogExchange {
                    dialog: lca_protocol::UiDialog::Select {
                        title: "Pick".to_string(),
                        options: vec!["a".to_string()],
                    },
                    respond,
                },
                query: "zzz".to_string(),
                matches: Vec::new(),
                selected: 0,
                input: String::new(),
                questionnaire: None,
                modal_editor: None,
            });
            painted(&mut chat)
        }
        EmptySurface::TranscriptSearchNoMatches => {
            chat.search = Some("zzz".to_string());
            chat.search_matches.clear();
            painted(&mut chat)
        }
    }
}

fn names_next_action(copy: &str) -> bool {
    [
        "/login",
        "/reload",
        "/permissions",
        "esc",
        "tab",
        "f cycles",
        "lca mcp add",
        "[personas.",
        "start a prompt",
    ]
    .iter()
    .any(|action| copy.contains(action))
}

// Verifies: gh #397 slice 4 - **every picker/manager list's empty branch names
// its next action**, and every surface in the audit renders its catalogue copy.
// The table walks `EmptySurface::ALL`, generated from the catalogue itself, so
// a new list row cannot be half-added.
#[test]
fn an_empty_picker_names_its_next_action() {
    for surface in EmptySurface::ALL {
        let copy = empty_state(*surface);
        assert!(
            names_next_action(copy),
            "{surface:?} only states the absence, no next action: `{copy}`"
        );
        let text = rendered(*surface);
        assert!(
            text.contains(copy),
            "{surface:?} did not render its catalogue copy `{copy}`:\n{text}"
        );
    }
}

// Verifies: gh #397 slice 4 - empty-state copy lives in the one catalogue: no
// renderer keeps a raw `(no matches)`-style branch that bypasses the table. A
// future list that invents copy outside the catalogue fails the audit.
#[test]
fn picker_empty_copy_lives_in_one_catalogue() {
    let sources = [
        ("chat_overlays.rs", include_str!("chat_overlays.rs")),
        ("chat_mcp_render.rs", include_str!("chat_mcp_render.rs")),
        ("chat_config.rs", include_str!("chat_config.rs")),
        (
            "chat_session_commands.rs",
            include_str!("chat_session_commands.rs"),
        ),
        ("chat_host_dialog.rs", include_str!("chat_host_dialog.rs")),
        ("chat_render.rs", include_str!("chat_render.rs")),
    ];
    for (file, source) in sources {
        for line in source.lines() {
            let code = line.trim();
            if code.starts_with("//") {
                continue;
            }
            for raw in [
                "(no matches)",
                "No matching settings",
                "none configured",
                "no resources in this scope",
                "no sessions yet",
                "no models to scope",
                "no grants recorded",
                "no personas defined",
            ] {
                assert!(
                    !code.contains(raw),
                    "{file} has raw empty-state copy `{raw}` outside the catalogue: {line}"
                );
            }
        }
    }
}

// Verifies: gh #397 slice 4 - **a collection value summarizes as `none` or `N
// configured`** (both forms rendered): the scoped-models checklist header
// shows the unchecked/explicit count, and `collection_summary` is the one
// formatter. All-checked persists as the empty scope, so it renders `none`.
#[test]
fn a_collection_value_summarizes_as_none_or_counted() {
    assert_eq!(collection_summary(0), "none");
    assert_eq!(collection_summary(2), "2 configured");

    let rows = |checked: &[bool]| {
        checked
            .iter()
            .enumerate()
            .map(|(index, enabled)| crate::state::ScopedModelRow {
                id: format!("m{index}"),
                label: format!("model {index}"),
                context: 0,
                enabled: *enabled,
            })
            .collect::<Vec<_>>()
    };

    let mut chat = paint_chat();
    chat.world
        .overlays
        .set(crate::chat_pickers::ScopedModelsPicker::new(rows(&[
            true, true,
        ])));
    let all = painted(&mut chat);
    assert!(
        all.contains("none"),
        "an unrestricted/all-checked rotation renders none:\n{all}"
    );

    let mut chat = paint_chat();
    chat.world
        .overlays
        .set(crate::chat_pickers::ScopedModelsPicker::new(rows(&[
            true, true, false, false,
        ])));
    let counted = painted(&mut chat);
    assert!(
        counted.contains("2 configured"),
        "two checked models render `2 configured` rather than a raw list:\n{counted}"
    );

    // The collection header's cycle hint uses the live keybinding too.
    let overrides = std::collections::BTreeMap::from([(
        "app.model.cycleForward".to_string(),
        vec!["ctrl+e".to_string()],
    )]);
    let mut chat = crate::Chat::new(
        super::options(),
        Arc::new(KeybindingsManager::with_user_bindings(overrides)),
    );
    chat.screen_mode = true;
    chat.world.size = (120, 32);
    chat.world
        .overlays
        .set(crate::chat_pickers::ScopedModelsPicker::new(rows(&[
            true, false,
        ])));
    let frame = painted(&mut chat);
    assert!(
        frame.contains("1 configured"),
        "the partial rotation renders its count:\n{frame}"
    );
    assert!(
        frame.contains("ctrl+e") && !frame.contains("ctrl+p"),
        "the collection header's cycle hint follows the live binding:\n{frame}"
    );
}

// Verifies: gh #397 slice 4 - the empty and action path is still a no-op
// action (the notices do not submit a turn or close the interface).
#[test]
fn an_empty_notice_is_an_action_free_command() {
    let mut opts = super::options();
    opts.hooks.scoped_models = Some(Arc::new(Vec::new));
    let mut chat = crate::Chat::new(opts, Arc::new(KeybindingsManager::new()));
    assert_eq!(chat.dispatch_command("/scoped-models"), Action::Continue);
    assert!(chat.take_submitted().is_none());
}
