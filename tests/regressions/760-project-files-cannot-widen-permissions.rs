//! Gh #760: a project file cannot widen what runs or where code comes from.
//!
//! Verifies: gh #760 - five user-only keys are refused in a trusted project
//! file, the same keys work from the user file/env/flags, and writing into the
//! project's `.lca` folder asks while reads stay silent.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use lca_config::{Config, KNOWN_KEYS, LoadInput, MergeSource, TABLE_KEYS, USER_ONLY_KEYS};
use lca_permissions::{Action, GrantStore};
use lca_tools::{NativeOps, ToolExecutor};

fn scratch(name: &str) -> PathBuf {
    let root = lca_testkit::scratch_path(&format!("reg760-{name}"));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).expect("mkdir");
    root
}

fn write(path: &Path, body: &str) {
    std::fs::create_dir_all(path.parent().expect("parent")).expect("mkdir parent");
    std::fs::write(path, body).expect("write file");
}

fn project_file_err(root: &Path, body: &str) -> lca_config::ConfigError {
    let project = root.join("project.toml");
    write(&project, body);
    Config::load(&LoadInput {
        project_file: Some(project),
        trusted: true,
        ..Default::default()
    })
    .expect_err("a trusted project file cannot set this key")
}

// Verifies: gh #760 - `permissions.mode = "yolo"` in a trusted project file is
// refused naming the key, the file and `--yolo`; untrusted it is inert.
#[test]
fn a_project_file_cannot_turn_on_yolo() {
    let root = scratch("yolo");
    let body = "permissions.mode = \"yolo\"\n";
    let project = root.join("project.toml");
    write(&project, body);
    let err = Config::load(&LoadInput {
        project_file: Some(project.clone()),
        trusted: true,
        ..Default::default()
    })
    .expect_err("a trusted project file cannot enable yolo");
    let text = err.to_string();
    for expected in ["permissions.mode", &project.display().to_string(), "--yolo"] {
        assert!(text.contains(expected), "missing {expected:?}: {text}");
    }
    let config = Config::load(&LoadInput {
        project_file: Some(project),
        trusted: false,
        ..Default::default()
    })
    .expect("an untrusted project file is inert");
    assert!(config.permissions_mode().is_none(), "mode stays unset");
}

// Verifies: gh #760 - `shell.path` and `shell.command_prefix` are refused in a
// project file, naming the key and its environment variable.
#[test]
fn a_project_file_cannot_choose_the_shell() {
    for (key, value, env_var) in [
        ("shell.path", "/bin/sh", "LCA_SHELL_PATH"),
        ("shell.command_prefix", "set -e", "LCA_SHELL_COMMAND_PREFIX"),
    ] {
        let root = scratch(&key.replace('.', "-"));
        let err = project_file_err(&root, &format!("{key} = \"{value}\"\n"));
        let text = err.to_string();
        for expected in [key, env_var] {
            assert!(text.contains(expected), "missing {expected:?}: {text}");
        }
    }
}

// Verifies: gh #760 - a project file cannot add an extension catalog.
#[test]
fn a_project_file_cannot_add_a_catalog() {
    let root = scratch("catalog");
    let body = "[[extensions.catalogs]]\nid = \"acme\"\nname = \"Acme\"\nurl = \"https://example.invalid/c.toml\"\n";
    let err = project_file_err(&root, body);
    let text = err.to_string();
    assert!(text.contains("extensions.catalogs"), "{text}");
    assert!(text.contains("project file"), "{text}");
}

