//! The installed-plugins manifest stored in the extension's `private` scope.

use serde::{Deserialize, Serialize};

use crate::{FileStore, MAX_CATALOGS, MAX_MANIFEST_BYTES, PRIVATE_SCOPE, REGISTRY_PATH};

/// One registered catalog and the plugins it offered at registration time.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Catalog {
    /// Canonical catalog URL.
    pub url: String,
    /// The default branch the catalog was read from.
    pub branch: String,
    /// The marketplace's plugins, sorted by name.
    pub plugins: Vec<PluginRef>,
}

/// One plugin entry from `.claude-plugin/marketplace.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PluginRef {
    /// Plugin name.
    pub name: String,
    /// Relative path inside the catalog repository (`.` for the repository root).
    pub source: String,
    /// Description shown by `list`.
    #[serde(default)]
    pub description: String,
    /// Version string, when the marketplace supplied one.
    #[serde(default)]
    pub version: String,
}

/// One installed plugin's owned files and MCP entries.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Installed {
    /// Plugin name.
    pub plugin: String,
    /// Catalog URL the plugin came from.
    pub catalog: String,
    /// Extracted skill directory names.
    #[serde(default)]
    pub skills: Vec<String>,
    /// Exact workspace-relative skill files written by this plugin.
    #[serde(default)]
    pub skill_paths: Vec<String>,
    /// Exact MCP server names merged into `.lca/mcp.json`.
    #[serde(default)]
    pub mcp_servers: Vec<String>,
}

/// The manifest document.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Registry {
    /// Format version (`1`).
    #[serde(default = "current_version")]
    pub version: u32,
    /// Registered catalogs, in registration order.
    #[serde(default)]
    pub catalogs: Vec<Catalog>,
    /// Installed plugins, in install order.
    #[serde(default)]
    pub installed: Vec<Installed>,
}

fn current_version() -> u32 {
    1
}

impl Default for Registry {
    fn default() -> Self {
        Registry {
            version: current_version(),
            catalogs: Vec::new(),
            installed: Vec::new(),
        }
    }
}

/// Load the manifest; a missing file is an empty registry.
pub fn load(fs: &mut dyn FileStore) -> Result<Registry, String> {
    let Some(bytes) = fs.read(PRIVATE_SCOPE, REGISTRY_PATH)? else {
        return Ok(Registry::default());
    };
    if bytes.len() > MAX_MANIFEST_BYTES {
        return Err(format!(
            "installed plugin manifest `{REGISTRY_PATH}` exceeds the {MAX_MANIFEST_BYTES}-byte cap"
        ));
    }
    if bytes.is_empty() {
        return Ok(Registry::default());
    }
    let registry: Registry = serde_json::from_slice(&bytes).map_err(|err| {
        format!("installed plugin manifest `{REGISTRY_PATH}` is not valid JSON: {err}")
    })?;
    if registry.version != 1 {
        return Err(format!(
            "installed plugin manifest `{REGISTRY_PATH}` has unsupported version {} (expected 1)",
            registry.version
        ));
    }
    if registry.catalogs.len() > MAX_CATALOGS {
        return Err(format!(
            "installed plugin manifest `{REGISTRY_PATH}` lists {} catalogs, over the {MAX_CATALOGS}-catalog cap",
            registry.catalogs.len()
        ));
    }
    Ok(registry)
}

/// Serialize the manifest with a size cap check.
pub fn encode(registry: &Registry) -> Result<Vec<u8>, String> {
    let mut text = serde_json::to_string_pretty(registry)
        .map_err(|err| format!("cannot serialize the installed plugin manifest: {err}"))?;
    text.push('\n');
    if text.len() > MAX_MANIFEST_BYTES {
        return Err(format!(
            "installed plugin manifest would be {} bytes, over the {MAX_MANIFEST_BYTES}-byte cap",
            text.len()
        ));
    }
    Ok(text.into_bytes())
}
