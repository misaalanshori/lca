//! The four command actions and their write/rollback plan.

use std::collections::BTreeSet;

use crate::fetch::{self, RepoRef};
use crate::manifest::{self, Installed, PluginRef};
use crate::mcp;
use crate::{
    Dialogs, Fetcher, FileStore, MAX_CATALOGS, MCP_PATH, PRIVATE_SCOPE, REGISTRY_PATH, SKILLS_DIR,
    USAGE, WORKSPACE_SCOPE,
};

/// Run one command argument (`add`, `list`, `install`, `remove`).
pub fn execute(
    fs: &mut dyn FileStore,
    fetcher: &mut dyn Fetcher,
    dialogs: &mut dyn Dialogs,
    argument: &str,
) -> String {
    let trimmed = argument.trim();
    if trimmed.is_empty() {
        return USAGE.to_string();
    }
    let (action, rest) = trimmed
        .split_once(char::is_whitespace)
        .map_or((trimmed, ""), |(action, rest)| (action, rest.trim()));
    let result = match action {
        "add" => add(fs, fetcher, rest),
        "list" => list(fs),
        "install" => install(fs, fetcher, dialogs, rest),
        "remove" => remove(fs, rest),
        other => Err(format!("unknown action `{other}`; {USAGE}")),
    };
    match result {
        Ok(text) => text,
        Err(reason) => format!("claude-plugins: {reason}"),
    }
}

fn add(
    fs: &mut dyn FileStore,
    fetcher: &mut dyn Fetcher,
    argument: &str,
) -> Result<String, String> {
    if argument.is_empty() {
        return Err(format!("`add` needs a repository URL; {USAGE}"));
    }
    let repo = RepoRef::parse(argument)?;
    let catalog = fetch::fetch_catalog(fetcher, &repo)?;
    let mut registry = manifest::load(fs)?;
    let updated = if let Some(existing) = registry
        .catalogs
        .iter_mut()
        .find(|existing| existing.url == catalog.url)
    {
        *existing = catalog.clone();
        true
    } else {
        if registry.catalogs.len() >= MAX_CATALOGS {
            return Err(format!(
                "already {} registered catalogs, the {MAX_CATALOGS}-catalog cap; remove one before adding another",
                registry.catalogs.len()
            ));
        }
        registry.catalogs.push(catalog.clone());
        false
    };
    let encoded = manifest::encode(&registry)?;
    apply_changes(
        fs,
        &[(
            PRIVATE_SCOPE.to_string(),
            REGISTRY_PATH.to_string(),
            Some(encoded),
        )],
    )?;
    let names: Vec<&str> = catalog
        .plugins
        .iter()
        .map(|plugin| plugin.name.as_str())
        .collect();
    let listed = if names.is_empty() {
        "no plugins".to_string()
    } else {
        names.join(", ")
    };
    Ok(format!(
        "{} catalog `{}` (branch {}): {} plugin(s): {listed}",
        if updated { "updated" } else { "added" },
        catalog.url,
        catalog.branch,
        catalog.plugins.len()
    ))
}

fn list(fs: &mut dyn FileStore) -> Result<String, String> {
    let registry = manifest::load(fs)?;
    if registry.catalogs.is_empty() && registry.installed.is_empty() {
        return Ok(
            "no Claude plugin catalogs registered; add one with /claude-plugins add <github-url>"
                .to_string(),
        );
    }
    let installed: BTreeSet<&str> = registry
        .installed
        .iter()
        .map(|record| record.plugin.as_str())
        .collect();
    let mut lines = Vec::new();
    if registry.catalogs.is_empty() {
        lines.push("Claude plugin catalogs: none".to_string());
    } else {
        lines.push("Claude plugin catalogs:".to_string());
        for catalog in &registry.catalogs {
            lines.push(format!("  {} (branch {})", catalog.url, catalog.branch));
            if catalog.plugins.is_empty() {
                lines.push("    (no plugins)".to_string());
            }
            for plugin in &catalog.plugins {
                let state = if installed.contains(plugin.name.as_str()) {
                    "installed"
                } else {
                    "available"
                };
                let version = if plugin.version.is_empty() {
                    String::new()
                } else {
                    format!(" v{}", plugin.version)
                };
                let description = if plugin.description.is_empty() {
                    String::new()
                } else {
                    format!(" — {}", plugin.description)
                };
                lines.push(format!(
                    "    - {} [{state}] {}{version}{description}",
                    plugin.name, plugin.source
                ));
            }
        }
    }
    if !registry.installed.is_empty() {
        lines.push("Installed plugins:".to_string());
        for record in &registry.installed {
            lines.push(format!(
                "  - {} from {} ({} skill(s): {}, {} MCP server(s): {})",
                record.plugin,
                record.catalog,
                record.skills.len(),
                join_or_none(&record.skills),
                record.mcp_servers.len(),
                join_or_none(&record.mcp_servers)
            ));
        }
    }
    Ok(lines.join("\n"))
}

