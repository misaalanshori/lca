//! Typed-key rows: a key's closed vocabulary, its default, and the three ways
//! a bool spells itself.
//!
//! Split out of `tests/merge.rs` under gate 11's 1,200-line ceiling (gh #545).
//! Each row exercises one documented key end to end - TOML in, `Config` out -
//! so a new setting lands here beside the ones it resembles.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code: a panic here is a failed assertion.

use lca_config::{Config, MergeSource};

use super::support::{scratch, write};

// Verifies: R1 (`thinking` is a documented key with pi's level vocabulary)
#[test]
fn thinking_merges_and_refuses_unknown_levels() {
    let dir = scratch("thinking");
    write(&dir.join("user.toml"), "thinking = \"high\"\n");
    let config = Config::load(&lca_config::LoadInput {
        user_file: Some(dir.join("user.toml")),
        ..Default::default()
    })
    .expect("load");
    assert_eq!(config.thinking(), Some("high"));

    write(&dir.join("user.toml"), "thinking = \"hihg\"\n");
    let err = Config::load(&lca_config::LoadInput {
        user_file: Some(dir.join("user.toml")),
        ..Default::default()
    })
    .expect_err("an unknown level is refused at load");
    assert!(err.to_string().contains("hihg"), "{err}");
}

// Verifies: R6 - `ui.thinking` is a separate key from `thinking`'s
// effort level, with a closed vocabulary and a snippet default.
#[test]
fn thinking_visibility_merges_beside_the_effort_level() {
    let dir = scratch("thinking-vis");
    write(
        &dir.join("user.toml"),
        "thinking = \"high\"\nui.thinking = \"full\"\n",
    );
    let config = Config::load(&lca_config::LoadInput {
        user_file: Some(dir.join("user.toml")),
        ..Default::default()
    })
    .expect("load");
    assert_eq!(config.thinking(), Some("high"), "the effort level");
    assert_eq!(config.thinking_visibility(), Some("full"), "the visibility");

    write(&dir.join("user.toml"), "ui.thinking = \"verbose\"\n");
    let err = Config::load(&lca_config::LoadInput {
        user_file: Some(dir.join("user.toml")),
        ..Default::default()
    })
    .expect_err("an unknown visibility is refused");
    assert!(err.to_string().contains("verbose"), "{err}");
    assert_eq!(Config::defaults().thinking_visibility(), None, "snippet");
}

// Verifies: ADR-0041 - `shell.tool` and `shell.path` are documented keys;
// the tool vocabulary is closed, and a bad value is refused at load rather
// than silently ignored.
#[test]
fn shell_selection_merges_and_refuses_unknown_tools() {
    let dir = scratch("shell");
    write(
        &dir.join("user.toml"),
        "shell.tool = \"pwsh\"\nshell.path = \"C:\\\\tools\\\\pwsh.exe\"\n",
    );
    let config = Config::load(&lca_config::LoadInput {
        user_file: Some(dir.join("user.toml")),
        ..Default::default()
    })
    .expect("load");
    assert_eq!(config.shell_tool(), Some("pwsh"));
    assert_eq!(config.shell_path(), Some("C:\\tools\\pwsh.exe"));

    write(&dir.join("user.toml"), "shell.tool = \"csh\"\n");
    let err = Config::load(&lca_config::LoadInput {
        user_file: Some(dir.join("user.toml")),
        ..Default::default()
    })
    .expect_err("an unknown shell.tool is refused at load");
    assert!(err.to_string().contains("csh"), "{err}");

    // Defaults: auto, and no explicit path.
    let config = Config::defaults();
    assert_eq!(config.shell_tool(), None, "`auto` is the unset default");
    assert_eq!(config.shell_path(), None);
}

// Verifies: ADR-0042 - `permissions.mode` is a documented key with a
// closed vocabulary; a bad value is refused at load, and the default is ask.
#[test]
fn permissions_mode_merges_and_refuses_unknown_values() {
    let dir = scratch("perm-mode");
    write(&dir.join("user.toml"), "permissions.mode = \"yolo\"\n");
    let config = Config::load(&lca_config::LoadInput {
        user_file: Some(dir.join("user.toml")),
        ..Default::default()
    })
    .expect("load");
    assert_eq!(config.permissions_mode(), Some("yolo"));

    write(&dir.join("user.toml"), "permissions.mode = \"reckless\"\n");
    let err = Config::load(&lca_config::LoadInput {
        user_file: Some(dir.join("user.toml")),
        ..Default::default()
    })
    .expect_err("an unknown mode is refused at load");
    assert!(err.to_string().contains("reckless"), "{err}");

    assert_eq!(
        Config::defaults().permissions_mode(),
        None,
        "ask is the default"
    );
}