// Verifies: gh #760 - each user-only key works from the user file, and the
// scalar ones also from the environment and from flags.
#[test]
fn the_same_keys_work_for_the_user() {
    let root = scratch("user-file");
    let user = root.join("config.toml");
    write(
        &user,
        concat!(
            "trust.default_project = \"always\"\n",
            "permissions.mode = \"yolo\"\n",
            "shell.path = \"/bin/sh\"\n",
            "shell.command_prefix = \"set -e\"\n",
            "[[extensions.catalogs]]\n",
            "id = \"acme\"\n",
            "name = \"Acme\"\n",
            "url = \"https://example.invalid/c.toml\"\n",
        ),
    );
    let config = Config::load(&LoadInput {
        user_file: Some(user),
        trusted: true,
        ..Default::default()
    })
    .expect("the user file may set every one");
    assert_eq!(config.trust_default_project(), "always");
    assert_eq!(config.permissions_mode(), Some("yolo"));
    assert_eq!(config.shell_path(), Some("/bin/sh"));
    assert_eq!(config.shell_command_prefix(), Some("set -e"));
    assert_eq!(config.extensions_catalogs().len(), 1);
    for key in [
        "trust.default_project",
        "permissions.mode",
        "shell.path",
        "shell.command_prefix",
        "extensions.catalogs",
    ] {
        assert_eq!(
            config.source_of(key),
            MergeSource::UserFile,
            "{key} comes from the user file"
        );
    }

    let env = BTreeMap::from([
        (
            "LCA_TRUST_DEFAULT_PROJECT".to_string(),
            "always".to_string(),
        ),
        ("LCA_PERMISSIONS_MODE".to_string(), "yolo".to_string()),
        ("LCA_SHELL_PATH".to_string(), "/bin/sh".to_string()),
        ("LCA_SHELL_COMMAND_PREFIX".to_string(), "set -e".to_string()),
    ]);
    let from_env = Config::load(&LoadInput {
        env,
        ..Default::default()
    })
    .expect("the environment may set the scalar keys");
    assert_eq!(from_env.trust_default_project(), "always");
    assert_eq!(from_env.permissions_mode(), Some("yolo"));
    assert_eq!(from_env.shell_path(), Some("/bin/sh"));
    assert_eq!(from_env.shell_command_prefix(), Some("set -e"));

    let flags = BTreeMap::from([
        ("trust.default_project".to_string(), "always".to_string()),
        ("permissions.mode".to_string(), "yolo".to_string()),
        ("shell.path".to_string(), "/bin/sh".to_string()),
        ("shell.command_prefix".to_string(), "set -e".to_string()),
    ]);
    let from_flags = Config::load(&LoadInput {
        flags,
        ..Default::default()
    })
    .expect("flags may set the scalar keys");
    assert_eq!(from_flags.trust_default_project(), "always");
    assert_eq!(from_flags.permissions_mode(), Some("yolo"));
    assert_eq!(from_flags.shell_path(), Some("/bin/sh"));
    assert_eq!(from_flags.shell_command_prefix(), Some("set -e"));
}

// Verifies: gh #760 - every documented key is either refused in a project file
// or reviewed into a project file; adding a key without deciding fails here.
#[test]
fn every_key_is_either_refused_or_reviewed_for_project_files() {
    let refused: Vec<&str> = USER_ONLY_KEYS.iter().map(|(key, _)| *key).collect();
    let allowed = [
        "provider",
        "model",
        "models.enabled",
        "models.thinking_levels",
        "compaction.threshold",
        "compaction.enabled",
        "compaction.strategy",
        "compaction.reserve_tokens",
        "compaction.keep_recent_tokens",
        "provider.retry_limit",
        "provider.retry_base_delay_ms",
        "provider.retry_max_delay_ms",
        "tool.timeout_seconds",
        "tool.result_limit_bytes",
        "tool.max_iterations",
        "tool.edit_requires_read",
        "cache.noise_floor_tokens",
        "cache.warming",
        "cache.miss_notices",
        "extensions.log_limit_bytes",
        "update.check",
        "ui.fullscreen",
        "ui.quiet_startup",
        "ui.double_escape_action",
        "ui.tree_filter_mode",
        "ui.autocomplete_max_visible",
        "ui.editor_padding_x",
        "ui.output_pad",
        "ui.spinner_frames",
        "ui.fullscreen_scrollbar",
        "ui.fullscreen_copy_on_select",
        "ui.fullscreen_wheel_lines",
        "ui.fullscreen_exit_output",
        "ui.show_hardware_cursor",
        "terminal.show_images",
        "terminal.image_width_cells",
        "terminal.clear_on_shrink",
        "terminal.show_progress",
        "terminal.title_spinner",
        "terminal.notify_on_complete",
        "terminal.hyperlinks",
        "terminal.images",
        "terminal.true_color",
        "images.auto_resize",
        "images.block_images",
        "markdown.code_block_indent",
        "markdown.mermaid",
        "ui.color",
        "ui.theme",
        "thinking",
        "thinking.budgets",
        "shell.tool",
        "queue.steering_mode",
        "queue.follow_up_mode",
        "ui.thinking",
        "markdown.codeblock_border",
        "skills.inject_matched",
        "personas",
        "permissions.proposals",
    ];
    let documented: std::collections::BTreeSet<&str> = KNOWN_KEYS
        .iter()
        .chain(TABLE_KEYS.iter())
        .copied()
        .collect();
    let refused_set: std::collections::BTreeSet<&str> = refused.iter().copied().collect();
    let allowed_set: std::collections::BTreeSet<&str> = allowed.iter().copied().collect();
    assert_eq!(refused.len(), refused_set.len(), "no duplicate refused key");
    assert_eq!(allowed.len(), allowed_set.len(), "no duplicate allowed key");
    assert!(
        refused_set.is_disjoint(&allowed_set),
        "a key cannot be both refused and allowed"
    );
    let mut union = refused_set.clone();
    union.extend(allowed_set.iter().copied());
    assert_eq!(
        union, documented,
        "every documented key must be in USER_ONLY_KEYS or the allowed list"
    );
}

