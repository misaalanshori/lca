//! `/config`'s host half (gh #397 slice 3): the resource inventory grouped by
//! owning package and scope, and the rule writer that goes through the shared
//! selection parser.
//!
//! The interface never touches the filesystem: it reads [`lca_ui::ConfigData`]
//! and hands back a [`lca_ui::ResourceRuleWrite`]. Everything here is a pure
//! read (the scan) or the one atomic selection-file write.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use lca_ui::{ConfigData, ResourceKind, ResourceRow, ResourceScope, ScopeResources};

use super::Ui;

impl Ui {
    /// Snapshot the current `/config` rows for both scopes.
    pub(super) fn config_resources(&self) -> ConfigData {
        let disabled: BTreeSet<String> = crate::lock(&self.grants)
            .disabled_extensions(&self.cwd)
            .into_iter()
            .collect();
        config_data(&self.data, &self.cwd, self.is_trusted(), &disabled)
    }
}

/// Scan the resource trees for both scopes. `data` is `~/.lca`, `cwd` is the
/// project root, `trusted` gates the project's contributions (FR-PERM-9), and
/// `disabled` is the project's disabled extension names (FR-PROV-9).
pub(crate) fn config_data(
    data: &Path,
    cwd: &Path,
    trusted: bool,
    disabled: &BTreeSet<String>,
) -> ConfigData {
    ConfigData {
        global: scan_scope(ResourceScope::Global, data, cwd, trusted, disabled),
        project: scan_scope(ResourceScope::Project, data, cwd, trusted, disabled),
    }
}

fn scan_scope(
    scope: ResourceScope,
    data: &Path,
    cwd: &Path,
    trusted: bool,
    disabled: &BTreeSet<String>,
) -> ScopeResources {
    let selections = selection_map(scope, data, cwd, trusted);
    let mut rows = Vec::new();
    let mut banner = None;
    match scope {
        ResourceScope::Global => {
            builtin_rows(&mut rows, disabled);
            top_level_rows(&mut rows, data, data, "User", true, disabled);
            package_rows(&mut rows, data, &selections);
        }
        ResourceScope::Project => {
            if !trusted {
                // Reuse the #634 copy verbatim rather than a second warning.
                banner = Some(lca_tools::skills::UNTRUSTED_NOTICE.to_string());
            }
            top_level_rows(
                &mut rows,
                &cwd.join(".lca"),
                cwd,
                "Project",
                trusted,
                disabled,
            );
            // Installed packages stay global files, but this scope filters them
            // through the project's overrides and writes project rules.
            package_rows_scope(&mut rows, data, &selections, scope);
        }
    }
    ScopeResources { rows, banner }
}

/// The effective rule map for one scope: global alone, or project layered over
/// global per package when the project is trusted (gh #677).
fn selection_map(
    scope: ResourceScope,
    data: &Path,
    cwd: &Path,
    trusted: bool,
) -> BTreeMap<String, Vec<String>> {
    crate::ext::scope_selections(scope, data, cwd, trusted)
}

/// First-party built-in resources (the set that ships in the binary).
fn builtin_rows(rows: &mut Vec<ResourceRow>, disabled: &BTreeSet<String>) {
    for theme in lca_ui::theme::THEMES {
        rows.push(ResourceRow {
            owner: "Built-in".to_string(),
            version: None,
            source: None,
            kind: ResourceKind::Theme,
            name: (*theme).to_string(),
            path: format!("themes/{theme}.toml"),
            enabled: true,
            pattern: None,
            packaged: false,
        });
    }
    for name in crate::ext::builtin_names() {
        rows.push(ResourceRow {
            owner: "Built-in".to_string(),
            version: None,
            source: None,
            kind: ResourceKind::Extension,
            name: name.to_string(),
            path: format!("extensions/{name}"),
            enabled: !disabled.contains(name),
            pattern: None,
            packaged: false,
        });
    }
}

