//! Ingest Claude Code plugin catalogs (gh #193): `add`, `list`, `install`, and
//! `remove` under one `command`-world leaf.
//!
//! The extension reads a catalog's `.claude-plugin/marketplace.json` over the
//! host's capability-gated `net` transport, extracts each selected plugin's
//! `skills/*/SKILL.md` into the project's `.lca/skills/<plugin>-<skill>/SKILL.md`
//! (LCA's native project skill source), and merges its `.mcp.json` servers into
//! `.lca/mcp.json` under names `<plugin>-<server>`. The installed-plugins
//! manifest lives in the extension's own `private` scope as
//! `installed_plugins.json`; the project-level files are read by LCA only in a
//! trusted folder, which is why the preview says so.
//!
//! Deviations from the issue's sketch (recorded in the report and
//! `docs/usage.md`): the manifest is under `~/.lca/private/claude-plugins/`
//! instead of `~/.lca/extensions/claude-plugins/` (the state directory is
//! outside every fs scope, so `private` is the sanctioned place); installed
//! files land in the project's `.lca/skills` and `.lca/mcp.json` rather than
//! user-global locations; only skills (`SKILL.md`, no companion files) and
//! `.mcp.json` servers are supported - hooks, commands and agents are not
//! fetched. No new crate is added; GitHub API/raw JSON is read with
//! `serde_json` and the host's `net`/`net-local` grant.
//!
//! # Bounds (named in every refusal)
//!
//! - fetched response: [`MAX_FETCH_BYTES`] (1 MiB); a skill file:
//!   [`MAX_SKILL_BYTES`] (256 KiB); the stored manifest: [`MAX_MANIFEST_BYTES`]
//!   (512 KiB);
//! - catalogs: [`MAX_CATALOGS`] (16), plugins per catalog:
//!   [`MAX_PLUGINS_PER_CATALOG`] (256), skills per plugin:
//!   [`MAX_SKILLS_PER_PLUGIN`] (64), MCP servers per plugin:
//!   [`MAX_MCP_SERVERS_PER_PLUGIN`] (32);
//! - names and paths: [`MAX_NAME_LEN`] (64), [`MAX_PATH_LEN`] (512).
//!
//! # Unsafe-code exemption
//!
//! The `wasm32` half carries generated `wit-bindgen` export shims; that module
//! holds the allowance.

#![deny(unsafe_code)]

mod fetch;
mod manifest;
mod mcp;
mod ops;

/// One fetched response body cap.
pub const MAX_FETCH_BYTES: usize = 1_048_576;
/// One skill file cap.
pub const MAX_SKILL_BYTES: usize = 262_144;
/// The stored installed-plugins manifest cap.
pub const MAX_MANIFEST_BYTES: usize = 524_288;
/// Most registered catalogs.
pub const MAX_CATALOGS: usize = 16;
/// Most plugins in one marketplace catalog.
pub const MAX_PLUGINS_PER_CATALOG: usize = 256;
/// Most skills in one plugin.
pub const MAX_SKILLS_PER_PLUGIN: usize = 64;
/// Most MCP servers in one plugin.
pub const MAX_MCP_SERVERS_PER_PLUGIN: usize = 32;
/// Longest plugin, skill, server, or generated MCP server name.
pub const MAX_NAME_LEN: usize = 64;
/// Longest repository-relative source or stored path.
pub const MAX_PATH_LEN: usize = 512;
/// Longest description kept from a catalog.
pub const MAX_DESCRIPTION_LEN: usize = 512;

/// The manifest this extension ships with.
pub const MANIFEST: &str = include_str!("../extension.toml");
/// The command leaf declared in `command-spec` (host namespaces it as
/// `claude-plugins.claude-plugins`; `/claude-plugins` is the documented alias).
pub const COMMAND_NAME: &str = "claude-plugins";
/// The argument hint shown by the interface.
pub const COMMAND_HINT: &str = "add <github-url> | list | install <plugin> | remove <plugin>";
/// The argument completion candidates.
pub const COMMAND_CANDIDATES: &[&str] = &["add", "list", "install", "remove"];
/// The project skill directory (workspace-relative).
pub const SKILLS_DIR: &str = ".lca/skills";
/// The project MCP configuration path (workspace-relative).
pub const MCP_PATH: &str = ".lca/mcp.json";
/// The private-scope file holding catalogs and install records.
pub const REGISTRY_PATH: &str = "installed_plugins.json";
/// The workspace scope name.
pub const WORKSPACE_SCOPE: &str = "workspace";
/// The extension's private scope name.
pub const PRIVATE_SCOPE: &str = "private";

/// The command's one-line usage.
pub const USAGE: &str =
    "usage: /claude-plugins add <github-url> | list | install <plugin> | remove <plugin>";

/// One host filesystem operation the extension uses.
pub trait FileStore {
    /// Read one file; `Ok(None)` when absent.
    fn read(&mut self, scope: &str, path: &str) -> Result<Option<Vec<u8>>, String>;
    /// Write one file, creating parents.
    fn write(&mut self, scope: &str, path: &str, bytes: &[u8]) -> Result<(), String>;
    /// Delete one file; absent is a no-op.
    fn delete(&mut self, scope: &str, path: &str) -> Result<(), String>;
}

/// One HTTP response as the fetcher returns it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FetchResponse {
    /// HTTP status code.
    pub status: u16,
    /// Response headers, lowercase names not required.
    pub headers: Vec<(String, String)>,
    /// Response body bytes.
    pub body: Vec<u8>,
}

/// The host network surface the extension uses.
pub trait Fetcher {
    /// Perform one `GET`; transport errors are returned as a string.
    fn get(&mut self, url: &str, headers: &[(String, String)]) -> Result<FetchResponse, String>;
}

/// The host dialog surface (headless answers `false`).
pub trait Dialogs {
    /// Ask a yes/no question on host chrome.
    fn confirm(&mut self, title: &str, message: &str) -> bool;
}

/// Run one command argument and return the text shown in the transcript.
///
/// Errors are returned with a `claude-plugins: ` prefix so every refusal names
/// the extension and what to do; a successful command returns its summary.
pub fn run(
    fs: &mut dyn FileStore,
    fetcher: &mut dyn Fetcher,
    dialogs: &mut dyn Dialogs,
    argument: &str,
) -> String {
    ops::execute(fs, fetcher, dialogs, argument)
}

#[cfg(target_arch = "wasm32")]
#[allow(unsafe_code)] // generated wit-bindgen export shims
mod wasm;