fn executor(project: &Path) -> ToolExecutor {
    ToolExecutor::new(
        Arc::new(NativeOps::default()),
        project.to_path_buf(),
        project.to_path_buf(),
        65536,
        Some(Duration::from_secs(30)),
    )
}

fn call(name: &str, args: serde_json::Value) -> lca_protocol::ToolCall {
    lca_protocol::ToolCall {
        call_id: "c1".to_string(),
        name: name.to_string(),
        arguments: args.to_string(),
        parent_call_id: None,
    }
}

// Verifies: gh #760 - writes and edits into the project's `.lca` folder ask in
// a trusted folder (also `.LCA`), while reads of the same paths stay trusted.
#[test]
fn writing_lca_s_own_project_files_asks_in_a_trusted_folder() {
    let root = scratch("settings-writes");
    let project = root.join("project");
    std::fs::create_dir_all(&project).expect("mkdir");
    let project = std::fs::canonicalize(&project).expect("canonical");
    let exec = executor(&project);
    let store = Mutex::new(GrantStore::open(&root.join("grants.json")).expect("store"));
    store.lock().unwrap().trust_for_session(&project);
    for path in [
        ".lca/config.toml",
        ".lca/mcp.json",
        ".lca/extensions/x/extension.toml",
        ".lca/skills/x/SKILL.md",
        ".LCA/config.toml",
    ] {
        for tool in ["write", "edit"] {
            let args = serde_json::json!({"path": path, "content": "x"});
            let action = exec
                .required_permission(&call(tool, args))
                .unwrap_or_else(|| panic!("{tool} {path} must surface"));
            assert!(
                matches!(action, Action::WritePath { .. }),
                "{tool} {path}: {action:?}"
            );
            assert!(
                !store.lock().unwrap().is_allowed(&project, &action),
                "trust must not cover {tool} of {path}"
            );
        }
        let read = exec
            .required_permission(&call("read", serde_json::json!({"path": path})))
            .unwrap_or_else(|| panic!("read {path} must surface"));
        assert!(
            matches!(read, Action::ReadPath { .. }),
            "read {path}: {read:?}"
        );
        assert!(
            store.lock().unwrap().is_allowed(&project, &read),
            "reading {path} stays silent in a trusted folder"
        );
    }
}

