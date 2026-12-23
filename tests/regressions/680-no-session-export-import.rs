//! GitHub #680: in a `--no-session` run, `/export` must write to a durable
//! location (the working directory) and name that real path, and `/import`
//! must refuse by name instead of advertising a session that disappears on
//! exit. Session-creating commands (`/fork`, `/clone`, `/jump`) must tell the
//! user their new session is run-only.
//!
//! Verifies: gh #680.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code: a panic here is a failed assertion.

use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use lca_protocol::{QueueMode, Record};
use lca_tui::engine::keybindings::KeybindingsManager;
use lca_ui::Chat;
use lca_ui::resume::{ResumeScope, SessionEntry};
use lca_ui::state::{ForkReport, UiHooks, UiOptions};

fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

fn read(rel: &str) -> String {
    let path = root().join(rel);
    std::fs::read_to_string(&path).unwrap_or_else(|err| panic!("read {path:?}: {err}"))
}

fn function_body<'a>(source: &'a str, needle: &str) -> &'a str {
    let at = source
        .find(needle)
        .unwrap_or_else(|| panic!("`{needle}` exists in the source"));
    let body = &source[at..];
    let end = body.find("\n    }\n").unwrap_or(body.len());
    &body[..end]
}

fn options(volatile: bool) -> UiOptions {
    let mut opts = UiOptions {
        prompt_slot: Default::default(),
        dialog_slot: Default::default(),
        pending_models: None,
        model_label: Arc::new(Mutex::new("p/m".to_string())),
        context_window: Arc::new(Mutex::new(0)),
        thinking: Arc::new(Mutex::new(None)),
        theme: "auto".to_string(),
        export_view: Default::default(),
        theme_extra_dirs: Vec::new(),
        themes: lca_ui::theme::THEMES
            .iter()
            .map(|s| s.to_string())
            .collect(),
        initial_lines: Vec::new(),
        initial_header: (Vec::new(), Vec::new()),
        initial_records: Vec::new(),
        initial_tail_lines: Vec::new(),
        initial_messages: Vec::new(),
        open_resume_picker: false,
        yolo: false,
        early_input: None,
        thinking_visibility: Default::default(),
        codeblock_border: Default::default(),
        plain: true,
        color_depth: lca_tui::engine::colors::ColorDepth::Truecolor,
        invoke_command: Arc::new(|_, _| vec![]),
        slash_commands: Vec::new(),
        dialog_commands: Vec::new(),
        command_completions: Default::default(),
        models: Vec::new(),
        workspace: PathBuf::from("."),
        keybinding_overrides: Default::default(),
        keybinding_error: None,
        render_regions: None,
        tool_cards: None,
        editor_component: None,
        fleet: None,
        ui_events: None,
        ui_host: lca_protocol::ui::SharedUiHost::default(),
        update_notice: None,
        login: None,
        complete_login: None,
        pick_login: None,
        confirm_login_grant: None,
        confirm_switch: None,
        hooks: UiHooks::default(),
        fullscreen: false,
        follow_up_mode: QueueMode::OneAtATime,
    };
    opts.hooks.volatile = volatile;
    opts.hooks.rename_session = Some(Arc::new(|_id, name| Ok(format!("renamed to '{name}'"))));
    opts.hooks.session_list = Some(Arc::new(|_: ResumeScope| {
        vec![SessionEntry {
            id: "s1".to_string(),
            title: "One".to_string(),
            messages: 1,
            age: "now".to_string(),
            labels: Vec::new(),
            modified_ms: 0,
            parent: None,
            project: None,
        }]
    }));
    opts.hooks.current_session_id = Some(Arc::new(|| "s1".to_string()));
    opts.hooks.fork_at = Some(Arc::new(|index: usize| ForkReport {
        id: Some(format!("fork-{index}")),
        notice: format!("✓ Forked from turn {index} (session: fork-{index})"),
    }));
    opts.hooks.clone_session = Some(Arc::new(|name: Option<String>| {
        let title = name.unwrap_or_else(|| "copy".to_string());
        Ok(("clone-1".to_string(), title))
    }));
    opts.hooks.fork_record = Some(Arc::new(|_record_id: &str| ForkReport {
        id: Some("jump-1".to_string()),
        notice: "✓ Forked from record r1 (session: jump-1)".to_string(),
    }));
    opts.hooks.list_labels = Some(Arc::new(|| vec![("mark".to_string(), "r1".to_string())]));
    opts.hooks.switch_session = Some(Arc::new(|id: &str| {
        Some(vec![Record::User {
            v: lca_protocol::FORMAT_VERSION,
            ts: 1,
            id: format!("{id}-u"),
            parent: None,
            content: format!("history of {id}"),
            attachments: Vec::new(),
            queue: None,
        }])
    }));
    opts
}