// Verifies: gh #32 - `markdown.codeblock_border` takes the three shapes
// the issue defines (`full` is the default and the shipped look),
// through every layer, and refuses anything else at load.
#[test]
fn codeblock_border_takes_the_three_shapes_and_refuses_the_rest() {
    let config = Config::load(&lca_config::LoadInput::default()).expect("load");
    assert_eq!(
        config.markdown_codeblock_border(),
        "full",
        "today's framed look stays the default"
    );

    let dir = scratch("codeblock-border");
    write(
        &dir.join("user.toml"),
        "markdown.codeblock_border = \"horizontal\"\n",
    );
    let config = Config::load(&lca_config::LoadInput {
        user_file: Some(dir.join("user.toml")),
        ..Default::default()
    })
    .expect("load");
    assert_eq!(config.markdown_codeblock_border(), "horizontal");

    // A file value is validated at load, with the source named.
    write(
        &dir.join("user.toml"),
        "markdown.codeblock_border = \"boxed\"\n",
    );
    let err = Config::load(&lca_config::LoadInput {
        user_file: Some(dir.join("user.toml")),
        ..Default::default()
    })
    .expect_err("a shape outside the vocabulary is refused");
    assert!(err.to_string().contains("boxed"), "{err}");

    // The environment reads the same key (LCA_MARKDOWN_CODEBLOCK_BORDER).
    let mut env = std::collections::BTreeMap::new();
    env.insert(
        "LCA_MARKDOWN_CODEBLOCK_BORDER".to_string(),
        "none".to_string(),
    );
    let config = Config::load(&lca_config::LoadInput {
        env,
        ..Default::default()
    })
    .expect("load");
    assert_eq!(config.markdown_codeblock_border(), "none");
    assert!(
        config
            .resolved()
            .any(|(key, value, source)| key == "markdown.codeblock_border"
                && value == "none"
                && source == MergeSource::Env),
        "`lca config` names where it came from"
    );
}

// Verifies: gh #112 - `ui.fullscreen` is a typed config key: TOML
// true/false is honored, and a malformed value fails loud at load.
#[test]
fn ui_fullscreen_is_a_typed_bool_key() {
    let dir = scratch("fullscreen-key");
    write(&dir.join("user.toml"), "[ui]\nfullscreen = true\n");
    let config = Config::load(&lca_config::LoadInput {
        user_file: Some(dir.join("user.toml")),
        ..Default::default()
    })
    .expect("load");
    assert_eq!(config.ui_fullscreen(), Some(true));

    write(&dir.join("user.toml"), "[ui]\nfullscreen = false\n");
    let config = Config::load(&lca_config::LoadInput {
        user_file: Some(dir.join("user.toml")),
        ..Default::default()
    })
    .expect("load");
    assert_eq!(config.ui_fullscreen(), Some(false));

    write(&dir.join("user.toml"), "[ui]\nfullscreen = \"yes\"\n");
    let err = Config::load(&lca_config::LoadInput {
        user_file: Some(dir.join("user.toml")),
        ..Default::default()
    })
    .expect_err("a non-bool fullscreen is refused at load");
    assert!(err.to_string().contains("ui.fullscreen"), "{err}");
}

// Verifies: gh #133 - `shell.command_prefix` is a typed config key,
// honored from TOML.
#[test]
fn shell_command_prefix_is_a_typed_key() {
    let dir = scratch("command-prefix-key");
    write(
        &dir.join("user.toml"),
        "[shell]\ncommand_prefix = \"export LCA_PROBE=1\"\n",
    );
    let config = Config::load(&lca_config::LoadInput {
        user_file: Some(dir.join("user.toml")),
        ..Default::default()
    })
    .expect("load");
    assert_eq!(config.shell_command_prefix(), Some("export LCA_PROBE=1"));
    assert_eq!(Config::defaults().shell_command_prefix(), None);
}