fn join_or_none(items: &[String]) -> String {
    if items.is_empty() {
        "none".to_string()
    } else {
        items.join(", ")
    }
}

fn install(
    fs: &mut dyn FileStore,
    fetcher: &mut dyn Fetcher,
    dialogs: &mut dyn Dialogs,
    argument: &str,
) -> Result<String, String> {
    if argument.is_empty() {
        return Err(format!("`install` needs a plugin name; {USAGE}"));
    }
    let plugin_name = argument;
    let mut registry = manifest::load(fs)?;
    if registry
        .installed
        .iter()
        .any(|record| record.plugin == plugin_name)
    {
        return Err(format!(
            "plugin `{plugin_name}` is already installed; remove it first with /claude-plugins remove {plugin_name}"
        ));
    }
    let catalog = registry
        .catalogs
        .iter()
        .find(|catalog| {
            catalog
                .plugins
                .iter()
                .any(|plugin| plugin.name == plugin_name)
        })
        .cloned()
        .ok_or_else(|| {
            format!(
                "plugin `{plugin_name}` is not in any registered catalog; run /claude-plugins add <github-url> and /claude-plugins list"
            )
        })?;
    let plugin: PluginRef = catalog
        .plugins
        .iter()
        .find(|plugin| plugin.name == plugin_name)
        .cloned()
        .ok_or_else(|| format!("plugin `{plugin_name}` is missing from its catalog"))?;
    let repo = RepoRef::parse(&catalog.url)
        .map_err(|err| format!("registered catalog `{}` is invalid: {err}", catalog.url))?;
    let package = fetch::fetch_plugin(fetcher, &repo, &catalog.branch, &plugin)?;

    let mut skill_targets: Vec<(String, Vec<u8>)> = Vec::new();
    for skill in &package.skills {
        let path = format!("{SKILLS_DIR}/{plugin_name}-{}/SKILL.md", skill.name);
        if fs.read(WORKSPACE_SCOPE, &path)?.is_some() {
            return Err(format!(
                "refusing to overwrite existing skill file `{path}`; remove it or the plugin that owns it first"
            ));
        }
        skill_targets.push((path, skill.bytes.clone()));
    }
    let additions: Vec<(String, serde_json::Value)> = package
        .mcp_servers
        .iter()
        .map(|(server, entry)| (format!("{plugin_name}-{server}"), entry.clone()))
        .collect();
    let existing_mcp = if additions.is_empty() {
        None
    } else {
        let existing = fs.read(WORKSPACE_SCOPE, MCP_PATH)?;
        Some(match existing {
            Some(bytes) => Some(
                String::from_utf8(bytes)
                    .map_err(|_| "existing `.lca/mcp.json` is not valid UTF-8".to_string())?,
            ),
            None => None,
        })
    };
    let new_mcp = if additions.is_empty() {
        None
    } else {
        let existing_text = existing_mcp.as_ref().and_then(|value| value.as_deref());
        let existing_names = mcp::server_names(existing_text)?;
        for (name, _) in &additions {
            if existing_names.contains(name) {
                return Err(format!(
                    "refusing to overwrite existing MCP server `{name}` in `.lca/mcp.json`; remove or rename it first"
                ));
            }
        }
        Some(mcp::merge(existing_text, &additions)?)
    };

    let preview = install_preview(plugin_name, &catalog.url, &package, &additions);
    if !dialogs.confirm(&format!("Install Claude plugin: '{plugin_name}'"), &preview) {
        return Ok("install cancelled; nothing written".to_string());
    }

    let skill_paths: Vec<String> = skill_targets.iter().map(|(path, _)| path.clone()).collect();
    let skill_names: Vec<String> = package
        .skills
        .iter()
        .map(|skill| skill.name.clone())
        .collect();
    let mcp_names: Vec<String> = additions.iter().map(|(name, _)| name.clone()).collect();
    registry.installed.push(Installed {
        plugin: plugin_name.to_string(),
        catalog: catalog.url.clone(),
        skills: skill_names.clone(),
        skill_paths,
        mcp_servers: mcp_names.clone(),
    });
    let encoded = manifest::encode(&registry)?;
    let mut changes = Vec::new();
    for (path, bytes) in skill_targets {
        changes.push((WORKSPACE_SCOPE.to_string(), path, Some(bytes)));
    }
    if let Some(text) = new_mcp {
        changes.push((
            WORKSPACE_SCOPE.to_string(),
            MCP_PATH.to_string(),
            Some(text.into_bytes()),
        ));
    }
    changes.push((
        PRIVATE_SCOPE.to_string(),
        REGISTRY_PATH.to_string(),
        Some(encoded),
    ));
    apply_changes(fs, &changes)?;
    Ok(format!(
        "installed plugin `{plugin_name}`: {} skill(s) ({}), {} MCP server(s) ({}); project files are read when this folder is trusted",
        skill_names.len(),
        join_or_none(&skill_names),
        mcp_names.len(),
        join_or_none(&mcp_names)
    ))
}

