//! The MCP subsystem (gh #53, gh #418): external MCP servers over stdio
//! and streamable HTTP, exposed as one tool suite.
//!
//! **This is a first-class internal subsystem, not an extension**
//! (ADR-0047, superseding ADR-0045). It lives in `crates/` with the rest of
//! the agent rather than in `extensions/`, because the extension boundary was
//! fiction in three ways: `lca-cli` carried it as a hard dependency, the host
//! owned its files and its permission prompting, and its WASM twin could not
//! serve the feature set it shipped (the `tool-catalog` world exports no
//! `net`, `oauth`, or `credentials`).
//!
//! What is preserved from the extension-bridge era, deliberately:
//!
//! - The **star topology**: one long-lived child per configured server,
//!   newline-delimited JSON-RPC over its stdio, and a single hop through
//!   streamable HTTP for remote ones.
//! - **Per-spawn permission prompts**. Spawning a server asks exactly as a
//!   model-requested command does, so a declined server never starts and the
//!   denial is recorded. Per-call arguments to an already-approved server do
//!   not re-ask.
//! - The **permission layer on every call**: every invocation runs through
//!   the turn's `tool_call`/`tool_result` hooks like any other tool.
//! - The **`!command` refusal**, which keeps shell syntax out of a tool name.
//!
//! Layout: this module is the protocol core and the domain types; `config` is
//! the `mcp.json` shape plus its file loading and persistence; `manager` is the
//! session lifecycle, grant assembly, `/mcp` action dispatch, and the
//! system-prompt section; `manager_modal` is the `/mcp` modal's row projection;
//! `native` is the `ExtensionDispatch` implementation the
//! host drives; `remote` is the streamable-HTTP and OAuth path; `session` is the
//! stdio session (one reader per server, the pending table, the pipe trait);
//! `wire` is the pure wire-protocol kit (SSE envelope, JSON-RPC classification,
//! base64).

mod cancel;
pub mod cli;
pub mod config;
mod era;

/// The crate's error, so a caller can tell a config refusal from a missing
/// server from an auth-required state without substring-matching prose
/// (gh #556).
///
/// **The copy is the contract.** MCP failures reach `/mcp`'s detail screen and
/// `lca mcp list`, so every variant renders *exactly* the sentence the
/// `String`-returning helpers produced: the migration replaced the carrier, not
/// the words. `Result<_, String>` still exists inside the crate for the protocol
/// helpers whose refusal is a raw JSON-RPC payload (a `serde_json` message is a
/// value, not an error class), and those re-enter this type at the public
/// boundary through [`McpError::Protocol`].
///
/// Hand-written rather than `thiserror::Error` because `lca-mcp` does not
/// depend on `thiserror` and this cycle may not add a dependency
/// (`Cargo.toml` is outside the file boundary); `lca-session` and
/// `lca-permissions` do use it, so the shape is the house's, only spelled out.
#[derive(Debug)]
#[non_exhaustive]
pub enum McpError {
    /// The configuration document or a field in it is refused.
    Config(String),
    /// A named server is not configured for the active scope.
    UnknownServer(String),
    /// The server refused the call until the user signs in again.
    AuthRequired(String),
    /// The wire protocol (JSON-RPC shape, SSE envelope) refused something.
    Protocol(String),
    /// The transport (a child's stdio, an HTTP hop) failed.
    Transport(String),
    /// A filesystem operation failed.
    Io(std::io::Error),
}

impl std::fmt::Display for McpError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            McpError::Config(message)
            | McpError::AuthRequired(message)
            | McpError::Protocol(message)
            | McpError::Transport(message) => f.write_str(message),
            McpError::UnknownServer(name) => write!(f, "unknown MCP server {name:?}"),
            McpError::Io(err) => write!(f, "{err}"),
        }
    }
}

impl std::error::Error for McpError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            McpError::Io(err) => Some(err),
            _ => None,
        }
    }
}

impl From<std::io::Error> for McpError {
    fn from(err: std::io::Error) -> Self {
        McpError::Io(err)
    }
}