/// Top-level files under one scope root (`~/.lca` or `<cwd>/.lca`).
fn top_level_rows(
    rows: &mut Vec<ResourceRow>,
    root: &Path,
    cwd: &Path,
    owner: &str,
    trusted: bool,
    disabled: &BTreeSet<String>,
) {
    let is_user = owner == "User";
    // Themes: `<root>/themes/*.toml`, pairs counted once by their bare name.
    for name in theme_names(&root.join("themes")) {
        rows.push(ResourceRow {
            owner: owner.to_string(),
            version: None,
            source: None,
            kind: ResourceKind::Theme,
            name: name.clone(),
            path: format!("themes/{name}.toml"),
            enabled: trusted,
            pattern: None,
            packaged: false,
        });
    }
    // Skills: `<root>/skills/<name>/SKILL.md`, named by the parent folder.
    for name in child_dirs(&root.join("skills")) {
        rows.push(ResourceRow {
            owner: owner.to_string(),
            version: None,
            source: None,
            kind: ResourceKind::Skill,
            name: name.clone(),
            path: format!("skills/{name}/SKILL.md"),
            enabled: trusted,
            pattern: None,
            packaged: false,
        });
    }
    // Prompts: `<root>/prompts/*.md`, named by the stem.
    for name in files_with_ext(&root.join("prompts"), "md") {
        rows.push(ResourceRow {
            owner: owner.to_string(),
            version: None,
            source: None,
            kind: ResourceKind::Prompt,
            name: name.clone(),
            path: format!("prompts/{name}.md"),
            enabled: trusted,
            pattern: None,
            packaged: false,
        });
    }
    // Extensions: installed bundles read from the lockfile in global scope;
    // project-local ones are the `.lca/extensions/<name>` directories.
    if is_user {
        if let Ok(entries) = lca_registry::InstallTree::new(root.join("extensions")).list() {
            for (name, _) in entries {
                rows.push(ResourceRow {
                    owner: owner.to_string(),
                    version: None,
                    source: None,
                    kind: ResourceKind::Extension,
                    name: name.clone(),
                    path: format!("extensions/{name}"),
                    enabled: !disabled.contains(&name),
                    pattern: None,
                    packaged: false,
                });
            }
        }
    } else {
        for name in project_extension_names(&root.join("extensions")) {
            rows.push(ResourceRow {
                owner: owner.to_string(),
                version: None,
                source: None,
                kind: ResourceKind::Extension,
                name: name.clone(),
                path: format!("extensions/{name}"),
                enabled: trusted && !disabled.contains(&name),
                pattern: None,
                packaged: false,
            });
        }
    }
    // MCP servers: read only when the scope may be read (global always; a
    // trusted project only).
    if is_user || trusted {
        let source = if is_user {
            lca_mcp::config::ServerSource::User
        } else {
            lca_mcp::config::ServerSource::Project
        };
        let _ = cwd;
        if let Ok(text) = std::fs::read_to_string(root.join("mcp.json")) {
            let parsed = lca_mcp::config::parse_mcp_json(&text, source);
            for server in parsed.servers {
                rows.push(ResourceRow {
                    owner: owner.to_string(),
                    version: None,
                    source: None,
                    kind: ResourceKind::Mcp,
                    name: server.name.clone(),
                    path: format!("mcp.json#{0}", server.name),
                    enabled: trusted,
                    pattern: None,
                    packaged: false,
                });
            }
        }
    }
}

fn package_rows(
    rows: &mut Vec<ResourceRow>,
    data: &Path,
    selections: &BTreeMap<String, Vec<String>>,
) {
    package_rows_scope(rows, data, selections, ResourceScope::Global);
}

/// One row per skill file inside every installed bundle, carrying its owner,
/// version and source. The selection map decides `enabled` and the pattern.
fn package_rows_scope(
    rows: &mut Vec<ResourceRow>,
    data: &Path,
    selections: &BTreeMap<String, Vec<String>>,
    _scope: ResourceScope,
) {
    let tree = lca_registry::InstallTree::new(data.join("extensions"));
    let Ok(entries) = tree.list() else {
        return;
    };
    for (name, entry) in entries {
        let rules = selections.get(&name);
        let selection =
            rules.and_then(|rules| lca_tools::skills::parse_resource_selection(rules).ok());
        for skill in child_dirs(
            &data
                .join("extensions")
                .join(&name)
                .join("resources")
                .join("skills"),
        ) {
            let path = format!("skills/{skill}/SKILL.md");
            let (enabled, pattern) = match &selection {
                Some(selection) => (
                    lca_tools::skills::resource_allowed(selection, &path),
                    lca_tools::skills::resource_hiding_rule(selection, &path),
                ),
                None => (true, None),
            };
            rows.push(ResourceRow {
                owner: name.clone(),
                version: Some(entry.version.clone()),
                source: Some(entry.source.clone()),
                kind: ResourceKind::Skill,
                name: skill,
                path,
                enabled,
                pattern,
                packaged: true,
            });
        }
    }
}

fn theme_names(dir: &Path) -> Vec<String> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut names: Vec<String> = entries
        .flatten()
        .filter_map(|entry| {
            let name = entry.file_name().to_string_lossy().into_owned();
            let stem = name.strip_suffix(".toml")?;
            let stem = stem
                .strip_suffix(".light")
                .or_else(|| stem.strip_suffix(".dark"))
                .unwrap_or(stem);
            (!stem.is_empty() && !lca_ui::theme::THEMES.contains(&stem)).then(|| stem.to_string())
        })
        .collect();
    names.sort();
    names.dedup();
    names
}

