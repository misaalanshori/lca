//! GitHub #677: an untrusted project's `.lca` readers are gated by trust -
//! `.lca/extensions.toml` selection rules and `.lca/prompts` templates are
//! never read before `/trust`, `/config` ignores project overrides and refuses
//! project-scope writes, and project templates appear once trusted.
//!
//! Verifies: gh #677.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code: a panic here is a failed assertion.

fn read(rel: &str) -> String {
    let path = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join(rel);
    std::fs::read_to_string(&path).unwrap_or_else(|err| panic!("read {path:?}: {err}"))
}

fn production(rel: &str) -> String {
    let source = read(rel);
    match source.find("\n#[cfg(test)]\nmod tests {") {
        Some(at) => source[..at].to_string(),
        None => source,
    }
}

// Verifies: gh #677 - the selection query takes `trusted` and never opens
// `<project>/.lca/extensions.toml` when the project is untrusted; `skills_roots`
// passes the project's resolved trust state, so packaged skills are untouched
// while untrusted and project rules apply after `/trust` (global rules always
// apply).
#[test]
fn an_untrusted_project_extensions_toml_is_never_read_and_its_rules_do_not_apply() {
    let config = production("crates/lca-cli/src/ext/config.rs");
    assert!(
        config.contains("pub(crate) fn read_all_selections_scoped(")
            && config.contains("trusted: bool"),
        "read_all_selections_scoped accepts the resolved trust state"
    );
    let scope_fn = config
        .find("pub(crate) fn scope_selections(")
        .expect("scope_selections exists");
    let scope_tail = &config[scope_fn..];
    let scope_end = scope_tail
        .find("\n}\n")
        .expect("scope_selections body ends");
    let scope_body = &scope_tail[..scope_end];
    assert!(
        scope_body.contains("trusted: bool"),
        "scope_selections carries trust"
    );
    assert!(
        scope_body.contains("lca_ui::ResourceScope::Project && trusted"),
        "project selection file is read only when project scope is trusted"
    );
    let project_read = scope_body
        .find("selection_path(project)")
        .expect("project selection path referenced");
    let gate = scope_body
        .find("lca_ui::ResourceScope::Project && trusted")
        .expect("trust gate exists");
    assert!(
        gate < project_read,
        "the trust gate precedes the project file read, not after it"
    );
    assert!(
        scope_body.contains("read_all_selections_scoped(\n    data: &std::path::Path,\n    project: &std::path::Path,\n    trusted: bool,")
            || config.contains("trusted: bool")
    );

    let secrets = production("crates/lca-cli/src/secrets.rs");
    assert!(
        secrets.contains("read_all_selections_scoped(&data_dir(), cwd, trusted)"),
        "skills_roots passes the resolved trust state into the selection query"
    );
    let load_start = secrets
        .find("pub(crate) fn skills_roots(")
        .expect("skills_roots exists");
    let load_tail = &secrets[load_start..];
    let call = load_tail
        .find("read_all_selections_scoped")
        .expect("skills_roots reads selections");
    assert!(
        load_tail[call..].contains("trusted)"),
        "the project's trust bit gates packaged-skill rules"
    );
    let hooks = production("crates/lca-cli/src/tui/hooks.rs");
    let trust_apply = hooks
        .find("trust_apply: {")
        .expect("trust_apply hook exists");
    let trust_tail = &hooks[trust_apply..];
    let next_hook = trust_tail
        .find("session_list: Some(")
        .expect("trust_apply hook ends before session_list");
    assert!(
        trust_tail[..next_hook].contains("refresh_live_agent_config()"),
        "a `/trust` answer refreshes the live agent config so selection rules take effect or revert"
    );
}