fn install_preview(
    plugin_name: &str,
    catalog_url: &str,
    package: &fetch::PluginPackage,
    additions: &[(String, serde_json::Value)],
) -> String {
    let skill_names: Vec<&str> = package
        .skills
        .iter()
        .map(|skill| skill.name.as_str())
        .collect();
    let mut lines = vec![
        format!("Plugin: {plugin_name} (catalog {catalog_url})"),
        String::new(),
        "Contains:".to_string(),
        format!(
            "• {} skill(s): {}",
            package.skills.len(),
            if skill_names.is_empty() {
                "none".to_string()
            } else {
                skill_names.join(", ")
            }
        ),
    ];
    if additions.is_empty() {
        lines.push("• 0 MCP servers".to_string());
    } else {
        lines.push(format!("• {} MCP server(s):", additions.len()));
        for (name, entry) in additions {
            if entry.get("command").is_some() {
                lines.push(format!(
                    "  - {name} (command: {})",
                    fetch::command_line(entry)
                ));
            } else {
                let url = entry
                    .get("url")
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or("?");
                lines.push(format!("  - {name} (url: {url})"));
            }
        }
    }
    lines.push(String::new());
    lines.push(
        "Only skills (`SKILL.md`) and MCP servers (`.mcp.json`) are installed; hooks, commands and agents are not.".to_string(),
    );
    lines.push(
        "Files go to `.lca/skills/` and `.lca/mcp.json`; LCA reads them when this folder is trusted."
            .to_string(),
    );
    lines.push("Proceed with installation? [y/N]".to_string());
    lines.join("\n")
}

