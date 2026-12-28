//! Gh #752: every `/settings` row must be read by production code.

use super::SETTINGS_ROWS;

/// Keys whose accessor in `lca-config` has another name.
const ACCESSORS: &[(&str, &str)] = &[("ui.thinking", "thinking_visibility")];

/// The root of the workspace, so a unit test can read every production source.
fn workspace_root() -> std::path::PathBuf {
    std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(std::path::Path::parent)
        .expect("workspace root")
        .to_path_buf()
}

fn collected_rs(dir: &std::path::Path, out: &mut Vec<std::path::PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            if path.file_name().and_then(|name| name.to_str()) == Some("tests") {
                continue;
            }
            collected_rs(&path, out);
        } else if path.extension().and_then(|ext| ext.to_str()) == Some("rs") {
            out.push(path);
        }
    }
}

/// Production sources: every `.rs` under `crates/*/src` and `extensions/*/src`,
/// minus the config/test crates, test files, and the module that exists to say
/// a setting is unread. Comment lines are dropped, and so is everything from
/// the first `#[cfg(test)]` whose next line opens a `mod ... {` block.
fn production_sources() -> Vec<(std::path::PathBuf, String)> {
    let root = workspace_root();
    let mut files = Vec::new();
    for top in ["crates", "extensions"] {
        let base = root.join(top);
        let Ok(entries) = std::fs::read_dir(&base) else {
            continue;
        };
        for entry in entries.flatten() {
            let crate_dir = entry.path();
            let name = crate_dir
                .file_name()
                .and_then(|name| name.to_str())
                .unwrap_or("");
            if name == "lca-config" || name == "lca-testkit" {
                continue;
            }
            collected_rs(&crate_dir.join("src"), &mut files);
        }
    }
    files.retain(|path| {
        let text = path.to_string_lossy().replace('\\', "/");
        let file = path
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or("");
        !(file == "tests.rs"
            || file.ends_with("_tests.rs")
            || text.ends_with("crates/lca-cli/src/settings_notes.rs"))
    });
    files
        .into_iter()
        .map(|path| {
            let text = std::fs::read_to_string(&path).unwrap_or_default();
            let lines: Vec<&str> = text.lines().collect();
            let mut kept = Vec::with_capacity(lines.len());
            let mut i = 0;
            while i < lines.len() {
                let line = lines[i];
                if line.trim_start().starts_with("//") {
                    i += 1;
                    continue;
                }
                if line.trim() == "#[cfg(test)]"
                    && lines.get(i + 1).is_some_and(|next| {
                        next.trim_start().starts_with("mod ") && next.contains('{')
                    })
                {
                    break;
                }
                kept.push(line);
                i += 1;
            }
            (path, kept.join("\n"))
        })
        .collect()
}

fn rows_without_a_reader(rows: &[(&str, &str, &[&str])]) -> Vec<String> {
    let values = std::fs::read_to_string(workspace_root().join("crates/lca-config/src/values.rs"))
        .unwrap_or_default();
    let sources = production_sources();
    let mut missing = Vec::new();
    for (_, key, _) in rows {
        let accessor = ACCESSORS
            .iter()
            .find(|(candidate, _)| candidate == key)
            .map(|(_, accessor)| *accessor)
            .map(str::to_string)
            .unwrap_or_else(|| key.replace('.', "_"));
        let declared = values.contains(&format!("pub fn {accessor}("));
        let called = sources
            .iter()
            .any(|(_, text)| text.contains(&format!(".{accessor}(")));
        if !declared || !called {
            missing.push((*key).to_string());
        }
    }
    missing
}

// Verifies: gh #752 - every settings row has a production reader.
#[test]
fn every_settings_row_has_a_production_reader() {
    assert_eq!(rows_without_a_reader(SETTINGS_ROWS), Vec::<String>::new());
}

// Verifies: gh #752 - a row whose accessor has no caller is named.
#[test]
fn a_row_that_nothing_reads_is_reported() {
    let mut rows = SETTINGS_ROWS.to_vec();
    rows.push(("Data & Updates", "cache.warming", &["off", "idle"]));
    let missing = rows_without_a_reader(&rows);
    assert_eq!(missing, vec!["cache.warming".to_string()]);
}

// Verifies: gh #752 - no settings key is offered twice.
#[test]
fn no_key_is_offered_twice() {
    let mut seen = std::collections::BTreeSet::new();
    for (_, key, _) in SETTINGS_ROWS {
        assert!(seen.insert(*key), "{key} is offered twice");
    }
}