// Verifies: gh #117 - `tool.edit_requires_read` defaults off (pi
// parity), loads true from the file, and refuses non-booleans.
#[test]
fn edit_requires_read_defaults_off_and_loads() {
    assert!(
        !Config::defaults().tool_edit_requires_read(),
        "off by default: pi parity"
    );
    let dir = scratch("edit-requires-read");
    write(&dir.join("user.toml"), "tool.edit_requires_read = true\n");
    let config = Config::load(&lca_config::LoadInput {
        user_file: Some(dir.join("user.toml")),
        ..Default::default()
    })
    .expect("load");
    assert!(config.tool_edit_requires_read(), "on when set");
    write(
        &dir.join("user.toml"),
        "tool.edit_requires_read = \"yes\"\n",
    );
    let err = Config::load(&lca_config::LoadInput {
        user_file: Some(dir.join("user.toml")),
        ..Default::default()
    })
    .expect_err("a non-boolean is refused at load");
    assert!(err.to_string().contains("tool.edit_requires_read"), "{err}");
}

// Verifies: gh #131 - `ui.quiet_startup` defaults to showing the
// header, accepts true/false/"header", and refuses anything else.
#[test]
fn quiet_startup_defaults_to_show_and_parses_three_ways() {
    assert_eq!(Config::defaults().ui_quiet_startup(), "false");
    for (toml, want) in [
        ("ui.quiet_startup = true", "true"),
        ("ui.quiet_startup = false", "false"),
        ("ui.quiet_startup = \"header\"", "header"),
    ] {
        let dir = scratch("quiet-startup");
        write(&dir.join("user.toml"), &format!("{toml}\n"));
        let config = Config::load(&lca_config::LoadInput {
            user_file: Some(dir.join("user.toml")),
            ..Default::default()
        })
        .expect("load");
        assert_eq!(config.ui_quiet_startup(), want, "{toml}");
    }
    let dir = scratch("quiet-startup-bad");
    write(&dir.join("user.toml"), "ui.quiet_startup = \"sometimes\"\n");
    let err = Config::load(&lca_config::LoadInput {
        user_file: Some(dir.join("user.toml")),
        ..Default::default()
    })
    .expect_err("anything else is refused at load");
    assert!(err.to_string().contains("ui.quiet_startup"), "{err}");
}

// Verifies: gh #132 - double-escape and tree-filter keys default to
// pi's values, parse their domains, and refuse anything else.
#[test]
fn double_escape_and_tree_filter_parse() {
    assert_eq!(Config::defaults().ui_double_escape_action(), "tree");
    assert_eq!(Config::defaults().ui_tree_filter_mode(), "default");
    let dir = scratch("double-escape");
    write(
        &dir.join("user.toml"),
        "ui.double_escape_action = \"fork\"\nui.tree_filter_mode = \"user-only\"\n",
    );
    let config = Config::load(&lca_config::LoadInput {
        user_file: Some(dir.join("user.toml")),
        ..Default::default()
    })
    .expect("load");
    assert_eq!(config.ui_double_escape_action(), "fork");
    assert_eq!(config.ui_tree_filter_mode(), "user-only");
    write(
        &dir.join("user.toml"),
        "ui.double_escape_action = \"sometimes\"\n",
    );
    let err = Config::load(&lca_config::LoadInput {
        user_file: Some(dir.join("user.toml")),
        ..Default::default()
    })
    .expect_err("outside the domain is refused");
    assert!(err.to_string().contains("ui.double_escape_action"), "{err}");
}

// Verifies: gh #83 (the retry inventory) — `provider.retry_base_delay_ms`
// merges and defaults to the historical 250ms.
//
// SANCTIONED CHANGE (gh #273): this row used to end by writing
// `net.proxy_url = "http://proxy:8080"` and asserting the load
// *succeeded* with no source for the key - "an unknown key never fails
// the load". Gh #273 exists precisely to reverse that behavior: a
// phantom key now fails loud and names itself. The proxy decision the
// old tail was documenting (the proxy is environment-only) moved to
// `an_unknown_key_is_refused_rather_than_ignored` below, which keeps
// the same intent with the new contract.
#[test]
fn retry_base_delay_merges_and_defaults_to_the_historical_250ms() {
    let dir = scratch("retry-inventory");
    let config = Config::load(&lca_config::LoadInput {
        user_file: None,
        ..Default::default()
    })
    .expect("load");
    assert_eq!(config.provider_retry_base_delay_ms(), 250);

    write(
        &dir.join("user.toml"),
        "provider.retry_base_delay_ms = 100\n",
    );
    let config = Config::load(&lca_config::LoadInput {
        user_file: Some(dir.join("user.toml")),
        ..Default::default()
    })
    .expect("load");
    assert_eq!(config.provider_retry_base_delay_ms(), 100);
}

