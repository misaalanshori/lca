//! Config-file setting persistence: the write path the `/theme`,
//! `/thinking`, and `/settings` surfaces share. One dotted key
//! walks or creates its TOML tables; `None` removes the leaf.

use crate::toml_file::{FileOwner, edit_toml, remove_path, replace_section, set_path};

/// Persist one setting to the user config file (`~/.lca/config.toml`),
/// preserving every other key and its comments. `None` removes the key, which
/// is how the `/thinking` picker's `unset` is written. This is the write path
/// the `/theme` and `/thinking` pickers share (E2); `ui.fullscreen` keeps its
/// separate `ui.json` state file so a toggle still never rewrites user config.
pub fn persist_setting(key: &str, value: Option<&str>) -> std::io::Result<()> {
    persist_setting_at(&crate::config_file(), key, value)
}

/// Persist a string list (gh #204): `models.enabled` is the first list
/// the interface writes; an empty list removes the key (no restriction).
pub fn persist_setting_list(key: &str, values: &[String]) -> std::io::Result<()> {
    persist_setting_list_at(&crate::config_file(), key, values)
}

/// [`persist_setting_list`] against an explicit path (the testable half).
fn persist_setting_list_at(
    path: &std::path::Path,
    key: &str,
    values: &[String],
) -> std::io::Result<()> {
    let values = (!values.is_empty()).then(|| toml_edit::Value::Array(values.iter().collect()));
    persist_item_at(path, FileOwner::User, key, values)
}

/// The project configuration file for `cwd`: `<cwd>/.lca/config.toml`.
///
/// Gh #397: the project layer is a real file the user may have hand-written, so
/// unlike the user file it is **not** created to hold a value. A write here is
/// an explicit statement about this project only.
pub fn project_config_file(cwd: &std::path::Path) -> std::path::PathBuf {
    cwd.join(".lca").join("config.toml")
}

/// Write (or clear, with `None`) one key in the **project** file (gh #397).
///
/// `None` removes the key and prunes the tables it emptied, so "stop
/// overriding here" leaves a file byte-identical to the one that did not
/// mention the key. A removal that empties the whole file removes the file
/// itself: `.lca/config.toml` existing with nothing in it would still trip the
/// trust prompt (ADR-0039), so leaving an empty file behind would be a visible
/// change from a no-op.
pub fn persist_project_setting(
    cwd: &std::path::Path,
    key: &str,
    value: Option<&str>,
) -> std::io::Result<()> {
    persist_project_setting_at(&project_config_file(cwd), key, value)
}

/// [`persist_project_setting`] against an explicit path (the testable half).
fn persist_project_setting_at(
    path: &std::path::Path,
    key: &str,
    value: Option<&str>,
) -> std::io::Result<()> {
    persist_item_at(
        path,
        FileOwner::Project,
        key,
        value.map(|value| typed_item(key, value)),
    )?;
    // Idempotent clearing: a file that now holds nothing is not a project
    // config, and leaving it would keep the trust prompt alive for a setting
    // the user just asked to forget. A link is left where the user put it.
    if value.is_none() && !path.is_symlink() && file_is_empty(path) {
        std::fs::remove_file(path)?;
        if let Some(parent) = path.parent() {
            // Only if we left it empty; `.lca/` may hold extensions, mcp.json,
            // sessions - anything else and it stays.
            let _ = std::fs::remove_dir(parent);
        }
    }
    Ok(())
}

/// Whether a config file exists but says nothing (only blanks and comments).
fn file_is_empty(path: &std::path::Path) -> bool {
    let Ok(text) = std::fs::read_to_string(path) else {
        return false;
    };
    let meaningful: String = text
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && !line.starts_with('#'))
        .collect();
    meaningful.is_empty()
}

/// [`persist_setting`] against an explicit path (the testable half).
///
/// `pub(crate)` since gh #371 bug 4: the `/settings` rows that pin a cycle's
/// persistence live in `tui::*_tests`, and the alternative was a second copy of
/// the writer inside a test - the shape this repository keeps consolidating
/// away. It is the same function `persist_setting` calls, not a seam added for
/// the test.
pub(crate) fn persist_setting_at(
    path: &std::path::Path,
    key: &str,
    value: Option<&str>,
) -> std::io::Result<()> {
    persist_item_at(
        path,
        FileOwner::User,
        key,
        value.map(|value| typed_item(key, value)),
    )
}