// Verifies: gh #677 - `/config`'s project scan ignores untrusted project
// selection rules (global rules still apply), and a Project-scope toggle in an
// untrusted folder is refused with the `/trust` remedy while Global-scope
// writes keep working.
#[test]
fn the_config_manager_ignores_untrusted_project_rules_and_refuses_project_writes() {
    let resources = production("crates/lca-cli/src/tui/resources.rs");
    let scan = resources.find("fn scan_scope(").expect("scan_scope exists");
    let scan_tail = &resources[scan..];
    let scan_end = scan_tail.find("\nfn selection_map(").expect("scan ends");
    let scan_body = &scan_tail[..scan_end];
    assert!(
        scan_body.contains("selection_map(scope, data, cwd, trusted)"),
        "scan_scope asks for the trust-gated selection map"
    );
    let map = resources
        .find("fn selection_map(")
        .expect("selection_map exists");
    let map_tail = &resources[map..];
    let map_end = map_tail
        .find("\nfn ")
        .or_else(|| map_tail.find("\n/// "))
        .expect("selection_map ends");
    assert!(
        map_tail[..map_end].contains("trusted: bool")
            && map_tail[..map_end].contains("scope_selections(scope, data, cwd, trusted)"),
        "selection_map threads trust into the shared selection query"
    );

    let config = production("crates/lca-cli/src/ext/config.rs");
    let persist = config
        .find("pub(crate) fn persist_resource_rule(")
        .expect("persist_resource_rule exists");
    let persist_tail = &config[persist..];
    assert!(
        persist_tail.contains("trusted: bool"),
        "persist_resource_rule accepts the project's trust state"
    );
    let refusal = persist_tail
        .find("ResourceScope::Project")
        .expect("project scope is checked");
    assert!(
        persist_tail.contains("run /trust")
            && persist_tail
                .find("run /trust")
                .is_some_and(|at| at > refusal),
        "an untrusted Project write refuses and names `/trust`"
    );
    assert!(
        persist_tail.contains("return Err("),
        "the refusal returns before choosing/writing a file"
    );
    // Gh #744: the scope match now yields the path and the file owner together.
    let file_select = persist_tail
        .find("let (path, owner) = match write.scope")
        .expect("write path selection");
    assert!(
        refusal < file_select,
        "the project write refusal runs before path selection/write"
    );

    let hooks = production("crates/lca-cli/src/tui/hooks.rs");
    let persist_hook = hooks
        .find("persist_resource_rule: {")
        .expect("persist hook exists");
    let persist_tail = &hooks[persist_hook..];
    assert!(
        persist_tail.contains("ui.is_trusted()"),
        "the live host hook passes the trust answer at write time"
    );
}

// Verifies: gh #677 - prompt template collection skips `<project>/.lca/prompts`
// unless the project is trusted, while `~/.lca/prompts` still loads; the host
// hook and startup read the live trust answer so after `/trust` project
// templates appear and override user templates.
#[test]
fn an_untrusted_project_prompts_directory_is_not_read_and_appears_after_trust() {
    let tools = production("crates/lca-tools/src/prompts.rs");
    let roots = tools
        .find("pub struct PromptRoots {")
        .expect("PromptRoots exists");
    let roots_end = tools[roots..].find("\n}\n").expect("PromptRoots body ends");
    assert!(
        tools[roots..roots + roots_end].contains("project_trusted: bool"),
        "PromptRoots carries the project trust bit"
    );
    let collect = tools.find("pub fn collect(").expect("collect exists");
    let collect_tail = &tools[collect..];
    let project_read = collect_tail
        .find("roots.project.join(\".lca/prompts\")")
        .expect("project templates read");
    assert!(
        collect_tail[..project_read].contains("roots.project_trusted"),
        "the trust gate precedes the project templates read"
    );

    let secrets = production("crates/lca-cli/src/secrets.rs");
    assert!(
        secrets.contains("pub(crate) fn prompt_roots(") && secrets.contains("trusted: bool"),
        "prompt_roots accepts the resolved trust state"
    );
    assert!(
        secrets.contains("project_trusted: trusted"),
        "prompt_roots carries trust into PromptRoots"
    );
    let hooks = production("crates/lca-cli/src/tui/hooks.rs");
    let hook = hooks
        .find("prompt_templates: {")
        .expect("prompt_templates hook exists");
    let hook_tail = &hooks[hook..];
    assert!(
        hook_tail.contains("ui.is_trusted()") || hook_tail.contains("is_trusted()"),
        "the live prompt_templates hook reads the current trust answer"
    );
    let startup = production("crates/lca-cli/src/tui/startup.rs");
    assert!(
        startup.contains("crate::prompt_roots(cwd, trusted)"),
        "startup counts trusted project templates only"
    );
}