// Verifies: gh #52 - `provider.retry_max_delay_ms` caps every retry
// sleep (pi's `retry.maxAgentDelayMs`, 60s default); a configured
// value merges like the other retry keys.
#[test]
fn retry_max_delay_merges_and_defaults_to_sixty_seconds() {
    let dir = scratch("retry-max-delay");
    let config = Config::load(&lca_config::LoadInput {
        user_file: None,
        ..Default::default()
    })
    .expect("load");
    assert_eq!(config.provider_retry_max_delay_ms(), 60_000);

    write(
        &dir.join("user.toml"),
        "provider.retry_max_delay_ms = 5000\n",
    );
    let config = Config::load(&lca_config::LoadInput {
        user_file: Some(dir.join("user.toml")),
        ..Default::default()
    })
    .expect("load");
    assert_eq!(config.provider_retry_max_delay_ms(), 5_000);
}

// Verifies: gh #76 - `queue.steering_mode` defaults to `all`
// (today's flush) and `queue.follow_up_mode` to `one-at-a-time`
// (today's one-per-turn); both merge, anything else refuses.
#[test]
fn queue_modes_default_merge_and_refuse() {
    let dir = scratch("queue-modes");
    let config = Config::load(&lca_config::LoadInput {
        user_file: None,
        ..Default::default()
    })
    .expect("load");
    assert_eq!(config.queue_steering_mode(), "all");
    assert_eq!(config.queue_follow_up_mode(), "one-at-a-time");

    write(
        &dir.join("user.toml"),
        "queue.steering_mode = \"one-at-a-time\"\nqueue.follow_up_mode = \"all\"\n",
    );
    let config = Config::load(&lca_config::LoadInput {
        user_file: Some(dir.join("user.toml")),
        ..Default::default()
    })
    .expect("load");
    assert_eq!(config.queue_steering_mode(), "one-at-a-time");
    assert_eq!(config.queue_follow_up_mode(), "all");

    write(
        &dir.join("user.toml"),
        "queue.steering_mode = \"sometimes\"\n",
    );
    Config::load(&lca_config::LoadInput {
        user_file: Some(dir.join("user.toml")),
        ..Default::default()
    })
    .expect_err("unknown mode refuses");
}

// Verifies: gh #42 - cache warming is off unless opted in, and miss
// notices default off like pi; both ride a project file round-trip.
#[test]
fn cache_warming_keys_default_off_and_round_trip() {
    let defaults = Config::defaults();
    assert_eq!(defaults.cache_warming(), "off");
    assert!(!defaults.cache_miss_notices());
    let root = scratch("cache-warming-roundtrip");
    write(
        &root.join("lca.toml"),
        "cache.warming = \"idle\"\ncache.miss_notices = true\n",
    );
    let config = Config::load(&lca_config::LoadInput {
        project_file: Some(root.join("lca.toml")),
        trusted: true,
        ..Default::default()
    })
    .expect("loads");
    assert_eq!(config.cache_warming(), "idle");
    assert!(config.cache_miss_notices());
}

// ---------------------------------------------------------------------------
// gh #415 - the typed-key parsers, from both channels.
//
// Every documented scalar key has *two* parsers: the flag/environment one
// (`keys::parse_typed`) and the TOML one (`toml_layer::*::parse`). The mutation
// baseline left 36 survivors in the first and 9 in the second, because each
// guard had a row for its happy path and none for its refusal. These rows drive
// the same key through both channels - a bad value must be refused by *both*,
// with the value named - which is also what keeps the two mirrors honest
// (`tests/keys_agree.rs` compares the key lists, not the values).
// ---------------------------------------------------------------------------

use std::collections::BTreeMap;

/// The environment variable `LCA_` gives a dotted key.
fn env_name(key: &str) -> String {
    format!("LCA_{}", key.replace('.', "_").to_uppercase())
}

/// Load one value for `key` through the environment channel.
fn from_env(key: &str, value: &str) -> Result<Config, lca_config::ConfigError> {
    Config::load(&lca_config::LoadInput {
        env: BTreeMap::from([(env_name(key), value.to_string())]),
        ..Default::default()
    })
}