fn child_dirs(dir: &Path) -> Vec<String> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut names: Vec<String> = entries
        .flatten()
        .filter(|entry| entry.path().is_dir())
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    names
}

fn files_with_ext(dir: &Path, ext: &str) -> Vec<String> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut names: Vec<String> = entries
        .flatten()
        .filter(|entry| entry.path().is_file())
        .filter_map(|entry| {
            let path = entry.path();
            (path.extension().and_then(|found| found.to_str()) == Some(ext))
                .then(|| {
                    path.file_stem()
                        .map(|stem| stem.to_string_lossy().into_owned())
                })
                .flatten()
        })
        .collect();
    names.sort();
    names
}

/// Project-local extension directory names: each holds an `extension.toml`.
fn project_extension_names(dir: &Path) -> Vec<String> {
    child_dirs(dir)
        .into_iter()
        .filter(|name| dir.join(name).join("extension.toml").is_file())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use lca_ui::ResourceRuleWrite;

    fn root(tag: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "lca-config-manager-{tag}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|elapsed| elapsed.as_nanos())
                .unwrap_or(0)
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("mkdir");
        dir
    }

    fn plant_package(data: &Path) {
        let ext = data.join("extensions");
        let pkg = ext.join("demo-pack");
        std::fs::create_dir_all(pkg.join("resources/skills/demo")).expect("mkdir");
        std::fs::write(
            pkg.join("extension.toml"),
            "name = \"demo-pack\"\nversion = \"1.2.3\"\nabi = \"0.7\"\nworlds = []\nresources = [\"skills\"]\n",
        )
        .expect("manifest");
        std::fs::write(
            pkg.join("resources/skills/demo/SKILL.md"),
            "name: demo\n---\nbody\n",
        )
        .expect("skill");
        std::fs::write(
            ext.join("lockfile.json"),
            r#"{"version":1,"extensions":{"demo-pack":{"digest":"sha256:00","source":"local:demo","commit":"","grant_hash":"","version":"1.2.3","abi":"0.7"}}}"#,
        )
        .expect("lockfile");
    }

    // Verifies: gh #397 slice 3 - a packaged skill row carries its owning
    // package, version and source, and toggling it writes the synthesized
    // `-` rule into the project selection file (and flipping it back writes
    // `+`), which the next scan reads as the rule that hid the row.
    #[test]
    fn toggling_a_packaged_resource_writes_a_pattern_in_its_scope() {
        let dir = root("toggle");
        let data = dir.join("data");
        let project = dir.join("project");
        std::fs::create_dir_all(&data).expect("mkdir data");
        std::fs::create_dir_all(&project).expect("mkdir project");
        plant_package(&data);

        let before = config_data(&data, &project, true, &BTreeSet::new());
        let row = before
            .project
            .rows
            .iter()
            .find(|row| row.owner == "demo-pack")
            .expect("package row listed");
        assert_eq!(row.version.as_deref(), Some("1.2.3"));
        assert_eq!(row.source.as_deref(), Some("local:demo"));
        assert_eq!(row.path, "skills/demo/SKILL.md");
        assert!(row.enabled && row.packaged && row.pattern.is_none());

        crate::ext::persist_resource_rule(
            &data,
            &project,
            true,
            &ResourceRuleWrite {
                scope: ResourceScope::Project,
                package: row.owner.clone(),
                path: row.path.clone(),
                rule: row.rule_for(false),
            },
        )
        .expect("write");
        let file = project.join(".lca/extensions.toml");
        let text = std::fs::read_to_string(&file).expect("selection file written");
        assert!(
            text.contains("resources = [\"-skills/demo/SKILL.md\"]"),
            "the synthesized minus pattern is the file content:\n{text}"
        );

        let after = config_data(&data, &project, true, &BTreeSet::new());
        let hidden = after
            .project
            .rows
            .iter()
            .find(|row| row.owner == "demo-pack")
            .expect("package row still listed");
        assert!(!hidden.enabled, "the rule hid the resource");
        assert_eq!(
            hidden.pattern.as_deref(),
            Some("-skills/demo/SKILL.md"),
            "the row names the pattern that hid it"
        );

        crate::ext::persist_resource_rule(
            &data,
            &project,
            true,
            &ResourceRuleWrite {
                scope: ResourceScope::Project,
                package: hidden.owner.clone(),
                path: hidden.path.clone(),
                rule: hidden.rule_for(true),
            },
        )
        .expect("write on");
        let text = std::fs::read_to_string(&file).expect("read");
        assert!(
            text.contains("resources = [\"+skills/demo/SKILL.md\"]")
                && !text.contains("-skills/demo/SKILL.md"),
            "enabling replaces the rule for the same target with `+`:\n{text}"
        );
        let restored = config_data(&data, &project, true, &BTreeSet::new());
        assert!(
            restored
                .project
                .rows
                .iter()
                .find(|row| row.owner == "demo-pack")
                .is_some_and(|row| row.enabled && row.pattern.is_none()),
            "and the row is enabled again"
        );
    }

    // Verifies: gh #397 slice 3 - the global scope writes `~/.lca/extensions.toml`
    // while the project scope writes `.lca/extensions.toml`: the owning scope
    // names the file.
    #[test]
    fn a_global_toggle_writes_the_global_selection_file() {
        let dir = root("global");
        let data = dir.join("data");
        let project = dir.join("project");
        std::fs::create_dir_all(&data).expect("mkdir data");
        std::fs::create_dir_all(&project).expect("mkdir project");
        plant_package(&data);
        let row = config_data(&data, &project, true, &BTreeSet::new())
            .global
            .rows
            .into_iter()
            .find(|row| row.owner == "demo-pack")
            .expect("global package row");
        let rule = row.rule_for(false);
        crate::ext::persist_resource_rule(
            &data,
            &project,
            true,
            &ResourceRuleWrite {
                scope: ResourceScope::Global,
                package: row.owner,
                path: row.path,
                rule,
            },
        )
        .expect("write");
        let global = std::fs::read_to_string(data.join("extensions.toml")).expect("global written");
        assert!(
            global.contains("-skills/demo/SKILL.md"),
            "global scope wrote its own file:\n{global}"
        );
        assert!(
            !project.join(".lca/extensions.toml").exists(),
            "the project file stays untouched"
        );
    }

    // Verifies: gh #677 - an untrusted project's `.lca/extensions.toml` rule
    // is not shown or applied in `/config` (the banner stays), a Project-scope
    // toggle is refused naming `/trust` and writes nothing, while a Global
    // toggle still works and applies in both trust states.
    #[test]
    fn the_config_manager_ignores_untrusted_project_rules_and_refuses_project_writes() {
        let dir = root("untrusted");
        let data = dir.join("data");
        let project = dir.join("project");
        std::fs::create_dir_all(&data).expect("mkdir data");
        std::fs::create_dir_all(project.join(".lca")).expect("mkdir .lca");
        plant_package(&data);
        let file = project.join(".lca/extensions.toml");
        let planted = "[extensions.\"demo-pack\"]\nresources = [\"-skills/demo/SKILL.md\"]\n";
        std::fs::write(&file, planted).expect("project selection file");

        let untrusted = config_data(&data, &project, false, &BTreeSet::new());
        assert!(
            untrusted
                .project
                .banner
                .as_deref()
                .is_some_and(|banner| banner.contains("not trusted")),
            "the untrusted banner stays"
        );
        let row = untrusted
            .project
            .rows
            .iter()
            .find(|row| row.owner == "demo-pack")
            .expect("package row listed");
        assert!(
            row.enabled && row.pattern.is_none(),
            "the untrusted project override must not paint as an active rule"
        );

        let trusted = config_data(&data, &project, true, &BTreeSet::new());
        let row = trusted
            .project
            .rows
            .iter()
            .find(|row| row.owner == "demo-pack")
            .expect("package row listed");
        assert!(
            !row.enabled && row.pattern.as_deref() == Some("-skills/demo/SKILL.md"),
            "after trust the project rule applies"
        );

        let refused = crate::ext::persist_resource_rule(
            &data,
            &project,
            false,
            &ResourceRuleWrite {
                scope: ResourceScope::Project,
                package: "demo-pack".to_string(),
                path: "skills/demo/SKILL.md".to_string(),
                rule: "-skills/demo/SKILL.md".to_string(),
            },
        )
        .expect_err("untrusted project write refuses");
        assert!(
            refused.contains("/trust"),
            "the refusal names the remedy: {refused}"
        );
        assert_eq!(
            std::fs::read_to_string(&file).expect("project file"),
            planted,
            "the refused write left the project file untouched"
        );

        crate::ext::persist_resource_rule(
            &data,
            &project,
            false,
            &ResourceRuleWrite {
                scope: ResourceScope::Global,
                package: "demo-pack".to_string(),
                path: "skills/demo/SKILL.md".to_string(),
                rule: "-skills/demo/SKILL.md".to_string(),
            },
        )
        .expect("global write works while untrusted");
        let global = std::fs::read_to_string(data.join("extensions.toml")).expect("global file");
        assert!(global.contains("-skills/demo/SKILL.md"), "{global}");
        let untrusted = config_data(&data, &project, false, &BTreeSet::new());
        let row = untrusted
            .project
            .rows
            .iter()
            .find(|row| row.owner == "demo-pack")
            .expect("package row listed");
        assert!(
            !row.enabled && row.pattern.as_deref() == Some("-skills/demo/SKILL.md"),
            "global rule applies in an untrusted project scope too"
        );
    }
}