impl From<String> for McpError {
    /// A refusal that arrived as prose from one of the crate's `String`-returning
    /// helpers. It is classified [`McpError::Protocol`] by default because that is
    /// the class those helpers speak (a JSON-RPC shape or an SSE envelope); a
    /// caller that knows better constructs the specific variant, and the public
    /// entry points below do exactly that for the classes they can tell apart.
    fn from(message: String) -> Self {
        McpError::Protocol(message)
    }
}

/// The crate's result alias, so `?` reaches every variant above.
///
/// Named `McpResult` rather than a bare `Result` (the issue's spelling): a
/// crate-root `Result` shadows `std`'s for every signature in this crate, so the
/// migration would have had to convert all 87 internal `Result<_, String>`
/// helpers in one commit before the crate compiled at all. Those helpers stay on
/// `String` where the refusal *is* the wire payload (see [`McpError`]); the
/// public boundary uses this alias, which is what a caller sees.
pub type McpResult<T> = std::result::Result<T, McpError>;

mod types;
pub use types::{
    HttpServerConfig, OAuthConfig, ServerConfig, StoredToken, is_transient_status,
    is_valid_server_name, merge_scopes, parse_servers, parse_www_authenticate, token_key,
};
pub mod manager;
/// The `/mcp` modal's write-model (gh #555: split from `manager` for the line
/// ceiling). Re-exported at the crate root like the manager's own types, because
/// that is the surface the host already consumes.
#[path = "manager_modal.rs"]
mod manager_modal;
mod manager_signin;
pub mod native;
pub mod oauth;
pub mod remote;
pub mod resources;
mod stdio_tail;
mod tool_call;
pub mod wire;
pub use manager::McpManager;
pub use manager_modal::{ModalServerDetail, ModalServerRow, ModalSnapshot, ModalToolRow};
pub use native::{McpBridge, ServerStateKind, ServerStatus, manifest_grants};
pub use oauth::{refresh, sign_in, sign_in_cancellable, via_copy};
pub use remote::TokenStore;
pub use resources::{
    LIST_RESOURCES_TOOL, LIST_TEMPLATES_TOOL, McpResource, McpResourceTemplate, READ_RESOURCE_TOOL,
    ResourceContent, contents_from_read, resource_tool_specs, resources_from_list,
    templates_from_list, widest_resource_exposure,
};

use std::collections::BTreeMap;

/// pi's spelling rule: every character outside letters, digits, and
/// `_` becomes `_` (tool names and namespace segments alike).
pub fn sanitize(text: &str) -> String {
    text.chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect()
}

/// pi's namespace for one server: `mcp__<server>` with `-` folded to
/// `_`. Two server names that normalize to the same namespace would share
/// one tool prefix, so `config` refuses the second at load.
pub fn mcp_namespace(server: &str) -> String {
    format!("mcp__{}", sanitize(server))
}

/// pi's `MAX_TOOL_NAME_LENGTH`.
pub const MAX_TOOL_NAME_LENGTH: usize = 64;

/// pi's tool name: `mcp__<server>__<tool>`.
pub fn tool_name(server: &str, tool: &str) -> String {
    format!("mcp__{}__{}", sanitize(server), sanitize(tool))
}

/// pi's `createMcpToolName`: `mcp__<server>__<tool>`, and when that runs
/// past [`MAX_TOOL_NAME_LENGTH`] or the caller says the name is already
/// claimed, cut it to fit and append `_<sha256(server \0 tool)[..8]>`.
///
/// The suffix is a hash of the *unmodified* pair, so it is
/// order-independent: which of two colliding tools keeps a plain name
/// never depends on the order the server listed them (pi's comment: "like
/// Codex, all tools whose names sanitize to the same name get the hash
/// suffix"). `is_taken` is how the caller reports an earlier claim;
/// `qualify_tools` passes a set membership test.
pub fn create_tool_name(server: &str, tool: &str, is_taken: impl Fn(&str) -> bool) -> String {
    let plain = tool_name(server, tool);
    if plain.len() <= MAX_TOOL_NAME_LENGTH && !is_taken(&plain) {
        return plain;
    }
    let digest = <sha2::Sha256 as sha2::Digest>::digest(format!("{server}\0{tool}").as_bytes());
    let hash: String = digest
        .iter()
        .take(4)
        .map(|byte| format!("{byte:02x}"))
        .collect();
    let keep = MAX_TOOL_NAME_LENGTH - hash.len() - 1;
    format!("{}_{hash}", &plain[..plain.len().min(keep)])
}

