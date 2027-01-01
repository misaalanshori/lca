//! The agent interface on the terminal engine, ported from pi's
//! `coding-agent/src/modes/interactive/`.
//!
//! Boundary rule (ADR-0036): this crate may depend on `lca-core`,
//! `lca-session`, `lca-protocol`, and `lca-tui`; `lca-tui` may not depend
//! on any of them. The theme, transcript, footer, chat composition, and the
//! interactive loop live here.
//!
//! `Chat`'s inherent `impl` is partitioned across sibling files under
//! `src/chat/` - the turn lifecycle (`chat_turn_state.rs`), the input ladder
//! (`chat_input.rs`), the theme and keybinding group (`chat_theme_keys.rs`) -
//! because gate 11 caps a file at 1,200 lines and `chat.rs` had reached it.
//! Rust lets an inherent impl live in any module of the same crate, so the
//! struct keeps one definition and every method keeps the path a caller
//! already used; what a split may move is code, never ownership (gh #574).

/// Gh #369: opt-in ambient title and completion-notification text.
mod ambient;
#[cfg(test)]
#[path = "autocomplete_command_tests.rs"]
mod autocomplete_command_tests;
pub mod autocomplete_issues;
pub mod autocomplete_provider;
#[cfg(test)]
#[path = "autocomplete_trigger_tests.rs"]
mod autocomplete_trigger_tests;
pub mod chat;
/// Gh #372: the global debug chord's live-state snapshot.
mod debug_snapshot;
// Gh #407 §4.2: the live-effect surface (gated timer, lifecycle cleanup).
pub mod chat_effect;
// Gh #404 slice 3: the one money formatter (`format_cost`), shared by the card's
// micro-cost line so no second money format is written anywhere else.
mod format;
pub use format::format_cost;
mod chat_commands;
// Gh #407 §4.4: the composer-row override (editor-component world).
mod chat_composer;
mod chat_confirm;
// Gh #397 slice 3: the `/config` resource manager vocabulary and overlay.
mod chat_config;
// Gh #397 slice 4: the one empty-state and collection-summary copy catalogue.
mod chat_ext_commands;
mod chat_extman;
pub mod empty_states;
mod placements;
mod pointer_frame;
// Gh #371 bug 3: who owns the IME anchor this frame.
mod chat_fleet;
mod chat_focus;
// Gh #635 slice 2: the dock's footer composition, split from `chat_render.rs`
// at gate 11's ceiling (the file is the paint path; this is what it says).
mod chat_footer;
mod chat_host_dialog;
mod chat_hub;
mod chat_jump;
mod chat_keys;
mod chat_plan_choice;
mod chat_plan_hud;
// Gh #407 §4.2: the modal editor (the app editor in a mode, its badge, and
// the two-stage `Escape`).
mod chat_modal_editor;
// Gh #407: the tabbed questionnaire's chrome and key contract. Public because
// `CUSTOM_ROW` is the one copy of the inline row's wording a cross-crate pin can
// read (`tests/regressions/407-*` compares it with the extension's constant);
// everything else in it stays crate-private.
pub mod chat_questionnaire;
// Gh #574: the modal/picker handlers those predicates gate.
mod chat_modal_keys;
pub(crate) mod run_wake;
mod theme_query;

/// The `/mcp` manager modal (gh #418 Phase G).
mod chat_mcp;
mod chat_mcp_keys;
mod chat_mcp_render;
mod chat_modals;
mod chat_model_keys;
mod chat_model_overlays;
mod chat_model_picker;
mod chat_model_search;
mod chat_models;
mod chat_mouse;
mod chat_notices;
mod chat_overlays;
mod chat_panel;
mod chat_panel_hits;
pub mod chat_persona;
mod chat_pickers;
mod chat_poll;
mod chat_project_override;
mod chat_queue;
mod chat_render;
mod chat_search;
mod chat_session_commands;
// Gh #726: tab identity for work that outlives one call.
mod chat_tab_ids;
// Gh #401/#635/#726: background `/compact`'s interface half.
mod chat_compaction;
// Gh #601: the branch-summary verb's interface half (start + poll).
mod chat_branch_summary;
// Gh #394 AC4: the `/tree` branch-back code-restore choice.
mod chat_branch_restore;
// Gh #411: the interactive `/bug` flow (description, summary choice, inspection).
mod chat_bug;
mod chat_setting_cycle;
mod chat_setting_write;
mod chat_settings_footer;
pub mod chat_shell;
mod chat_submenu;
mod chat_tabs;
mod chat_thinking_cycle;
mod chat_toasts;
mod chat_tree;
mod chat_turn_events;
mod collisions;
mod command_help_table;
mod copy_ladder;
pub mod dialogs;
pub mod ext_widgets;
pub mod footer;
pub mod layer_stack;
mod login_picker;
mod login_step;
mod login_trail;
pub mod logo;
mod mcp_types;
pub mod overlay_registry;
/// The one stack of overlay surfaces (gh #636 slice 3): `Chat` and `UiState`
/// declare no overlay field of their own.
mod overlay_stack;
/// One ordered table of every overlay surface (gh #636).
pub mod overlays;
mod prompt_marker;
pub mod render;
pub mod resume;
pub mod resume_command;
pub mod run;
/// Gh #168: frame capture and key injection helpers for the screen seam.
mod screen_frame;
/// Gh #135: the session-control drain the loop applies each iteration.
mod session_control;
// Gh #575: `TurnState` and its transitions, split from `run.rs` at the ceiling.
/// Gh #638 §2: handing the terminal to a child and taking it back.
mod run_handoff;
mod run_turns;
// Gh #593: the cooked-input notice (a refused raw mode had no reader).
mod run_copy;
pub mod run_early_input;
mod run_keybindings;
mod run_mouse;
mod run_screen;
mod run_selection;
mod run_status;
/// Gh #403 gap 4: the three things the loop does *to* the terminal.
mod run_terminal;
pub(crate) mod run_terminal_cooked;
pub mod separator;
/// The launch sequence (gh #636 §2): trust is answered before anything opens.
pub mod startup;
pub mod startup_header;
pub mod state;
mod state_hooks;
mod state_modals;
pub mod state_paste;
mod state_persona;
mod status;
pub mod theme;
pub mod transcript;
pub mod ui_state;

