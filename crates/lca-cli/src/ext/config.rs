//! Package resource selection (gh #59, gh #397): `.lca/extensions.toml`
//! and the global `~/.lca/extensions.toml` read/write shape plus the `ext
//! config` show/set seam. `ext.rs` keeps the subcommand and dispatch.

use super::not_installed;
use lca_registry::InstallTree;

/// One package's resource selection file (gh #59): project-scoped
/// `.lca/extensions.toml`, `[extensions."<name>"] resources = [...]`.
/// Missing file, missing package, or malformed TOML all mean
/// unfiltered (an optional file must not break discovery).
fn selection_path(project: &std::path::Path) -> std::path::PathBuf {
    project.join(".lca").join("extensions.toml")
}

/// The global-scope selection file (gh #397): `~/.lca/extensions.toml`, the
/// same `[extensions."<name>"] resources` shape as the project file. The
/// `/config` resource manager writes here in its global scope; the project
/// file overrides one package's rules wholesale when it names that package.
pub(crate) fn user_selection_path(data: &std::path::Path) -> std::path::PathBuf {
    data.join("extensions.toml")
}

/// The raw rule strings for `name` in one selection file, or empty when
/// unfiltered.
fn read_selection_at(path: &std::path::Path, name: &str) -> Vec<String> {
    let text = std::fs::read_to_string(path).unwrap_or_default();
    if text.trim().is_empty() {
        return Vec::new();
    }
    text.parse::<toml::Value>()
        .ok()
        .and_then(|value| {
            value
                .get("extensions")?
                .get(name)?
                .get("resources")?
                .as_array()
                .cloned()
        })
        .map(|items| {
            items
                .iter()
                .filter_map(|item| item.as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default()
}

/// The raw rule strings for `name` in the project file, or empty when
/// unfiltered.
pub(crate) fn read_selection(project: &std::path::Path, name: &str) -> Vec<String> {
    read_selection_at(&selection_path(project), name)
}

/// Every package's raw rule strings in one selection file.
fn read_all_selections_at(
    path: &std::path::Path,
) -> std::collections::BTreeMap<String, Vec<String>> {
    let text = std::fs::read_to_string(path).unwrap_or_default();
    if text.trim().is_empty() {
        return Default::default();
    }
    text.parse::<toml::Value>()
        .ok()
        .and_then(|value| value.get("extensions")?.as_table().cloned())
        .map(|tables| {
            tables
                .into_iter()
                .filter_map(|(name, table)| {
                    table.get("resources")?.as_array().cloned().map(|items| {
                        (
                            name,
                            items
                                .iter()
                                .filter_map(|item| item.as_str().map(str::to_string))
                                .collect(),
                        )
                    })
                })
                .collect()
        })
        .unwrap_or_default()
}

/// Every package's effective rule strings for a project (gh #397): the
/// global file first, then the project file overrides any package it names.
/// This is the map the skill roots builder parses into selections.
///
/// Gh #677: the project file is read only while the project is trusted. An
/// untrusted project's `.lca/extensions.toml` is never opened - only the
/// user's global rules apply (FR-PERM-9).
pub(crate) fn read_all_selections_scoped(
    data: &std::path::Path,
    project: &std::path::Path,
    trusted: bool,
) -> std::collections::BTreeMap<String, Vec<String>> {
    scope_selections(lca_ui::ResourceScope::Project, data, project, trusted)
}

/// The effective per-package rule map one `/config` scope sees (gh #397): the
/// global file alone in global scope or in an untrusted project scope, or
/// the project file layered over it per package in a trusted project scope.
pub(crate) fn scope_selections(
    scope: lca_ui::ResourceScope,
    data: &std::path::Path,
    project: &std::path::Path,
    trusted: bool,
) -> std::collections::BTreeMap<String, Vec<String>> {
    let mut selections = read_all_selections_at(&user_selection_path(data));
    if scope == lca_ui::ResourceScope::Project && trusted {
        selections.extend(read_all_selections_at(&selection_path(project)));
    }
    selections
}

/// Write one package's resource rule list into one selection file without
/// replacing any other key (gh #744). The file is edited atomically through
/// [`crate::toml_file`], and a file that cannot be read or parsed is left
/// untouched with the reason. Rules are validated by the one shared parser
/// before anything is written.
pub(crate) fn write_selection_rules(
    path: &std::path::Path,
    owner: crate::toml_file::FileOwner,
    name: &str,
    filters: &[String],
) -> Result<(), String> {
    lca_tools::skills::parse_resource_selection(filters).map_err(|err| err.to_string())?;
    let array: toml_edit::Value = toml_edit::Value::Array(filters.iter().collect());
    crate::toml_file::edit_toml(path, owner, |doc| {
        crate::toml_file::set_path(
            doc.as_table_mut(),
            &["extensions", name, "resources"],
            array.clone(),
        )
    })
    .map_err(|err| err.to_string())
}

/// One line for each selection file that exists and cannot be used.
pub(crate) fn selection_warnings(
    data: &std::path::Path,
    project: &std::path::Path,
    trusted: bool,
) -> Vec<String> {
    let mut out = Vec::new();
    let user = user_selection_path(data);
    if let Some(line) = selection_warning(&user) {
        out.push(line);
    }
    if trusted
        && !crate::project_ext::project_file_is_the_user_file(project, data, "extensions.toml")
        && let Some(line) = selection_warning(&selection_path(project))
    {
        out.push(line);
    }
    out
}

fn selection_warning(path: &std::path::Path) -> Option<String> {
    let first = |err: &dyn std::fmt::Display| {
        err.to_string()
            .lines()
            .next()
            .unwrap_or_default()
            .to_string()
    };
    let text = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return None,
        Err(err) => {
            return Some(format!(
                "{} cannot be used, so every extension loads all of its resources: {}",
                path.display(),
                first(&err)
            ));
        }
    };
    if text.trim().is_empty() {
        return None;
    }
    match text.parse::<toml::Value>() {
        Ok(toml::Value::Table(_)) => None,
        Ok(_) => Some(format!(
            "{} cannot be used, so every extension loads all of its resources: not a TOML table",
            path.display()
        )),
        Err(err) => Some(format!(
            "{} cannot be used, so every extension loads all of its resources: {}",
            path.display(),
            first(&err)
        )),
    }
}

/// Replace one target rule and return the package's new rule list: any
/// previous rule for the same target (`+`/`-`/`!` text after the sigil) is
/// dropped before the new rule is appended.
fn set_rule_at(
    path: &std::path::Path,
    owner: crate::toml_file::FileOwner,
    name: &str,
    target: &str,
    rule: &str,
) -> Result<(), String> {
    let mut rules = read_selection_at(path, name);
    rules.retain(|existing| {
        existing
            .strip_prefix(['+', '-', '!'])
            .unwrap_or(existing.as_str())
            != target
    });
    rules.push(rule.to_string());
    write_selection_rules(path, owner, name, &rules)
}

/// Toggle one packaged resource in the owning scope's selection file (gh
/// #397): synthesize `-<path>` (or `+<path>` when enabling) using the existing
/// `+`/`-`/`!` rule vocabulary, replacing a rule for the same target rather
/// than accumulating duplicates. The UI hands over the scope and target.
///
/// Gh #677: a Project-scope write into an untrusted folder is refused before
/// any file path is chosen; the user is told to trust the folder first. Global
/// writes stay available in every trust state.
pub(crate) fn persist_resource_rule(
    data: &std::path::Path,
    project: &std::path::Path,
    trusted: bool,
    write: &lca_ui::ResourceRuleWrite,
) -> Result<(), String> {
    if write.scope == lca_ui::ResourceScope::Project && !trusted {
        return Err(
            "project resource rules are not loaded because this folder is not trusted - run /trust first"
                .to_string(),
        );
    }
    let (path, owner) = match write.scope {
        lca_ui::ResourceScope::Global => {
            (user_selection_path(data), crate::toml_file::FileOwner::User)
        }
        lca_ui::ResourceScope::Project => (
            selection_path(project),
            crate::toml_file::FileOwner::Project,
        ),
    };
    set_rule_at(&path, owner, &write.package, &write.path, &write.rule)
}

/// Show or set one installed package's resource selection (gh #59):
/// the working directory owns the project scope. Unknown packages
/// refuse like the other project-scoped commands do.
pub(crate) fn config(tree: &InstallTree, name: &str, filters: &[String]) -> i32 {
    let cwd = match std::env::current_dir() {
        Ok(cwd) => cwd,
        Err(err) => {
            eprintln!("error: cannot read the working directory: {err}");
            return crate::exit::INTERNAL;
        }
    };
    match tree.entry(name) {
        Ok(Some(_)) => {}
        Ok(None) => {
            not_installed(tree, name);
            return crate::exit::USAGE;
        }
        Err(err) => {
            eprintln!("error: {err}");
            return crate::exit::INTERNAL;
        }
    }
    config_in(&cwd, name, filters)
}

/// Show (`filters` empty) or replace (`filters` given) one package's
/// resource selection, validating rules before anything is written.
/// The testable core of [`ExtCmd::Config`]: the project is injected.
pub(crate) fn config_in(project: &std::path::Path, name: &str, filters: &[String]) -> i32 {
    if filters.is_empty() {
        match read_selection(project, name) {
            rules if rules.is_empty() => {
                println!("{name}: no selection (everything loads)")
            }
            rules => {
                println!("{name} resource selection:");
                for rule in rules {
                    println!("  {rule}");
                }
            }
        }
        return crate::exit::OK;
    }
    if let Err(err) = lca_tools::skills::parse_resource_selection(filters) {
        eprintln!("error: {err}");
        return crate::exit::USAGE;
    }
    let path = selection_path(project);
    match write_selection_rules(&path, crate::toml_file::FileOwner::Project, name, filters) {
        Ok(()) => {
            println!(
                "{name}: {} resource rule{} set",
                filters.len(),
                if filters.len() == 1 { "" } else { "s" }
            );
            crate::exit::OK
        }
        Err(err) => {
            eprintln!("error: {err}");
            crate::exit::INTERNAL
        }
    }
}