/// One tool the server listed, before namespacing.
#[derive(Debug, Clone)]
pub struct ServerTool {
    /// The name as the server listed it.
    pub name: String,
    /// The namespaced name the model calls.
    pub qualified: String,
    /// What the model sees.
    pub description: String,
    /// The arguments schema.
    pub parameters: serde_json::Value,
    /// The server's annotations (model-visible, never deciding).
    pub annotations: lca_protocol::ToolAnnotations,
}

/// Qualify one server's tools: pi names, per-tool exposure from the
/// server default plus its `toolExposure` rules, one namespace per
/// server. `hidden` tools are excluded (registered but unreachable). A
/// sanitized collision or an overlong name takes pi's `_<hash8>` suffix
/// (gh #418 Phase C#C2), so both tools stay callable.
pub fn qualify_tools(
    server: &str,
    tools: Vec<ServerTool>,
    default: config::McpExposure,
    rules: &[(String, config::McpExposure)],
) -> Result<Vec<lca_protocol::ToolSpec>, String> {
    Ok(qualified_pairs(server, tools, default, rules)?
        .into_iter()
        .map(|(_, spec)| spec)
        .collect())
}

/// [`qualify_tools`], keeping each spec paired with the **server's own**
/// spelling of the tool.
///
/// The pair is what a caller building call routing needs: the model calls
/// the assigned name (possibly `_<hash8>`-suffixed), and `tools/call` must
/// send the server the name it listed (gh #418 Phase C#C2).
///
/// `hidden` tools are **excluded**: they register nothing and are not callable.
/// [`assigned_pairs`] is the unfiltered view, kept for the surfaces that answer
/// "what did this server list" rather than "what can the model reach" (gh #586).
pub fn qualified_pairs(
    server: &str,
    tools: Vec<ServerTool>,
    default: config::McpExposure,
    rules: &[(String, config::McpExposure)],
) -> Result<Vec<(String, lca_protocol::ToolSpec)>, String> {
    Ok(assigned_pairs(server, tools, default, rules)?
        .into_iter()
        .filter(|(_, spec)| spec.exposure != lca_protocol::ToolExposure::Hidden)
        .collect())
}

/// Every tool the server listed, with the name it was assigned and the
/// exposure it actually has - `hidden` included (gh #586).
///
/// One planner, two views: [`qualified_pairs`] is this result minus the hidden
/// tools, so a `toolExposure` rule, a sanitized collision and the `_<hash8>`
/// suffix all resolve identically whichever surface asks. The distinction
/// matters because "the server listed 3 tools" and "the model can reach 2" are
/// different questions, and reporting one as the other made a `hidden` server
/// read as `connected, 0 tools`.
pub fn assigned_pairs(
    server: &str,
    tools: Vec<ServerTool>,
    default: config::McpExposure,
    rules: &[(String, config::McpExposure)],
) -> Result<Vec<(String, lca_protocol::ToolSpec)>, String> {
    // gh #418 Phase C#C2: two passes, because whether a name needs the
    // hash suffix depends on the whole set. Pass one counts the plain
    // names so a duplicated one makes *every* claimant suffixed (pi's
    // order-independent rule); pass two assigns.
    let mut plain_counts: BTreeMap<String, usize> = BTreeMap::new();
    for tool in &tools {
        *plain_counts
            .entry(tool_name(server, &tool.name))
            .or_default() += 1;
    }
    let mut taken: BTreeMap<String, String> = BTreeMap::new();
    let mut names: Vec<String> = Vec::with_capacity(tools.len());
    for tool in &tools {
        let duplicated = plain_counts
            .get(&tool_name(server, &tool.name))
            .is_some_and(|count| *count > 1);
        let name = create_tool_name(server, &tool.name, |candidate| {
            duplicated || taken.contains_key(candidate)
        });
        taken.insert(name.clone(), tool.name.clone());
        names.push(name);
    }
    let mut specs: Vec<(String, lca_protocol::ToolSpec)> = Vec::with_capacity(tools.len());
    for (tool, name) in tools.into_iter().zip(names) {
        let exposure = config::exposure_for(default, rules, &tool.name);
        let spec = lca_protocol::ToolSpec {
            name: name.clone(),
            description: tool.description,
            parameters: tool.parameters,
            output_schema: None,
            exposure: exposure.as_tool_exposure(),
            namespace: Some(lca_protocol::ToolNamespace {
                name: mcp_namespace(server),
                description: format!("Tools from MCP server `{server}`."),
                instructions: None,
            }),
            annotations: Some(tool.annotations),
            extras: BTreeMap::new(),
        };
        specs.push((tool.name, spec));
    }
    specs.sort_by(|a, b| a.1.name.cmp(&b.1.name));
    Ok(specs)
}