/// Load one TOML assignment for `key` through the file channel.
fn from_file(tag: &str, key: &str, toml_value: &str) -> Result<Config, lca_config::ConfigError> {
    let dir = scratch(tag);
    let path = dir.join("user.toml");
    write(&path, &format!("{key} = {toml_value}\n"));
    Config::load(&lca_config::LoadInput {
        user_file: Some(path),
        ..Default::default()
    })
}

// Verifies: gh #415 - a closed vocabulary refuses an unknown word *from either
// channel*. The env parser's guards and the file parser's tables are separate
// code; a row that only drives one leaves the other free to accept anything.
#[test]
fn a_closed_vocabulary_refuses_the_same_word_from_both_channels() {
    for (key, good, bad) in [
        ("ui.double_escape_action", "fork", "sideways"),
        ("trust.default_project", "always", "sometimes"),
        ("ui.tree_filter_mode", "no-tools", "sideways"),
        ("cache.warming", "idle", "sideways"),
        ("ui.fullscreen_scrollbar", "always", "sideways"),
        ("ui.fullscreen_exit_output", "transcript", "sideways"),
        ("markdown.mermaid", "final", "sideways"),
        ("ui.quiet_startup", "header", "sideways"),
        ("ui.thinking", "full", "verbose"),
        ("ui.color", "auto", "rainbow"),
        ("markdown.codeblock_border", "horizontal", "rounded"),
        ("terminal.hyperlinks", "auto", "rainbow"),
        ("terminal.images", "iterm2", "rainbow"),
    ] {
        from_env(key, good).unwrap_or_else(|err| panic!("env {key}={good}: {err}"));
        let file = from_file("closed-vocab", key, &format!("\"{good}\""));
        assert!(file.is_ok(), "file {key}={good}: {:?}", file.err());
        let env_err = from_env(key, bad).expect_err(&format!("env {key}={bad} is refused"));
        assert!(
            env_err.to_string().contains(bad),
            "the refusal names the word: {env_err}"
        );
        let file_err = from_file("closed-vocab-bad", key, &format!("\"{bad}\""))
            .expect_err(&format!("file {key}={bad} is refused"));
        assert!(
            file_err.to_string().contains(bad),
            "the refusal names the word: {file_err}"
        );
    }
}

// Verifies: gh #415 - every numeric range refuses its boundary, from both
// channels: 3-20, 0-3, 0|1, 1-100, 1.. and the 0.0-1.0 fraction. Each guard
// had a mutant that turned "outside the range" into "accepted".
#[test]
fn a_numeric_range_refuses_the_same_bound_from_both_channels() {
    // (key, accepted values, refused values) - the pairs are the boundaries,
    // because a guard is only ever wrong at its edge.
    for (key, ok, bad) in [
        (
            "ui.autocomplete_max_visible",
            &["3", "20"][..],
            &["2", "21"][..],
        ),
        ("ui.editor_padding_x", &["0", "3"][..], &["4"][..]),
        ("ui.output_pad", &["0", "1"][..], &["2"][..]),
        (
            "ui.fullscreen_wheel_lines",
            &["auto", "1", "100"][..],
            &["0", "101"][..],
        ),
        ("terminal.image_width_cells", &["1", "80"][..], &["0"][..]),
    ] {
        for value in ok {
            from_env(key, value).unwrap_or_else(|err| panic!("env {key}={value}: {err}"));
            let literal = if value.chars().all(|c| c.is_ascii_digit()) {
                (*value).to_string()
            } else {
                format!("\"{value}\"")
            };
            assert!(
                from_file("numeric-ok", key, &literal).is_ok(),
                "file {key}={value}"
            );
        }
        for value in bad {
            let env_err = from_env(key, value).expect_err(&format!("env {key}={value}"));
            assert!(env_err.to_string().contains(value), "{env_err}");
            let literal = if value.chars().all(|c| c.is_ascii_digit()) {
                (*value).to_string()
            } else {
                format!("\"{value}\"")
            };
            let file_err =
                from_file("numeric-bad", key, &literal).expect_err(&format!("file {key}={value}"));
            assert!(file_err.to_string().contains(value), "{file_err}");
        }
    }
    // The fraction: both ends inclusive, beyond them refused.
    for good in ["0.0", "0.5", "1.0"] {
        from_env("compaction.threshold", good).unwrap_or_else(|err| panic!("{good}: {err}"));
    }
    for bad in ["1.1", "-0.1"] {
        from_env("compaction.threshold", bad).expect_err("out of range");
    }
}