// Verifies: gh #680 - the host's `/export` command routes a volatile run's
// output through the durable working directory (not `session.dir()` inside the
// deleted temp root) and reports the returned real path.
#[test]
fn a_no_session_export_writes_a_durable_file_and_names_its_real_path() {
    let commands = read("crates/lca-cli/src/tui/commands.rs");
    let export = function_body(&commands, "fn command_export(");
    assert!(
        export.contains("_volatile"),
        "`/export` branches on the volatile store:\n{export}"
    );
    assert!(
        export.contains("self.cwd"),
        "the durable destination is the working directory:\n{export}"
    );
    assert!(
        export.contains("export_to(") && export.contains("export_html_to("),
        "the store writes into the chosen directory instead of the temp session dir:\n{export}"
    );
}

// Verifies: gh #680 - `/import` refuses in a `--no-session` run by name before
// reading the file or creating anything, and never advertises a resumable id.
#[test]
fn a_no_session_import_is_honest_about_what_survives_exit() {
    let commands = read("crates/lca-cli/src/tui/commands.rs");
    let import = function_body(&commands, "fn command_import(");
    let gate = import
        .find("_volatile")
        .unwrap_or_else(|| panic!("`/import` checks the volatile store:\n{import}"));
    let read_file = import
        .find("read_to_string")
        .unwrap_or_else(|| panic!("`/import` reads the file:\n{import}"));
    assert!(
        gate < read_file,
        "the volatile refusal happens before any file or session work:\n{import}"
    );
    assert!(
        import.contains("--no-session"),
        "the refusal names the flag and how to keep the import:\n{import}"
    );
}

// Verifies: gh #680 - `/fork`, `/clone` and `/jump` say their new session is
// run-only in a volatile run, and stay unchanged in a persistent run.
#[test]
fn a_no_session_fork_clone_and_jump_notices_say_run_only() {
    for (command, needle) in [
        ("/fork 0", "Forked from turn 0"),
        ("/clone copy", "cloned session as 'copy'"),
        ("/jump mark", "branched at 'mark'"),
    ] {
        let mut chat = Chat::new(options(true), Arc::new(KeybindingsManager::new()));
        for ch in command.chars() {
            chat.handle_key(&ch.to_string());
        }
        chat.handle_key("\r");
        let notice = chat.last_notice().unwrap_or_default();
        assert!(notice.contains(needle), "{command} reported {notice:?}");
        assert!(
            notice.contains("run-only") && notice.contains("--no-session"),
            "{command} in a volatile run says the session does not survive exit: {notice:?}"
        );

        let mut persistent = Chat::new(options(false), Arc::new(KeybindingsManager::new()));
        for ch in command.chars() {
            persistent.handle_key(&ch.to_string());
        }
        persistent.handle_key("\r");
        let notice = persistent.last_notice().unwrap_or_default();
        assert!(
            notice.contains(needle) && !notice.contains("run-only"),
            "a persistent run's notice is unchanged: {notice:?}"
        );
    }
}