/// What a `tools/call` returned.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolOutcome {
    /// The server set `isError`.
    pub error: bool,
    /// The concatenated text items.
    pub text: String,
}

/// Map one `tools/call` result to text (both transports share this).
pub fn outcome_from_result(result: &serde_json::Value) -> ToolOutcome {
    let empty: Vec<serde_json::Value> = Vec::new();
    let content = result
        .get("content")
        .and_then(|content| content.as_array())
        .unwrap_or(&empty);
    let mut text = String::new();
    for item in content {
        let is_text = item.get("type").and_then(|kind| kind.as_str()) == Some("text");
        if let Some(part) = is_text
            .then(|| item.get("text"))
            .flatten()
            .and_then(|part| part.as_str())
        {
            text.push_str(part);
        } else {
            text.push_str("[non-text content omitted]");
        }
    }
    ToolOutcome {
        error: result
            .get("isError")
            .and_then(|flag| flag.as_bool())
            .unwrap_or(false),
        text,
    }
}

mod session;
pub use session::{DEFAULT_REQUEST_TIMEOUT, Session, Stdio, read_line};

/// Map one `tools/list` result to qualified tools (both transports share
/// this, so stdio and HTTP name tools identically).
pub fn tools_from_list(
    server: &str,
    result: &serde_json::Value,
) -> Result<Vec<ServerTool>, String> {
    let empty = Vec::new();
    let listed = result
        .get("tools")
        .and_then(|tools| tools.as_array())
        .unwrap_or(&empty);
    let mut tools = Vec::with_capacity(listed.len());
    for entry in listed {
        let name = entry
            .get("name")
            .and_then(|name| name.as_str())
            .ok_or_else(|| "MCP server listed an unnamed tool".to_string())?;
        let annotations = entry.get("annotations");
        tools.push(ServerTool {
            qualified: tool_name(server, name),
            name: name.to_string(),
            description: entry
                .get("description")
                .and_then(|d| d.as_str())
                .unwrap_or_default()
                .to_string(),
            parameters: entry
                .get("inputSchema")
                .cloned()
                .unwrap_or(serde_json::json!({"type": "object"})),
            annotations: lca_protocol::ToolAnnotations {
                read_only_hint: annotations
                    .and_then(|a| a.get("readOnlyHint"))
                    .and_then(|hint| hint.as_bool()),
                destructive_hint: annotations
                    .and_then(|a| a.get("destructiveHint"))
                    .and_then(|hint| hint.as_bool()),
                idempotent_hint: annotations
                    .and_then(|a| a.get("idempotentHint"))
                    .and_then(|hint| hint.as_bool()),
                open_world_hint: annotations
                    .and_then(|a| a.get("openWorldHint"))
                    .and_then(|hint| hint.as_bool()),
            },
        });
    }
    Ok(tools)
}

#[cfg(test)]
mod tests {
    use super::*;