// Verifies: gh #415 - a key whose TOML value is the wrong *type* says which type
// it found: the refusal's `type_name` is user copy ("got a string", "got a
// float"), and its body was mutable into an empty string.
#[test]
fn a_wrong_toml_type_names_what_it_found() {
    let cases = [
        ("ui.fullscreen", "\"yes\"", "a string"),
        ("ui.editor_padding_x", "\"3\"", "a string"),
        ("ui.autocomplete_max_visible", "3.5", "a float"),
        ("terminal.image_width_cells", "true", "a boolean"),
        ("ui.output_pad", "\"1\"", "a string"),
    ];
    for (index, (key, value, type_name)) in cases.iter().enumerate() {
        let err = from_file(&format!("wrong-type-{index}"), key, value).expect_err("refused");
        let text = err.to_string();
        assert!(
            text.contains(type_name),
            "`{key} = {value}` should say {type_name}: {text}"
        );
    }
}

// Verifies: gh #415 - the table-shaped keys and the two scalars read back
// through their getters. `thinking.budgets` and `permissions.proposals` each had
// a body replaceable by an empty map, and `tool.max_iterations` by `0`: nothing
// read the value after the load, so "returns nothing" was indistinguishable.
#[test]
fn the_table_keys_and_the_scalars_read_back() {
    let dir = scratch("table-keys");
    let path = dir.join("user.toml");
    write(
        &path,
        // Scalars first: after a table header every bare key belongs to it.
        "models.enabled = [\"a\", \"b\"]\ntool.max_iterations = 7\n\n[thinking.budgets]\nlow = 4096\nhigh = 32768\n",
    );
    let config = Config::load(&lca_config::LoadInput {
        user_file: Some(path),
        ..Default::default()
    })
    .expect("loads");
    assert_eq!(
        config.thinking_budgets().get("low").copied(),
        Some(4096),
        "a level's budget survives the load"
    );
    assert_eq!(config.thinking_budgets().get("high").copied(), Some(32768));
    assert_eq!(config.models_enabled(), vec!["a", "b"]);
    assert_eq!(config.tool_max_iterations(), 7);
    assert_ne!(config.tool_max_iterations(), 0, "the getter is not a zero");

    // `permissions.proposals` is honoured only from a **trusted project file**
    // (FR-PERM-9), so it gets its own layer.
    let project_dir = scratch("table-keys-proposals");
    let project = project_dir.join(".lca/config.toml");
    write(&project, "[permissions.proposals]\nnotes = \"allow\"\n");
    let config = Config::load(&lca_config::LoadInput {
        project_file: Some(project),
        trusted: true,
        ..Default::default()
    })
    .expect("loads");
    assert_eq!(
        config
            .permissions_proposals()
            .get("notes")
            .map(String::as_str),
        Some("allow"),
        "the proposals map is what the project file declared"
    );
}

// Verifies: gh #415 - the session's `set_models_enabled` is not a no-op: the
// `/model` command's checkbox state lives here, and a body replaced by `()`
// would silently ignore every toggle.
#[test]
fn set_models_enabled_changes_the_getter() {
    let mut config = Config::defaults();
    config.set_models_enabled(vec!["only-this".to_string()]);
    assert_eq!(config.models_enabled(), vec!["only-this".to_string()]);
    config.set_models_enabled(Vec::new());
    assert!(config.models_enabled().is_empty(), "and clearing clears");
}

// Verifies: gh #415 - the merge sources print as the words `/settings` shows in
// its "source" column. `Display`'s body was mutable into an empty string, which
// would blank the column rather than break anything a test was watching.
#[test]
fn the_merge_source_labels_are_the_ones_settings_shows() {
    use lca_config::MergeSource;
    assert_eq!(MergeSource::Flag.to_string(), "flag");
    assert_eq!(MergeSource::Env.to_string(), "environment");
    assert_eq!(MergeSource::ProjectFile.to_string(), "project file");
    assert_eq!(MergeSource::UserFile.to_string(), "user file");
    assert_eq!(MergeSource::Default.to_string(), "default");
}

