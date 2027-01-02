//! Sectioned system-prompt assembly (gh #43, #68, #74; RM-015's core).
//!
//! The pure assembly and file discovery moved to `lca_core::prompt` (gh #690)
//! so the embedding SDK can build the same prompt without the binary. This
//! file keeps the CLI's flag/skill/MCP wrapper and re-exports every moved
//! item, so no caller changes.

pub use lca_core::prompt::PromptOptions;
#[allow(unused_imports)] // the moved surface stays reachable through this module
pub use lca_core::prompt::{
    AppendInstruction, ContextFile, PromptFiles, PromptInputs, civil_date, compose_system_prompt,
    context_sources, effective_tools, load_prompt_files, system_prompt,
};

/// [`system_prompt`] with the CLI's flags, skill roots and MCP section.
///
/// The prompt used to hardcode `lca_core::BUILTIN_TOOLS`, so `--no-tools` told
/// the model about eight tools the request did not declare -- the prompt
/// actively contradicting the declaration in the same request. The caller now
/// passes what the run actually offers, resolved from the registry by the same
/// predicate the request's declaration uses ([`crate::invoke::effective_tools`]),
/// so there is one resolution rather than a second filter that can drift.
pub fn agent_system_prompt_for(
    cwd: &std::path::Path,
    model_id: &str,
    flags: &crate::CliFlags,
    trusted: bool,
    tool_names: &[&str],
) -> Result<String, String> {
    let data = crate::data_dir();
    let roots = crate::skills_roots(cwd, flags, trusted);
    let mcp = lca_mcp::config::load_entries(&data, cwd, trusted);
    let mcp_servers = lca_mcp::manager::servers_section(&mcp.entries);
    system_prompt(&PromptOptions {
        data_dir: &data,
        cwd,
        model: model_id,
        platform: std::env::consts::OS,
        trusted,
        no_context_files: flags.no_context_files,
        system_file: flags.system_prompt.as_deref(),
        append_file: flags.append_system_prompt.as_deref(),
        skills: &roots,
        tools: tool_names,
        mcp_servers: mcp_servers.as_deref(),
    })
}

#[cfg(test)]
mod wrapper_tests {
    use super::*;

    // Verifies: gh #130 acceptance - an edited skill description appears
    // the next time the system prompt builds (what `/reload` triggers):
    // collection reads disk every time, nothing caches it.
    #[test]
    fn an_edited_skill_description_appears_on_rebuild() {
        let root = lca_testkit::scratch_path("prompt-reload-skill");
        let _ = std::fs::remove_dir_all(&root);
        let cwd = root.join("project");
        std::fs::create_dir_all(&cwd).expect("mkdir");
        let dir = cwd.join(".lca/skills/demo");
        std::fs::create_dir_all(&dir).expect("mkdir");
        let skill = dir.join("SKILL.md");
        std::fs::write(&skill, "description: first words\n---\nBody.\n").expect("write");
        let flags = crate::CliFlags::default();
        let before = agent_system_prompt_for(&cwd, "m", &flags, true, lca_core::BUILTIN_TOOLS)
            .expect("build");
        assert!(before.contains("first words"), "v1 catalogued:\n{before}");
        std::fs::write(&skill, "description: second thoughts\n---\nBody.\n").expect("edit");
        let after = agent_system_prompt_for(&cwd, "m", &flags, true, lca_core::BUILTIN_TOOLS)
            .expect("rebuild");
        assert!(
            after.contains("second thoughts") && !after.contains("first words"),
            "v2 replaces v1:\n{after}"
        );
        let _ = std::fs::remove_dir_all(&root);
    }
}