    // Verifies: gh #53 - the name rule and the server-name rule hold at
    // the unit level (the bridge test pins them through a live server).
    #[test]
    fn names_follow_pi() {
        assert_eq!(tool_name("echo", "echo"), "mcp__echo__echo");
        assert!(is_valid_server_name("my-server_2"));
        assert!(!is_valid_server_name("has space"));
        assert!(!is_valid_server_name(""));
        assert!(parse_servers(r#"[{"name":"bad name","command":"x"}]"#).is_err());
    }

    // Verifies: gh #53 - the phase-2 envelope shapes hold at the unit
    // level (the remote tests pin them through the mock).
    #[test]
    fn config_shapes_hold() {
        assert!(is_transient_status(503));
        assert!(is_transient_status(429));
        assert!(!is_transient_status(501));
        assert!(!is_transient_status(400));
        assert_eq!(
            merge_scopes(&[Some("base"), Some("extra base"), None]),
            Some("base extra".to_string())
        );
        let challenge = parse_www_authenticate(
            r#"Bearer resource_metadata="https://x.invalid/m", scope="extra""#,
        );
        assert_eq!(challenge.get("scope").map(String::as_str), Some("extra"));
        let server = HttpServerConfig {
            name: "r".to_string(),
            url: "http://127.0.0.1:1/mcp".to_string(),
            headers: [("Authorization".to_string(), "Bearer x".to_string())]
                .into_iter()
                .collect(),
            timeout_secs: 0,
            oauth: None,
        };
        assert!(server.has_static_auth());
        assert_eq!(server.timeout(), std::time::Duration::from_secs(60));
    }

    // Verifies: gh #290 - RFC 7235 auth-param names are case-insensitive, so a
    // server sending `Resource_Metadata` is within the grammar. Normalising at
    // the parser is what lets every reader ask for the canonical spelling
    // without each one re-deciding how to compare; before this, a challenge
    // spelled that way lost the pointer and the RFC 9728 branch stayed dead for
    // a server that was merely exercising its freedom.
    #[test]
    fn a_challenge_member_is_matched_regardless_of_case() {
        let challenge = parse_www_authenticate(
            r#"Bearer Resource_Metadata="https://x.invalid/m", SCOPE="extra""#,
        );
        assert_eq!(
            challenge.get("resource_metadata").map(String::as_str),
            Some("https://x.invalid/m"),
            "the canonical spelling reaches the reader: {challenge:?}"
        );
        assert_eq!(challenge.get("scope").map(String::as_str), Some("extra"));
        assert!(
            !challenge
                .keys()
                .any(|key| key.chars().any(char::is_uppercase)),
            "no member keeps its original case: {challenge:?}"
        );
    }

    // Verifies: gh #418 Phase C#C2 - pi's `createMcpToolName` shape: a
    // name that sanitizes to the same string as another, or that runs past
    // 64 characters, gets the deterministic 8-char `_<sha256(server\0tool)>`
    // suffix, and **both** colliding tools stay callable under distinct
    // registered names. The suffix is order-independent (pi's comment: which
    // one keeps the plain name must not depend on the listing order).
    #[test]
    fn colliding_and_overlong_tool_names_get_a_deterministic_suffix() {
        let tool = |name: &str| ServerTool {
            name: name.to_string(),
            qualified: tool_name("s", name),
            description: String::new(),
            parameters: serde_json::json!({}),
            annotations: lca_protocol::ToolAnnotations::default(),
        };
        let collision = |order: [&str; 2]| {
            let listed: Vec<ServerTool> = order.into_iter().map(tool).collect();
            let specs = qualify_tools("s", listed, crate::config::McpExposure::Direct, &[])
                .expect("both stay callable");
            let mut names: Vec<String> = specs.into_iter().map(|spec| spec.name).collect();
            names.sort();
            names
        };
        // `do.thing` and `do_thing` both sanitize to `mcp__s__do_thing`.
        let forwards = collision(["do.thing", "do_thing"]);
        let backwards = collision(["do_thing", "do.thing"]);
        assert_eq!(forwards.len(), 2, "both tools stay callable: {forwards:?}");
        assert_eq!(forwards, backwards, "the suffix is order-independent");
        assert_ne!(forwards[0], forwards[1]);
        for name in &forwards {
            assert!(name.starts_with("mcp__s__do_thing"), "{name}");
            let suffix = name.strip_prefix("mcp__s__do_thing_").expect("suffixed");
            assert_eq!(suffix.len(), 8, "8-char hash suffix: {name}");
            assert!(suffix.chars().all(|c| c.is_ascii_hexdigit()), "{name}");
        }

        // Over 64 characters gets the same treatment, cut to fit the cap.
        let specs = qualify_tools(
            "s",
            vec![
                tool(&"x".repeat(100)),
                tool(&format!("{}y", "x".repeat(100))),
            ],
            crate::config::McpExposure::Direct,
            &[],
        )
        .expect("overlong names stay callable");
        let names: Vec<&str> = specs.iter().map(|spec| spec.name.as_str()).collect();
        assert_eq!(names.len(), 2);
        for name in &names {
            assert!(
                name.len() <= 64,
                "tool names cap at 64: {name} ({} bytes)",
                name.len()
            );
            assert!(name.starts_with("mcp__s__x"), "{name}");
        }
        assert_ne!(names[0], names[1], "two overlong names stay distinct");

        // A name that needs neither is untouched.
        let plain = qualify_tools(
            "s",
            vec![tool("echo")],
            crate::config::McpExposure::Direct,
            &[],
        )
        .expect("plain");
        assert_eq!(plain[0].name, "mcp__s__echo");
    }

    // Verifies: gh #418 Phase C#C2 - the routing map keys by the *assigned*
    // name and carries the server's own spelling, so a suffixed tool still
    // calls the right server tool. This is the "both stay callable" half of
    // pi's rule (the naming half is the row above).
    #[test]
    fn a_suffixed_tool_still_routes_to_the_server_spelling() {
        let tool = |name: &str| ServerTool {
            name: name.to_string(),
            qualified: tool_name("s", name),
            description: String::new(),
            parameters: serde_json::json!({}),
            annotations: lca_protocol::ToolAnnotations::default(),
        };
        let pairs = qualified_pairs(
            "s",
            vec![tool("do.thing"), tool("do_thing"), tool("echo")],
            crate::config::McpExposure::Direct,
            &[],
        )
        .expect("both callable");
        let routing: BTreeMap<String, String> = pairs
            .iter()
            .map(|(original, spec)| (spec.name.clone(), original.clone()))
            .collect();
        assert_eq!(routing.len(), 3);
        assert_eq!(routing.get("mcp__s__echo"), Some(&"echo".to_string()));
        let originals: Vec<&String> = routing.values().collect();
        assert!(
            originals.contains(&&"do.thing".to_string())
                && originals.contains(&&"do_thing".to_string()),
            "each suffixed name routes to a distinct server spelling: {routing:?}"
        );
        for name in routing
            .keys()
            .filter(|name| name.starts_with("mcp__s__do_thing"))
        {
            assert_ne!(name, "mcp__s__do_thing", "the plain form was claimed twice");
        }
    }

    // Verifies: gh #418 Phase C#C2 - two server names that collide under the
    // `-` -> `_` namespace normalization are refused at config load with a
    // message naming both, because they would share one `mcp__` namespace.
    #[test]
    fn colliding_server_names_are_refused_naming_both() {
        let parsed = crate::config::parse_mcp_json(
            r#"{"mcpServers": {
                "my-server": {"command": "true"},
                "my_server": {"command": "true"},
                "my_server_2": {"command": "true"}
            }}"#,
            crate::config::ServerSource::User,
        );
        let refused: Vec<&String> = parsed
            .warnings
            .iter()
            .filter(|warning| warning.contains("conflicts with"))
            .collect();
        assert_eq!(refused.len(), 1, "{:?}", parsed.warnings);
        let warning = refused[0];
        assert!(
            warning.contains("my-server") && warning.contains("my_server"),
            "the warning names both entries: {warning}"
        );
        // The distinct one still loads: a collision skips only the loser.
        assert!(
            parsed.servers.iter().any(|s| s.name == "my_server_2"),
            "{:?}",
            parsed.servers.iter().map(|s| &s.name).collect::<Vec<_>>()
        );
    }
}