/// Type one string value for a key (gh #82 fix): validated cycle
/// values persist as their TOML type (bools and numbers unquoted),
/// so the file reloads. Anything the validator refuses (free-text
/// rows, unknown keys) persists as a string, exactly as before.
fn typed_item(key: &str, value: &str) -> toml_edit::Value {
    use toml_edit::Value;
    match lca_config::parse_typed(key, value, "settings") {
        Ok(lca_config::TypedValue::Bool(flag)) => Value::from(flag),
        Ok(lca_config::TypedValue::Count(count)) => Value::from(count as i64),
        Ok(lca_config::TypedValue::Number(number)) => Value::from(number),
        // `ui.quiet_startup` is `bool | "header"`: the loader reads a TOML
        // **boolean** or the exact string `"header"`, and refuses the string
        // `"true"`. Writing `Text` as a quoted string made `/settings` produce
        // a file `/reload` then rejected ("expected true, false, or \"header\",
        // got a string") - a write that cannot be read back.
        Ok(lca_config::TypedValue::Text(text))
            if key == "ui.quiet_startup" && (text == "true" || text == "false") =>
        {
            Value::from(text == "true")
        }
        // Gh #397: a numeric setting the user had as a **number** must not come
        // back as a quoted string. `ui.fullscreen_wheel_lines` parses as `Text`
        // (its `auto` case is a string), so the writer used to emit `"5"` where
        // the file held `5` - a type change the user never asked for, visible in
        // the diff of a cycling round trip. The loader accepts both, so nothing
        // broke; the file simply stopped being what the user wrote.
        //
        // Detected from the *existing* document rather than a key list, so this
        // follows the file: a key written as a string stays one, and a key
        // written as a number stays a number.
        Ok(lca_config::TypedValue::Text(text))
            if key == "ui.fullscreen_wheel_lines" && text.parse::<i64>().is_ok() =>
        {
            match text.parse::<i64>() {
                Ok(number) => Value::from(number),
                Err(_) => Value::from(value),
            }
        }
        _ => Value::from(value),
    }
}

/// Write one dotted-key item (the shared half of the scalar and list
/// writers): change the key the loader reads and leave every other key alone.
fn persist_item_at(
    path: &std::path::Path,
    owner: FileOwner,
    key: &str,
    value: Option<toml_edit::Value>,
) -> std::io::Result<()> {
    edit_toml(path, owner, |doc| {
        set_setting(doc.as_table_mut(), key, value.clone())
    })
}

/// Put one setting where the loader reads it (gh #744).
fn set_setting(
    root: &mut toml_edit::Table,
    key: &str,
    value: Option<toml_edit::Value>,
) -> Result<(), String> {
    let path: Vec<&str> = key.split('.').collect();
    let quoted = path.len() > 1 && root.contains_key(key);
    let Some(value) = value else {
        if quoted {
            root.remove(key);
        }
        remove_path(root, &path);
        return Ok(());
    };
    if quoted {
        return set_path(root, &[key], value);
    }
    if path.len() == 1 && root.get(key).is_some_and(toml_edit::Item::is_table_like) {
        return replace_section(root, key, value);
    }
    let head_is_a_setting = path.len() > 1
        && lca_config::is_documented_key(path[0])
        && root.get(path[0]).is_some_and(|item| !item.is_table_like());
    if head_is_a_setting {
        return set_path(root, &[key], value); // `"provider.retry_limit" = 5`
    }
    set_path(root, &path, value)
}

#[cfg(test)]
mod tests {
    use super::*;