pub use chat::{Chat, PendingMessage};
pub use chat_config::{
    ConfigData, ConfigManager, ListConfig, PersistResourceRule, ResourceKind, ResourceRow,
    ResourceRuleWrite, ResourceScope, ScopeResources,
};
pub use chat_extman::{
    CycleManaged, ExtensionManager, ListManaged, ManagedData, ManagedEntry, SetManagedStrategy,
    ToggleManaged,
};
pub use chat_hub::{ConfirmInstall, FetchExtensions, HubData, InstallConsent, InstallPoll};
pub use chat_mcp::{
    EXPOSURE_LEVELS, McpActionRow, McpManager, McpScreen, detail_actions, exposure_options,
    stderr_rows,
};
pub use chat_pickers::HubRow;
pub use chat_pickers::ModelPicker;
/// The settings picker's two index kinds (gh #637): a host that keeps a
/// selection, or drives a click, must be able to name them.
pub use chat_pickers::{RawIdx, VisibleIdx, VisibleRows};
pub use chat_render::ClickOutcome;
pub use collisions::{CollisionEntry, CollisionSummary};
pub use copy_ladder::route_a_copy;
pub use empty_states::{EmptySurface, collection_summary, empty_state};
pub use ext_widgets::widget_lines;
pub use footer::Footer;
pub use lca_protocol::{QueuedMessage, SubmitMode, steer_queue};
/// The markdown pre-parse transform seam (gh #12): the pipeline's own
/// types, re-exported so hosts collect native transforms without naming
/// the widget path.
pub use lca_tui::widgets::markdown::{
    MarkdownMessageType, MarkdownTransformContext, MarkdownTransformer,
};
pub use run::run;
pub use separator::{CompactionReason, Separator, SeparatorState};
pub use startup::{Deferred, StartupGate};
pub use state::{
    Action, BranchChoice, CacheMissNotice, ClipboardWriter, CommandInvoker, CredentialStatus,
    DialogExchange, DialogModal, EditorComponentRenderer, KeyInjector, LabelRecord, LoginCancel,
    LoginComplete, LoginConfirm, LoginNext, LoginPick, LoginPoll, LoginRequest, McpAction,
    McpBeginSignIn, McpCancelSignIn, McpDetail, McpList, McpPoll, McpServerDetail, McpServerRow,
    McpSnapshot, McpSubmitRedirect, McpToolRow, ModelRow, PickerOption, ProjectOverride,
    ProjectSettingPersist, PromptRequest, RecordTurn, RegionInteractor, RegionRenderer,
    ScreenFrame, ScreenPublisher, SessionControlAction, SessionControlPoll, SessionControlView,
    SettingRow, SettingsRows, ShellEvent, ShellHandle, ShellRunner, SwitchConfirm,
    ToolCardRenderer, TreeFilterMode, TreeRow, TreeRowKind, TurnChannels, TurnRunner, UiHooks,
    UiOptions, UiState, display_path, sanitize_block, sanitize_text,
};
pub use state::{
    BranchSummaryPoll, BranchSummaryStart, BranchSummaryState, BugDescription, BugInspection,
    BugReview, BugStep, BugSummaryState, CancelBugSummary, CompactOutcome, CompactPoll,
    CompactState, PollBugSummaryState, StartBugSummary,
};
pub use state_persona::{PersonaApply, PersonaBundle, PersonaCheck, PersonaList};
pub use status::{CaptionOwner, WorkingCaption};
pub use theme::Theme;
pub use transcript::{Entry, EntryHit, ToolStatus, Transcript, image_label};