fn remove(fs: &mut dyn FileStore, argument: &str) -> Result<String, String> {
    if argument.is_empty() {
        return Err(format!("`remove` needs a plugin name; {USAGE}"));
    }
    let plugin_name = argument;
    let mut registry = manifest::load(fs)?;
    let index = registry
        .installed
        .iter()
        .position(|record| record.plugin == plugin_name)
        .ok_or_else(|| format!("plugin `{plugin_name}` is not installed"))?;
    let record = registry.installed[index].clone();
    let expected_paths: Vec<String> = record
        .skills
        .iter()
        .map(|skill| {
            fetch::validate_simple_name("skill", skill)?;
            Ok(format!("{SKILLS_DIR}/{plugin_name}-{skill}/SKILL.md"))
        })
        .collect::<Result<Vec<_>, String>>()?;
    let expected_set: BTreeSet<&str> = expected_paths.iter().map(String::as_str).collect();
    for path in &record.skill_paths {
        if !expected_set.contains(path.as_str()) {
            return Err(format!(
                "installed manifest lists unsafe or unexpected skill path `{path}`; refusing to remove anything"
            ));
        }
    }
    if record.skill_paths.len() != expected_paths.len() && !record.skill_paths.is_empty() {
        return Err(
            "installed manifest's skill paths disagree with its skill list; refusing to remove anything"
                .to_string(),
        );
    }
    for name in &record.mcp_servers {
        fetch::validate_simple_name("MCP server", name)?;
    }
    let mut changes = Vec::new();
    for path in &expected_paths {
        changes.push((WORKSPACE_SCOPE.to_string(), path.clone(), None));
    }
    let removed_mcp = if record.mcp_servers.is_empty() {
        0
    } else {
        let existing = fs.read(WORKSPACE_SCOPE, MCP_PATH)?;
        let existing_text = match existing {
            Some(bytes) => Some(
                String::from_utf8(bytes)
                    .map_err(|_| "existing `.lca/mcp.json` is not valid UTF-8".to_string())?,
            ),
            None => None,
        };
        let names: BTreeSet<String> = record.mcp_servers.iter().cloned().collect();
        let before = mcp::server_names(existing_text.as_deref())?;
        let present = names.intersection(&before).count();
        let updated = mcp::remove(existing_text.as_deref(), &names)?;
        if let (Some(old), Some(new)) = (existing_text.as_deref(), updated.as_deref())
            && old != new
        {
            changes.push((
                WORKSPACE_SCOPE.to_string(),
                MCP_PATH.to_string(),
                Some(new.as_bytes().to_vec()),
            ));
        }
        present
    };
    registry.installed.remove(index);
    let encoded = manifest::encode(&registry)?;
    changes.push((
        PRIVATE_SCOPE.to_string(),
        REGISTRY_PATH.to_string(),
        Some(encoded),
    ));
    apply_changes(fs, &changes)?;
    Ok(format!(
        "removed plugin `{plugin_name}`: deleted {} skill file(s) ({}), removed {removed_mcp} MCP server(s) ({})",
        expected_paths.len(),
        join_or_none(&record.skills),
        join_or_none(&record.mcp_servers)
    ))
}

/// Apply a set of file writes/deletes, snapshotting first and rolling back on
/// the first failure so a failed install/remove leaves nothing partial behind.
fn apply_changes(
    fs: &mut dyn FileStore,
    changes: &[(String, String, Option<Vec<u8>>)],
) -> Result<(), String> {
    let mut seen = BTreeSet::new();
    for (scope, path, _) in changes {
        if !seen.insert((scope.clone(), path.clone())) {
            return Err(format!(
                "internal write plan names `{path}` twice; refusing to write"
            ));
        }
    }
    let mut snapshots: Vec<Option<Vec<u8>>> = Vec::new();
    for (scope, path, _) in changes {
        let existing = fs
            .read(scope, path)
            .map_err(|err| format!("reading `{path}` before writing: {err}"))?;
        snapshots.push(existing);
    }
    for (index, ((scope, path, bytes), snapshot)) in
        changes.iter().zip(snapshots.iter()).enumerate()
    {
        let result = match bytes {
            Some(new) => fs
                .write(scope, path, new)
                .map_err(|err| format!("writing `{path}`: {err}")),
            None => {
                if snapshot.is_some() {
                    fs.delete(scope, path)
                        .map_err(|err| format!("deleting `{path}`: {err}"))
                } else {
                    Ok(())
                }
            }
        };
        if let Err(err) = result {
            let mut failures = Vec::new();
            for undo in (0..=index).rev() {
                let (scope, path, _) = &changes[undo];
                let restored = match &snapshots[undo] {
                    Some(old) => fs.write(scope, path, old),
                    None => fs.delete(scope, path),
                };
                if let Err(rollback) = restored {
                    failures.push(format!("`{path}`: {rollback}"));
                }
            }
            if failures.is_empty() {
                return Err(format!("{err}; rolled back the earlier changes"));
            }
            return Err(format!(
                "{err}; rollback failed for {}",
                failures.join("; ")
            ));
        }
    }
    Ok(())
}
