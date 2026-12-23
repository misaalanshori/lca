//! Gh #679: a successful `/settings` write refreshes the live merged-config
//! cell that `display_tuning` reads, so every display tunable changes on the
//! next tick without `/reload` (and the file, cell and tuning agree).

use std::sync::Mutex;

use lca_config::Config;

use super::super::reload::refresh_config_cell_with;
use super::display_tuning;

/// Persist one settings key to a scratch user file and refresh the live cell
/// through the same helper the host hook calls.
fn write_and_refresh(
    cell: &Mutex<Config>,
    file: &std::path::Path,
    project: &std::path::Path,
    key: &str,
    value: &str,
) {
    crate::persist::persist_setting_at(file, key, Some(value)).expect("persist setting");
    refresh_config_cell_with(
        cell,
        project,
        &lca_permissions::GrantStore::empty(),
        false,
        &crate::CliFlags::default(),
        Some(file),
    )
    .unwrap_or_else(|err| panic!("refresh config cell after {key}={value}: {err}"));
}

#[test]
fn the_live_config_cell_refreshes_every_display_tunable() {
    let root = lca_testkit::scratch_path("lca-settings-live-679");
    let _ = std::fs::remove_dir_all(&root);
    let project = root.join("project");
    std::fs::create_dir_all(&project).expect("mkdir project");
    let file = root.join("config.toml");
    let cell = Mutex::new(Config::defaults());

    let before = display_tuning(&crate::lock(&cell));
    assert_eq!(before.autocomplete_max_visible, 5);
    assert_eq!(before.editor_padding_x, 0);
    assert_eq!(before.output_pad, 1);

    write_and_refresh(&cell, &file, &project, "ui.autocomplete_max_visible", "7");
    assert_eq!(
        display_tuning(&crate::lock(&cell)).autocomplete_max_visible,
        7
    );
    write_and_refresh(&cell, &file, &project, "ui.editor_padding_x", "2");
    assert_eq!(display_tuning(&crate::lock(&cell)).editor_padding_x, 2);
    write_and_refresh(&cell, &file, &project, "ui.output_pad", "0");
    assert_eq!(display_tuning(&crate::lock(&cell)).output_pad, 0);
    write_and_refresh(&cell, &file, &project, "ui.spinner_frames", "◆");
    assert_eq!(display_tuning(&crate::lock(&cell)).spinner_frames, "◆");
    write_and_refresh(&cell, &file, &project, "terminal.show_images", "false");
    assert!(!display_tuning(&crate::lock(&cell)).show_images);
    write_and_refresh(&cell, &file, &project, "terminal.show_progress", "false");
    assert!(!display_tuning(&crate::lock(&cell)).show_progress);
    write_and_refresh(&cell, &file, &project, "terminal.title_spinner", "true");
    assert!(display_tuning(&crate::lock(&cell)).title_spinner);
    write_and_refresh(
        &cell,
        &file,
        &project,
        "terminal.notify_on_complete",
        "true",
    );
    assert!(display_tuning(&crate::lock(&cell)).notify_on_complete);
    write_and_refresh(&cell, &file, &project, "terminal.clear_on_shrink", "true");
    assert!(display_tuning(&crate::lock(&cell)).clear_on_shrink);
    write_and_refresh(&cell, &file, &project, "ui.show_hardware_cursor", "true");
    assert!(display_tuning(&crate::lock(&cell)).show_hardware_cursor);
    write_and_refresh(&cell, &file, &project, "markdown.codeblock_border", "none");
    assert_eq!(
        display_tuning(&crate::lock(&cell)).codeblock_border,
        lca_tui::widgets::markdown::CodeBlockBorder::None
    );
    write_and_refresh(&cell, &file, &project, "markdown.mermaid", "off");
    assert_eq!(display_tuning(&crate::lock(&cell)).mermaid, "off");
    write_and_refresh(&cell, &file, &project, "ui.quiet_startup", "true");
    assert_eq!(
        display_tuning(&crate::lock(&cell)).startup_header,
        lca_ui::state::StartupHeaderRung::Hidden
    );

    // The file itself carries every persisted key (the row and file agree).
    let text = std::fs::read_to_string(&file).expect("read config");
    for needle in [
        "autocomplete_max_visible = 7",
        "editor_padding_x = 2",
        "output_pad = 0",
        "spinner_frames = \"◆\"",
        "show_images = false",
        "show_progress = false",
        "title_spinner = true",
        "notify_on_complete = true",
        "clear_on_shrink = true",
        "show_hardware_cursor = true",
        "codeblock_border = \"none\"",
        "mermaid = \"off\"",
        "quiet_startup = true",
    ] {
        assert!(text.contains(needle), "file lacks {needle}:\n{text}");
    }
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn a_failed_refresh_leaves_the_live_cell_unchanged() {
    let root = lca_testkit::scratch_path("lca-settings-live-failed");
    let _ = std::fs::remove_dir_all(&root);
    let project = root.join("project");
    std::fs::create_dir_all(&project).expect("mkdir project");
    let cell = Mutex::new(Config::defaults());
    let before = display_tuning(&crate::lock(&cell));
    // A malformed user file makes the reload refuse; the cell keeps the
    // last-good config instead of half-applying.
    let bad = root.join("bad.toml");
    std::fs::write(&bad, "this is not = valid toml [").expect("write malformed user config");
    let grants = lca_permissions::GrantStore::empty();
    let err = refresh_config_cell_with(
        &cell,
        &project,
        &grants,
        false,
        &crate::CliFlags::default(),
        Some(&bad),
    )
    .expect_err("malformed config refuses");
    assert!(!err.is_empty());
    assert_eq!(display_tuning(&crate::lock(&cell)), before);
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn flags_and_yolo_precedence_survive_a_settings_refresh() {
    let root = lca_testkit::scratch_path("lca-settings-live-precedence");
    let _ = std::fs::remove_dir_all(&root);
    let project = root.join("project");
    std::fs::create_dir_all(&project).expect("mkdir project");
    let file = root.join("config.toml");
    std::fs::write(&file, "ui.output_pad = 0\npermissions.mode = \"ask\"\n").expect("seed");
    let cell = Mutex::new(Config::defaults());
    let flags = crate::CliFlags {
        models: Some("scope-model".to_string()),
        ..Default::default()
    };
    refresh_config_cell_with(
        &cell,
        &project,
        &lca_permissions::GrantStore::empty(),
        true,
        &flags,
        Some(&file),
    )
    .expect("refresh");
    let config = crate::lock(&cell).clone();
    // The user file's display value applies, while --yolo and the flag layer
    // stay the loudest rungs.
    assert_eq!(display_tuning(&config).output_pad, 0);
    assert_eq!(config.permissions_mode(), Some("yolo"));
    assert_eq!(config.models_enabled(), ["scope-model"]);
    let _ = std::fs::remove_dir_all(&root);
}