// Verifies: gh #415 - the environment channel maps each documented key to its
// `LCA_` spelling and attributes the source to the environment. (The two public
// helpers that spelled this map in both directions, `env_key_target` and
// `dotted_key_to_env`, had no caller anywhere in the workspace - found by this
// cycle's sweep - so they were deleted rather than tested.)
#[test]
fn the_environment_channel_maps_a_dotted_key_both_ways() {
    let config = Config::load(&lca_config::LoadInput {
        env: BTreeMap::from([
            ("LCA_UI_EDITOR_PADDING_X".to_string(), "2".to_string()),
            ("LCA_TOOL_MAX_ITERATIONS".to_string(), "9".to_string()),
        ]),
        ..Default::default()
    })
    .expect("load");
    assert_eq!(config.ui_editor_padding_x(), 2);
    assert_eq!(config.tool_max_iterations(), 9);
    assert_eq!(
        config.source_of("ui.editor_padding_x"),
        MergeSource::Env,
        "the source is the environment"
    );
    // A variable that is not a documented key is not quietly mapped onto one.
    let config = Config::load(&lca_config::LoadInput {
        env: BTreeMap::from([("LCA_NOT_A_KEY".to_string(), "1".to_string())]),
        ..Default::default()
    })
    .expect("an unknown LCA_ variable is ignored");
    assert_eq!(config.source_of("not.a.key"), MergeSource::Default);
}

// Verifies: gh #415 - `collect_env` reads the process environment and keeps only
// `LCA_` variables: its body was replaceable by an empty map (every variable
// inert) or by a fabricated one, and its only caller is `lca-cli`, outside this
// package - so this package's own suite could not see it.
#[test]
fn collect_env_keeps_only_lca_variables() {
    unsafe {
        std::env::set_var("LCA_415_COLLECTED", "yes");
        std::env::set_var("LCA415_NOT_PREFIXED", "no");
    }
    let env = lca_config::collect_env();
    assert_eq!(
        env.get("LCA_415_COLLECTED").map(String::as_str),
        Some("yes")
    );
    assert!(
        !env.contains_key("LCA415_NOT_PREFIXED"),
        "only the `LCA_` prefix is kept"
    );
    unsafe {
        std::env::remove_var("LCA_415_COLLECTED");
        std::env::remove_var("LCA415_NOT_PREFIXED");
    }
}

// Verifies: gh #415 - the indent key's file spelling is a *short single line*:
// eight characters are fine, nine are not, and a newline is not. The guard's
// `contains('\n') || len > 8` had each half mutable independently.
#[test]
fn a_code_block_indent_is_short_and_single_line() {
    for good in ["", "  ", "        "] {
        let literal = format!("{good:?}").replace('"', "\"");
        assert!(
            from_file("indent-ok", "markdown.code_block_indent", &literal).is_ok(),
            "indent {good:?} is accepted"
        );
    }
    for bad in ["\"         \"", "\"a\\nb\"", "\"x          y\""] {
        let err = from_file("indent-bad", "markdown.code_block_indent", bad).expect_err("refused");
        assert!(
            err.to_string().contains("short single-line indent"),
            "{bad}: {err}"
        );
    }
    // The env channel agrees, through the same rule.
    assert!(from_env("markdown.code_block_indent", "  ").is_ok());
    from_env("markdown.code_block_indent", "         ").expect_err("nine is long");
}

// Verifies: gh #415 - `flatten` keeps an integer leaf. It is the layer walk the
// settings picker reads (`layers::read_layer`), not `Config::resolved()` - so a
// row through the config never touched it, and its `Integer` arm was deletable:
// every numeric key would vanish from the picker while still applying.
#[test]
fn the_picker_layer_keeps_an_integer_leaf() {
    let dir = scratch("picker-integer");
    let path = dir.join("user.toml");
    write(
        &path,
        "compaction.reserve_tokens = 1234\nui.color = \"auto\"\n",
    );
    let layer = lca_config::layers::read_layer(&path).expect("the layer reads");
    assert_eq!(
        layer.get("compaction.reserve_tokens").map(String::as_str),
        Some("1234"),
        "the integer leaf is in the picker's view with its value"
    );
    assert_eq!(
        layer.get("ui.color").map(String::as_str),
        Some("auto"),
        "and a string leaf keeps its spelling"
    );
}