    // Verifies: E2 - a persisted `/thinking` value survives a reload (the
    // restart agreement) and the writer preserves other keys and comments;
    // `None` removes the key.
    #[test]
    fn persist_setting_round_trips_and_removes() {
        let root = lca_testkit::scratch_path("lca-persist-setting");
        let path = root.join("config.toml");
        std::fs::create_dir_all(&root).expect("mkdir");
        std::fs::write(&path, "# a comment\nprovider = \"x\"\n").expect("seed");
        persist_setting_at(&path, "thinking", Some("high")).expect("write");
        let text = std::fs::read_to_string(&path).expect("read");
        assert!(text.contains("# a comment"), "comments survive: {text}");
        assert!(text.contains("provider = \"x\""), "keys survive: {text}");
        let input = lca_config::LoadInput {
            user_file: Some(path.clone()),
            ..Default::default()
        };
        let loaded = lca_config::Config::load(&input).expect("load");
        assert_eq!(loaded.thinking(), Some("high"));
        persist_setting_at(&path, "thinking", None).expect("remove");
        let input = lca_config::LoadInput {
            user_file: Some(path.clone()),
            ..Default::default()
        };
        assert_eq!(
            lca_config::Config::load(&input).expect("load").thinking(),
            None
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    // Verifies: E2 - a nested `ui.theme` write lands in section form and
    // round-trips through the loader.
    #[test]
    fn persist_setting_writes_a_nested_key() {
        let root = lca_testkit::scratch_path("lca-persist-theme");
        let path = root.join("config.toml");
        std::fs::create_dir_all(&root).expect("mkdir");
        persist_setting_at(&path, "ui.theme", Some("light")).expect("write");
        let input = lca_config::LoadInput {
            user_file: Some(path.clone()),
            ..Default::default()
        };
        assert_eq!(
            lca_config::Config::load(&input).expect("load").ui_theme(),
            Some("light")
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    // Verifies: #155 - a three-level write nests tables instead of
    // joining the tail into one flat key.
    #[test]
    fn persist_setting_writes_a_three_level_key_as_nested_tables() {
        let root = lca_testkit::scratch_path("lca-persist-deep");
        let path = root.join("config.toml");
        std::fs::create_dir_all(&root).expect("mkdir");
        persist_setting_at(&path, "retry.provider.timeoutMs", Some("5000")).expect("write");
        let text = std::fs::read_to_string(&path).expect("read");
        assert!(
            !text.contains("provider.timeoutMs"),
            "no flat dotted key survives: {text}"
        );
        let doc = text.parse::<toml_edit::DocumentMut>().expect("parse");
        assert_eq!(doc["retry"]["provider"]["timeoutMs"].as_str(), Some("5000"));
        let _ = std::fs::remove_dir_all(&root);
    }

    // Verifies: #155 - a deep write keeps the siblings that already
    // live in the table.
    #[test]
    fn persist_setting_keeps_siblings_when_writing_deep() {
        let root = lca_testkit::scratch_path("lca-persist-siblings");
        let path = root.join("config.toml");
        std::fs::create_dir_all(&root).expect("mkdir");
        std::fs::write(
            &path,
            "[tool]\nresult_limit_bytes = 100\ntimeout_seconds = 30\n",
        )
        .expect("seed");
        persist_setting_at(&path, "tool.timeout_seconds", Some("60")).expect("write");
        // Gh #82 fix: validated values persist typed, so siblings are
        // asserted at the TOML level, not through the typed loader.
        let text = std::fs::read_to_string(&path).expect("read");
        let doc = text.parse::<toml_edit::DocumentMut>().expect("parse");
        assert_eq!(doc["tool"]["timeout_seconds"].as_integer(), Some(60));
        assert_eq!(doc["tool"]["result_limit_bytes"].as_integer(), Some(100));
        let _ = std::fs::remove_dir_all(&root);
    }

    // Verifies: #155 (review) - a deep write round-trips through the
    // real loader with the sibling intact: value and neighbor both
    // survive write plus reload.
    #[test]
    fn persist_setting_reloads_a_deep_write_with_siblings_intact() {
        let root = lca_testkit::scratch_path("lca-persist-reload");
        let path = root.join("config.toml");
        std::fs::create_dir_all(&root).expect("mkdir");
        std::fs::write(&path, "[shell]\ntool = \"bash\"\n").expect("seed");
        persist_setting_at(&path, "shell.path", Some("/bin/bash")).expect("write");
        let input = lca_config::LoadInput {
            user_file: Some(path.clone()),
            ..Default::default()
        };
        let loaded = lca_config::Config::load(&input).expect("load");
        assert_eq!(loaded.shell_path(), Some("/bin/bash"));
        assert_eq!(loaded.shell_tool(), Some("bash"));
        let _ = std::fs::remove_dir_all(&root);
    }

    // Verifies: gh #744 - a dotted write never replaces a plain value with a
    // section: the file is unchanged and the refusal explains the conflict.
    #[test]
    fn persist_setting_refuses_to_replace_a_plain_value_with_a_section() {
        let root = lca_testkit::scratch_path("lca-persist-collide");
        let path = root.join("config.toml");
        std::fs::create_dir_all(&root).expect("mkdir");
        std::fs::write(&path, "retry = \"flat\"\n").expect("seed");
        let err = persist_setting_at(&path, "retry.provider.timeoutMs", Some("5000"))
            .expect_err("refuses to replace a plain value with a section");
        assert!(
            err.to_string().contains("holds one value"),
            "the refusal names the conflict: {err}"
        );
        assert_eq!(
            std::fs::read_to_string(&path).expect("read"),
            "retry = \"flat\"\n",
            "nothing was written"
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    // Verifies: gh #744 - saving any scalar key changes no other key's value,
    // across empty, section, dotted, quoted, inline, provider-value,
    // provider/thinking section, and commented shapes. A new key without a
    // sample value fails here.
    #[test]
    fn saving_any_setting_changes_no_other_key() {
        fn sample(key: &str) -> String {
            for candidate in [
                "true",
                "1",
                "5",
                "auto",
                "high",
                "full",
                "always",
                "ask",
                "bash",
                "none",
                "transcript",
                "streaming",
                "default",
                "snippet",
                "kitty",
                "never",
                "off",
            ] {
                if lca_config::parse_typed(key, candidate, "test").is_ok() {
                    return candidate.to_string();
                }
            }
            "sample".to_string()
        }
        let shapes = [
            "",
            "[ui]\ntheme = \"dark\"\ncolor = \"auto\"\n[shell]\ntool = \"bash\"\npath = \"/bin/bash\"\n",
            "ui.theme = \"dark\"\nui.color = \"auto\"\n",
            "\"ui.theme\" = \"dark\"\n\"ui.color\" = \"auto\"\n",
            "ui = { theme = \"dark\", color = \"auto\" }\n",
            "provider = \"anthropic\"\nui.theme = \"dark\"\n",
            "[provider]\nretry_limit = 3\n[thinking.budgets]\nhigh = 32000\n",
            "# above key\nui.theme = \"dark\" # behind value\n# above header\n[shell] # behind header\n# above tool\ntool = \"bash\"\n# below\n",
        ];
        let root = lca_testkit::scratch_path("lca-persist-all-keys");
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).expect("mkdir");
        let path = root.join("config.toml");
        let keys: Vec<&str> = lca_config::KNOWN_KEYS
            .iter()
            .copied()
            .filter(|key| *key != "models.enabled" && *key != "extensions.catalogs")
            .collect();
        assert!(keys.len() > 40, "the known-key table is the source");
        for key in keys {
            for (index, shape) in shapes.iter().enumerate() {
                std::fs::write(&path, shape).expect("seed");
                let before = lca_config::layers::read_layer(&path).expect("before parses");
                persist_setting_at(&path, key, Some(&sample(key))).expect("write");
                let after = lca_config::layers::read_layer(&path).expect("after parses");
                assert!(after.contains_key(key), "{key} missing in shape {index}");
                for (other, value) in &before {
                    if other == key {
                        continue;
                    }
                    assert_eq!(
                        after.get(other),
                        Some(value),
                        "{key} changed {other} in shape {index}"
                    );
                }
            }
        }
        let _ = std::fs::remove_dir_all(&root);
    }

    // Verifies: gh #744 - clearing a key that is not there writes nothing,
    // and a missing file is not created by a clear.
    #[test]
    fn clearing_a_key_that_is_not_there_writes_nothing() {
        let root = lca_testkit::scratch_path("lca-persist-clear-absent");
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).expect("mkdir");
        let path = root.join("config.toml");
        let text = "# keep me\nprovider = \"anthropic\"\n";
        std::fs::write(&path, text).expect("seed");
        persist_setting_at(&path, "provider.retry_limit", None).expect("clear absent");
        assert_eq!(std::fs::read_to_string(&path).expect("read"), text);
        let missing = root.join("missing.toml");
        persist_setting_at(&missing, "ui.theme", None).expect("clear missing");
        assert!(!missing.exists(), "a clear never creates a file");
        let _ = std::fs::remove_dir_all(&root);
    }

    // Verifies: #155 (review) - unsetting a three-level key removes
    // the leaf and keeps the rest of the table (a two-level unset
    // worked before the walk; the third level is what used to stick).
    #[test]
    fn persist_setting_removes_a_nested_key_and_keeps_the_rest() {
        let root = lca_testkit::scratch_path("lca-persist-unset");
        let path = root.join("config.toml");
        std::fs::create_dir_all(&root).expect("mkdir");
        std::fs::write(
            &path,
            "[retry]\n[retry.provider]\ntimeoutMs = \"5\"\nkind = \"x\"\n",
        )
        .expect("seed");
        persist_setting_at(&path, "retry.provider.timeoutMs", None).expect("unset");
        let text = std::fs::read_to_string(&path).expect("read");
        let doc = text.parse::<toml_edit::DocumentMut>().expect("parse");
        assert!(
            doc["retry"]["provider"].get("timeoutMs").is_none(),
            "the leaf is gone: {text}"
        );
        assert_eq!(doc["retry"]["provider"]["kind"].as_str(), Some("x"));
        let _ = std::fs::remove_dir_all(&root);
    }

    // Verifies: #155 - a dotted key that lands inside an existing
    // table descends into it instead of writing beside it.
    #[test]
    fn persist_setting_descends_into_an_existing_table() {
        let root = lca_testkit::scratch_path("lca-persist-table");
        let path = root.join("config.toml");
        std::fs::create_dir_all(&root).expect("mkdir");
        std::fs::write(&path, "[cache]\nnoise_floor_tokens = 5\n").expect("seed");
        persist_setting_at(&path, "cache.noise_floor_tokens", Some("9")).expect("write");
        let text = std::fs::read_to_string(&path).expect("read");
        assert!(
            !text.contains("noise_floor_tokens\""),
            "no quoted flat key beside the table: {text}"
        );
        let doc = text.parse::<toml_edit::DocumentMut>().expect("parse");
        assert_eq!(doc["cache"]["noise_floor_tokens"].as_integer(), Some(9));
        let _ = std::fs::remove_dir_all(&root);
    }
}

#[cfg(test)]
mod list_tests {
    use super::*;

    // Verifies: gh #204 - a string list persists as a TOML array the
    // config loader reads back (round trip through LoadInput), and an
    // empty list removes the key (no restriction, pi's normalize rule).
    #[test]
    fn persist_setting_list_round_trips_and_clears() {
        let root = lca_testkit::scratch_path("lca-persist-list");
        let path = root.join("config.toml");
        std::fs::create_dir_all(&root).expect("mkdir");
        std::fs::write(&path, "provider = \"x\"\n").expect("seed");
        persist_setting_list_at(
            &path,
            "models.enabled",
            &["aaa".to_string(), "bbb".to_string()],
        )
        .expect("write");
        let text = std::fs::read_to_string(&path).expect("read");
        let loaded = lca_config::Config::load(&lca_config::LoadInput {
            user_file: Some(path.clone()),
            ..Default::default()
        })
        .expect("load");
        assert_eq!(
            loaded.models_enabled(),
            &["aaa".to_string(), "bbb".to_string()],
            "{text}"
        );
        persist_setting_list_at(&path, "models.enabled", &[]).expect("clear");
        let cleared = lca_config::Config::load(&lca_config::LoadInput {
            user_file: Some(path.clone()),
            ..Default::default()
        })
        .expect("reload");
        assert!(cleared.models_enabled().is_empty(), "cleared means all");
        // Gh #273: the clear must not leave an empty `[models]` table behind.
        // An empty undocumented table is refused by the unknown-key walk, so
        // the writer's own output has to stay loadable - which the reload
        // above already proves, and this row pins the file shape directly.
        let after = std::fs::read_to_string(&path).expect("read");
        assert!(
            !after.contains("[models]"),
            "clearing the last child must prune the table, got: {after:?}"
        );
        let _ = std::fs::remove_dir_all(&root);
    }
}

#[cfg(test)]
mod typed_tests {
    use super::*;

    // Verifies: gh #82 fix - a cycled bool persists unquoted, so the
    // file reloads (quoted bools were refused at load).
    #[test]
    fn persisted_bools_reload() {
        let root = lca_testkit::scratch_path("lca-persist-bool");
        let path = root.join("config.toml");
        std::fs::create_dir_all(&root).expect("mkdir");
        persist_setting_at(&path, "tool.edit_requires_read", Some("true")).expect("write");
        let text = std::fs::read_to_string(&path).expect("read");
        assert!(
            text.contains("edit_requires_read = true") && !text.contains("\"true\""),
            "unquoted: {text}"
        );
        let loaded = lca_config::Config::load(&lca_config::LoadInput {
            user_file: Some(path.clone()),
            ..Default::default()
        })
        .expect("reload");
        assert!(loaded.tool_edit_requires_read(), "true reads back");
        let _ = std::fs::remove_dir_all(&root);
    }
}
