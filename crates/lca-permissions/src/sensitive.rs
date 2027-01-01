//! Sensitive-name escalation (gh #215, gh #630): credential filenames whose
//! reads - and writes - prompt even in-workspace, amending FR-PERM-27's
//! fatigue cut. Matching reads the file name only (never the directory), with
//! the crate's own shell glob; exemptions win over patterns.
//!
//! The comparison is **case-insensitive** (gh #630). It used to be
//! byte-for-byte, so on Windows and macOS - where the filesystem is
//! case-insensitive, so `.ENV` *is* `.env` - `Path::file_name()` returned the
//! spelling the caller happened to use and `.ENV`, `ID_RSA` and `.Envrc` walked
//! past both the escalation and the in-workspace write gate. Which spelling
//! arrives depends on the model, on a glob, and on the user's own typing, so a
//! credential file's protection cannot depend on it. The cost is a prompt for a
//! file genuinely named `.ENV` on a case-sensitive filesystem, which is the
//! cheap direction.

use std::path::Path;

use crate::path_text::{components_on, plain_component};
use crate::rules::wildcard_match;

/// Safe templates that never escalate, even though they share the
/// `.env` shape (checked before every sensitive pattern).
const EXEMPTIONS: &[&str] = &[
    "*.env.example",
    "*.env.sample",
    "*.env.template",
    "*.env.dist",
];

/// Credential filename patterns (gh #215 §1).
const PATTERNS: &[&str] = &[
    "*.env",
    "*.env.*",
    ".envrc",
    "*.pem",
    "*.key",
    "*.pkcs12",
    "*.pfx",
    "*.p12",
    "id_rsa*",
    "id_ed25519*",
    "id_ecdsa*",
    "id_dsa*",
    "credentials.json",
    "service-account*.json",
    ".npmrc",
    ".pypirc",
    ".netrc",
];

/// Whether this path names a credential file: the file name matches a
/// sensitive pattern and no exemption, **compared case-insensitively**.
pub fn is_sensitive(path: &Path) -> bool {
    is_sensitive_on(path, cfg!(windows))
}

/// [`is_sensitive`] with the platform rule as a parameter (gh #760).
#[must_use]
pub fn is_sensitive_on(path: &Path, windows: bool) -> bool {
    let Some(name) = path.file_name() else {
        return false;
    };
    let name = plain_component(name, windows).to_ascii_lowercase();
    if EXEMPTIONS
        .iter()
        .any(|pattern| wildcard_match(pattern, &name))
    {
        return false;
    }
    PATTERNS
        .iter()
        .any(|pattern| wildcard_match(pattern, &name))
}

/// Whether `path` is a file below `workspace` that decides what LCA itself runs
/// in this project: its configuration, its MCP servers, or a project extension.
/// Both paths are resolved. Case does not count, as for credential names.
#[must_use]
pub fn is_project_control_file(path: &Path, workspace: &Path) -> bool {
    is_project_control_file_on(path, workspace, cfg!(windows))
}

/// [`is_project_control_file`] with the platform rule as a parameter (gh #760).
#[must_use]
pub fn is_project_control_file_on(path: &Path, workspace: &Path, windows: bool) -> bool {
    let Ok(rest) = path.strip_prefix(workspace) else {
        return false;
    };
    let parts: Vec<String> = components_on(rest, windows)
        .into_iter()
        .map(|part| part.to_ascii_lowercase())
        .collect();
    let Some(at) = parts.iter().position(|part| part == ".lca") else {
        return false;
    };
    let below: Vec<&str> = parts[at + 1..].iter().map(String::as_str).collect();
    matches!(
        below.as_slice(),
        ["config.toml" | "mcp.json" | "extensions.toml"]
            | ["extensions", _, "extension.toml" | "component.wasm"]
    )
}

/// Whether `path` is in a `.lca` folder below `workspace`: what LCA itself loads from a trusted
/// project (gh #760). Both paths are resolved. Any case counts, because `.LCA` is the same folder on macOS and Windows.
#[must_use]
pub fn is_project_settings(path: &Path, workspace: &Path) -> bool {
    is_project_settings_on(path, workspace, cfg!(windows))
}

/// [`is_project_settings`] with the platform rule as a parameter (gh #760).
#[must_use]
pub fn is_project_settings_on(path: &Path, workspace: &Path, windows: bool) -> bool {
    path.strip_prefix(workspace).is_ok_and(|rest| {
        components_on(rest, windows)
            .iter()
            .any(|part| part.eq_ignore_ascii_case(".lca"))
    })
}

#[cfg(test)]
mod tests {
    use super::{is_project_control_file, is_project_settings};
    use std::path::Path;

    // Verifies: gh #760 - the whole `.lca` folder below the workspace is
    // protected, in any case, and a workspace inside one is not.
    #[test]
    fn project_settings_covers_every_file_in_lca_below_the_workspace() {
        let workspace = Path::new("/ws");
        for path in [
            "/ws/.lca/config.toml",
            "/ws/.LCA/mcp.json",
            "/ws/src/.lca/kanban/board.json",
        ] {
            assert!(is_project_settings(Path::new(path), workspace), "{path}");
        }
        for path in [
            "/ws/src/main.rs",
            "/ws/.lca-notes",
            "/other/.lca/config.toml",
            "/.lca/config.toml",
        ] {
            assert!(!is_project_settings(Path::new(path), workspace), "{path}");
        }
        // A workspace that itself sits in a `.lca` folder is unaffected.
        assert!(!is_project_settings(
            Path::new("/home/u/.lca/extensions/x/file"),
            Path::new("/home/u/.lca/extensions/x")
        ));
    }

    // Verifies: gh #764 - only files that start programs or change configuration
    // are project control files; extension data and the rest of `.lca` are not.
    #[test]
    fn only_files_that_start_something_are_control_files() {
        let workspace = Path::new("/ws");
        for path in [
            "/ws/.lca/config.toml",
            "/ws/.lca/mcp.json",
            "/ws/.lca/extensions.toml",
            "/ws/.lca/extensions/demo/extension.toml",
            "/ws/.lca/extensions/demo/component.wasm",
            "/ws/.LCA/MCP.json",
            "/ws/sub/.lca/config.toml",
        ] {
            assert!(
                is_project_control_file(Path::new(path), workspace),
                "{path} decides what LCA runs"
            );
        }
        for path in [
            "/ws/.lca/kanban/board.json",
            "/ws/.lca/extensions/project-memory/MEMORY.md",
            "/ws/.lca/skills/demo/SKILL.md",
            "/ws/src/main.rs",
            "/other/.lca/config.toml",
        ] {
            assert!(
                !is_project_control_file(Path::new(path), workspace),
                "{path} is not a control file"
            );
        }
    }
}