// Verifies: gh #760 - a shell command that touches `.lca` asks in a trusted
// folder, while ordinary commands stay auto-approved.
#[test]
fn a_shell_command_that_touches_lca_s_project_files_asks() {
    let root = scratch("settings-shell");
    let project = root.join("project");
    std::fs::create_dir_all(&project).expect("mkdir");
    let project = std::fs::canonicalize(&project).expect("canonical");
    let store = Mutex::new(GrantStore::open(&root.join("grants.json")).expect("store"));
    store.lock().unwrap().trust_for_session(&project);
    let action = |command: &str| Action::Shell {
        command: command.to_string(),
        cwd: project.clone(),
    };
    for command in [
        "echo x > .lca/config.toml",
        "cp a .lca/mcp.json",
        "cp -r a .lca",
    ] {
        assert!(
            !store.lock().unwrap().is_allowed(&project, &action(command)),
            "`{command}` must ask"
        );
    }
    for command in ["ls -la", "echo x > notes.txt"] {
        assert!(
            store.lock().unwrap().is_allowed(&project, &action(command)),
            "`{command}` stays approved"
        );
    }
}

// Verifies: gh #760 - the Windows spellings of a protected file are seen on
// every platform through the `windows: true` seam.
#[test]
fn windows_spellings_of_protected_files_are_seen_on_any_platform() {
    let root = scratch("windows-spellings");
    let project = std::fs::canonicalize(&root).expect("canonical");
    for path in [
        r".lca::$INDEX_ALLOCATION\config.toml",
        r".lca.\mcp.json",
        r".lca \extensions.toml",
        ".env::$DATA",
        "x.pem::$DATA",
    ] {
        let target = project.join(path);
        assert!(
            lca_permissions::sensitive::is_sensitive_on(&target, true)
                || lca_permissions::sensitive::is_project_settings_on(&target, &project, true),
            "{path}"
        );
    }
    assert!(lca_permissions::sensitive::is_project_control_file_on(
        &project.join(r".lca::$INDEX_ALLOCATION\config.toml"),
        &project,
        true
    ));
    assert!(lca_permissions::sensitive::is_sensitive_on(
        &project.join(".env::$DATA"),
        true
    ));
    assert!(!lca_permissions::sensitive::is_sensitive_on(
        &project.join(".env::$DATA"),
        false
    ));
}

// Verifies: gh #760 - a Windows trailing dot or space in `.lca` asks in the
// shell analyzer, and a missing component with `:` is refused.
#[test]
fn windows_shell_and_write_spellings_are_refused() {
    let root = scratch("windows-shell");
    let project = std::fs::canonicalize(&root).expect("canonical");
    for command in [
        r"echo x > .lca.\mcp.json",
        r"echo x > .lca \mcp.json",
        r"echo x > .lca.\config.toml",
    ] {
        assert!(
            !lca_permissions::shell::workspace_scoped_on(command, &project, &project, true),
            "`{command}` must ask"
        );
    }
    let err = lca_tools::resolve_target_on(
        &project,
        Path::new(r".lca::$INDEX_ALLOCATION\config.toml"),
        true,
    )
    .expect_err("a missing stream component is refused");
    assert_eq!(err.to_string(), "a file name cannot contain `:`");
    assert!(
        lca_tools::resolve_target_on(&project, Path::new("plain.txt"), true).is_ok(),
        "an ordinary file still resolves"
    );
}

// Verifies: gh #760 - on Windows the same spellings ask in write/edit and
// shell, with the issue's exact row.
#[cfg(windows)]
#[test]
fn another_windows_spelling_of_a_protected_file_still_asks() {
    let root = scratch("settings-spelling");
    std::fs::create_dir_all(root.join("project")).expect("mkdir");
    let project = std::fs::canonicalize(root.join("project")).expect("canonical");
    for path in [
        r".lca::$INDEX_ALLOCATION\config.toml",
        ".env::$DATA",
        "x.pem::$DATA",
    ] {
        let target = project.join(path);
        assert!(
            lca_permissions::sensitive::is_sensitive(&target)
                || lca_permissions::sensitive::is_project_settings(&target, &project),
            "{path}"
        );
    }
    for reading in [
        lca_permissions::shell::Reading::PowerShell,
        lca_permissions::shell::Reading::Cmd,
    ] {
        assert!(!lca_permissions::shell::workspace_scoped_for(
            r"echo x > .lca.\mcp.json",
            &project,
            &project,
            Some(reading)
        ));
    }
}
