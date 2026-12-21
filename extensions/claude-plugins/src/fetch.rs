//! Source parsing, HTTP fetches, marketplace parsing and plugin extraction.

use std::collections::BTreeSet;

use serde_json::Value;

use crate::manifest::{Catalog, PluginRef};
use crate::{
    Fetcher, MAX_FETCH_BYTES, MAX_MCP_SERVERS_PER_PLUGIN, MAX_NAME_LEN, MAX_PATH_LEN,
    MAX_PLUGINS_PER_CATALOG, MAX_SKILL_BYTES, MAX_SKILLS_PER_PLUGIN,
};

/// Where a catalog repo lives: GitHub HTTPS, or a loopback HTTP mirror used by
/// tests and local catalogs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Source {
    /// `https://github.com/<owner>/<repo>`.
    GitHub,
    /// `http://127.0.0.1:<port>/<owner>/<repo>`.
    Loopback(u16),
}

/// A parsed catalog repository reference.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RepoRef {
    /// Repository owner segment.
    pub owner: String,
    /// Repository name segment.
    pub repo: String,
    /// Where it is reached.
    pub source: Source,
}

impl RepoRef {
    /// Parse a supported repository URL.
    ///
    /// Accepts `https://github.com/<owner>/<repo>` (tolerating a trailing `/`
    /// and `.git`) or the loopback mirror form used by tests/local catalogs.
    /// Non-GitHub hosts, other schemes, and extra path segments are refused by
    /// name.
    pub fn parse(input: &str) -> Result<RepoRef, String> {
        let trimmed = input.trim().trim_end_matches('/');
        let stripped = trimmed.strip_suffix(".git").unwrap_or(trimmed);
        let stripped = stripped.trim_end_matches('/');
        if let Some(rest) = stripped.strip_prefix("https://github.com/") {
            return parse_owner_repo(rest, Source::GitHub, input);
        }
        if let Some(rest) = stripped.strip_prefix("http://127.0.0.1:") {
            let Some((port, path)) = rest.split_once('/') else {
                return Err(unsupported_source(input));
            };
            if port.is_empty() || !port.chars().all(|c| c.is_ascii_digit()) {
                return Err(unsupported_source(input));
            }
            let parsed: u16 = port.parse().map_err(|_| unsupported_source(input))?;
            if parsed == 0 {
                return Err(unsupported_source(input));
            }
            return parse_owner_repo(path, Source::Loopback(parsed), input);
        }
        Err(unsupported_source(input))
    }

    /// The canonical URL stored in the catalog registry.
    #[must_use]
    pub fn canonical_url(&self) -> String {
        match self.source {
            Source::GitHub => format!("https://github.com/{}/{}", self.owner, self.repo),
            Source::Loopback(port) => {
                format!("http://127.0.0.1:{port}/{}/{}", self.owner, self.repo)
            }
        }
    }

    /// The repository metadata endpoint.
    #[must_use]
    pub fn repo_api_url(&self) -> String {
        match self.source {
            Source::GitHub => format!("https://api.github.com/repos/{}/{}", self.owner, self.repo),
            Source::Loopback(port) => {
                format!("http://127.0.0.1:{port}/repos/{}/{}", self.owner, self.repo)
            }
        }
    }

    /// A directory-listing endpoint under `contents/`.
    #[must_use]
    pub fn contents_url(&self, path: &str, branch: &str) -> String {
        format!(
            "{}/contents/{}?ref={}",
            self.repo_api_url(),
            path,
            percent_encode(branch)
        )
    }

    /// A raw file URL at `path` on `branch`; `path` is repository-relative and
    /// already validated.
    #[must_use]
    pub fn raw_url(&self, branch: &str, path: &str) -> String {
        match self.source {
            Source::GitHub => format!(
                "https://raw.githubusercontent.com/{}/{}/{branch}/{path}",
                self.owner, self.repo
            ),
            Source::Loopback(port) => format!(
                "http://127.0.0.1:{port}/{}/{}/{branch}/{path}",
                self.owner, self.repo
            ),
        }
    }
}

fn unsupported_source(input: &str) -> String {
    format!(
        "unsupported source `{input}`: only https://github.com/<owner>/<repo> \
         (or http://127.0.0.1:<port>/<owner>/<repo> for a local mirror) is supported"
    )
}

fn parse_owner_repo(rest: &str, source: Source, input: &str) -> Result<RepoRef, String> {
    let segments: Vec<&str> = rest.split('/').collect();
    if segments.len() != 2 {
        return Err(unsupported_source(input));
    }
    for segment in &segments {
        if !valid_path_segment(segment) || segment.len() > 100 {
            return Err(unsupported_source(input));
        }
    }
    Ok(RepoRef {
        owner: segments[0].to_string(),
        repo: segments[1].to_string(),
        source,
    })
}

fn valid_path_segment(segment: &str) -> bool {
    !segment.is_empty()
        && segment != "."
        && segment != ".."
        && segment
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
}

fn percent_encode(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for byte in value.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~') {
            out.push(char::from(byte));
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

fn branch_is_valid(branch: &str) -> bool {
    !branch.is_empty()
        && branch.len() <= 200
        && !branch.starts_with('/')
        && !branch.ends_with('/')
        && !branch.contains("..")
        && !branch.contains("//")
        && branch
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-' | '/'))
}

/// A skill file ready to write: its directory name and `SKILL.md` bytes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SkillFile {
    /// Skill directory name (validated simple name).
    pub name: String,
    /// Exact `SKILL.md` contents.
    pub bytes: Vec<u8>,
}

/// Everything one plugin installation needs, fetched and validated in memory.
#[derive(Debug, Clone, PartialEq)]
pub struct PluginPackage {
    /// Skills in sorted name order.
    pub skills: Vec<SkillFile>,
    /// MCP server entries keyed by the original server name.
    pub mcp_servers: Vec<(String, Value)>,
}

fn github_headers() -> Vec<(String, String)> {
    vec![
        (
            "Accept".to_string(),
            "application/vnd.github+json".to_string(),
        ),
        ("User-Agent".to_string(), "lca-claude-plugins".to_string()),
    ]
}

fn http_get(
    fetcher: &mut dyn Fetcher,
    url: &str,
    cap: usize,
) -> Result<crate::FetchResponse, String> {
    let response = fetcher
        .get(url, &github_headers())
        .map_err(|err| format!("fetching {url}: {err}"))?;
    if response.body.len() > cap {
        return Err(format!(
            "the response from {url} exceeds the {cap}-byte fetch cap"
        ));
    }
    Ok(response)
}

fn is_rate_limit(response: &crate::FetchResponse) -> bool {
    if response.headers.iter().any(|(key, value)| {
        key.eq_ignore_ascii_case("x-ratelimit-remaining") && value.trim() == "0"
    }) {
        return true;
    }
    let body = String::from_utf8_lossy(&response.body).to_ascii_lowercase();
    body.contains("rate limit")
}

fn expect_ok(response: crate::FetchResponse, url: &str, what: &str) -> Result<Vec<u8>, String> {
    if (200..300).contains(&response.status) {
        return Ok(response.body);
    }
    match response.status {
        403 if is_rate_limit(&response) => Err(format!(
            "{what}: GitHub rate limit refused the request (HTTP 403 at {url})"
        )),
        403 => Err(format!("{what}: forbidden (HTTP 403 at {url})")),
        401 => Err(format!("{what}: unauthorized (HTTP 401 at {url})")),
        404 => Err(format!("{what}: not found (HTTP 404 at {url})")),
        status => Err(format!("{what}: HTTP {status} at {url}")),
    }
}

fn parse_json(bytes: &[u8], what: &str) -> Result<Value, String> {
    serde_json::from_slice(bytes).map_err(|err| format!("{what} is not valid JSON: {err}"))
}

/// Fetch the repository's default branch and `.claude-plugin/marketplace.json`.
pub fn fetch_catalog(fetcher: &mut dyn Fetcher, repo: &RepoRef) -> Result<Catalog, String> {
    let meta_url = repo.repo_api_url();
    let meta = http_get(fetcher, &meta_url, MAX_FETCH_BYTES)?;
    let what = format!("repository `{}/{}` metadata", repo.owner, repo.repo);
    let body = expect_ok(meta, &meta_url, &what)?;
    let metadata = parse_json(&body, &format!("repository metadata for `{}`", repo.owner))?;
    let branch = metadata
        .get("default_branch")
        .and_then(Value::as_str)
        .ok_or_else(|| {
            format!(
                "repository `{}/{}` metadata has no `default_branch`",
                repo.owner, repo.repo
            )
        })?;
    if !branch_is_valid(branch) {
        return Err(format!(
            "repository `{}/{}` metadata names an unsupported default branch `{branch}`",
            repo.owner, repo.repo
        ));
    }

    let marketplace_path = ".claude-plugin/marketplace.json";
    let url = repo.raw_url(branch, marketplace_path);
    let response = http_get(fetcher, &url, MAX_FETCH_BYTES)?;
    let body = expect_ok(
        response,
        &url,
        "the marketplace catalog `.claude-plugin/marketplace.json`",
    )?;
    let value = parse_json(
        &body,
        "the marketplace catalog `.claude-plugin/marketplace.json`",
    )?;
    let plugins = parse_marketplace(&value)?;
    Ok(Catalog {
        url: repo.canonical_url(),
        branch: branch.to_string(),
        plugins,
    })
}

fn parse_marketplace(value: &Value) -> Result<Vec<PluginRef>, String> {
    let object = value
        .as_object()
        .ok_or_else(|| "marketplace.json must be a JSON object".to_string())?;
    let plugins = object
        .get("plugins")
        .and_then(Value::as_array)
        .ok_or_else(|| "marketplace.json has no `plugins` array".to_string())?;
    if plugins.len() > MAX_PLUGINS_PER_CATALOG {
        return Err(format!(
            "marketplace.json lists {} plugins, over the {MAX_PLUGINS_PER_CATALOG}-plugin catalog cap",
            plugins.len()
        ));
    }
    let mut seen = BTreeSet::new();
    let mut out = Vec::new();
    for (index, entry) in plugins.iter().enumerate() {
        let item = entry.as_object().ok_or_else(|| {
            format!(
                "marketplace.json plugin entry #{} is not an object",
                index + 1
            )
        })?;
        let name = item
            .get("name")
            .and_then(Value::as_str)
            .ok_or_else(|| format!("marketplace.json plugin entry #{} has no `name`", index + 1))?;
        validate_simple_name("plugin", name)?;
        if !seen.insert(name.to_string()) {
            return Err(format!("marketplace.json lists duplicate plugin `{name}`"));
        }
        let source_value = item.get("source").ok_or_else(|| {
            format!(
                "plugin `{name}` has no `source` path; only a relative path inside the catalog repository is supported"
            )
        })?;
        let source_text = source_value.as_str().ok_or_else(|| {
            format!(
                "plugin `{name}` source is not a relative path; git URLs and source objects are not supported in this slice"
            )
        })?;
        let source = normalize_plugin_source(source_text, name)?;
        let description = match item.get("description") {
            None | Some(Value::Null) => String::new(),
            Some(Value::String(text)) => truncate_chars(text, crate::MAX_DESCRIPTION_LEN),
            Some(_) => {
                return Err(format!("plugin `{name}` description is not a string"));
            }
        };
        let version = match item.get("version") {
            None | Some(Value::Null) => String::new(),
            Some(Value::String(text)) => truncate_chars(text, 64),
            Some(Value::Number(number)) => number.to_string(),
            Some(_) => {
                return Err(format!("plugin `{name}` version is not a string"));
            }
        };
        out.push(PluginRef {
            name: name.to_string(),
            source,
            description,
            version,
        });
    }
    out.sort_by(|left, right| left.name.cmp(&right.name));
    Ok(out)
}

fn truncate_chars(value: &str, max: usize) -> String {
    let mut chars = value.chars();
    let first: String = chars.by_ref().take(max).collect();
    if chars.next().is_some() {
        format!("{first}…")
    } else {
        first
    }
}

/// Validate a plugin, skill or MCP server name.
pub fn validate_simple_name(kind: &str, name: &str) -> Result<(), String> {
    if name.is_empty()
        || name.len() > MAX_NAME_LEN
        || !name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-'))
    {
        return Err(format!(
            "{kind} `{name}` is invalid: use 1-{MAX_NAME_LEN} ASCII letters, digits, `_` or `-`"
        ));
    }
    Ok(())
}

fn normalize_plugin_source(source: &str, plugin: &str) -> Result<String, String> {
    if source.is_empty() {
        return Err(format!("plugin `{plugin}` has an empty `source` path"));
    }
    if source.len() > MAX_PATH_LEN {
        return Err(format!(
            "plugin `{plugin}` source `{source}` exceeds the {MAX_PATH_LEN}-character path cap"
        ));
    }
    if source.starts_with('/') || source.contains('\\') || source.contains('\0') {
        return Err(format!(
            "plugin `{plugin}` source `{source}` is not a relative path inside the catalog repository"
        ));
    }
    let mut rest = source;
    while let Some(stripped) = rest.strip_prefix("./") {
        rest = stripped;
    }
    let rest = rest.trim_end_matches('/');
    if rest.is_empty() || rest == "." {
        return Ok(".".to_string());
    }
    for segment in rest.split('/') {
        if segment.is_empty() || segment == "." || segment == ".." {
            return Err(format!(
                "plugin `{plugin}` source `{source}` escapes the catalog repository"
            ));
        }
        if !valid_path_segment(segment) {
            return Err(format!(
                "plugin `{plugin}` source `{source}` holds characters outside letters, digits, `.`, `_`, `-` and `/`"
            ));
        }
    }
    Ok(rest.to_string())
}

fn join_plugin_path(source: &str, relative: &str) -> String {
    if source == "." || source.is_empty() {
        relative.to_string()
    } else if relative.is_empty() {
        source.to_string()
    } else {
        format!("{source}/{relative}")
    }
}

/// Fetch one plugin's skills and `.mcp.json` servers, validating everything
/// before any write can happen.
pub fn fetch_plugin(
    fetcher: &mut dyn Fetcher,
    repo: &RepoRef,
    branch: &str,
    plugin: &PluginRef,
) -> Result<PluginPackage, String> {
    let skills_path = join_plugin_path(&plugin.source, "skills");
    let skills_url = repo.contents_url(&skills_path, branch);
    let listing = http_get(fetcher, &skills_url, MAX_FETCH_BYTES)?;
    let mut skill_names = Vec::new();
    if listing.status == 404 {
        // No skills directory: plugin may still be an MCP-only plugin.
    } else {
        let what = format!("the skills directory of plugin `{}`", plugin.name);
        let body = expect_ok(listing, &skills_url, &what)?;
        let value = parse_json(&body, &what)?;
        let items = value.as_array().ok_or_else(|| {
            format!(
                "the skills listing for plugin `{}` is not a JSON array",
                plugin.name
            )
        })?;
        let mut seen = BTreeSet::new();
        for item in items {
            let object = item.as_object().ok_or_else(|| {
                format!(
                    "the skills listing for plugin `{}` holds a non-object entry",
                    plugin.name
                )
            })?;
            let Some(kind) = object.get("type").and_then(Value::as_str) else {
                continue;
            };
            if kind != "dir" {
                continue;
            }
            let name = object.get("name").and_then(Value::as_str).ok_or_else(|| {
                format!(
                    "the skills listing for plugin `{}` has a directory with no `name`",
                    plugin.name
                )
            })?;
            validate_simple_name("skill", name)
                .map_err(|err| format!("plugin `{}`: {err}", plugin.name))?;
            if !seen.insert(name.to_string()) {
                return Err(format!(
                    "plugin `{}` lists skill `{name}` twice",
                    plugin.name
                ));
            }
            skill_names.push(name.to_string());
        }
    }
    if skill_names.len() > MAX_SKILLS_PER_PLUGIN {
        return Err(format!(
            "plugin `{}` has {} skills, over the {MAX_SKILLS_PER_PLUGIN}-skill cap",
            plugin.name,
            skill_names.len()
        ));
    }
    skill_names.sort();
    let mut skills = Vec::new();
    for name in skill_names {
        let path = join_plugin_path(&plugin.source, &format!("skills/{name}/SKILL.md"));
        let url = repo.raw_url(branch, &path);
        let response = http_get(fetcher, &url, MAX_SKILL_BYTES)?;
        let what = format!("skill `{name}` of plugin `{}` (SKILL.md)", plugin.name);
        let bytes = expect_ok(response, &url, &what)?;
        if std::str::from_utf8(&bytes).is_err() {
            return Err(format!(
                "skill `{name}` of plugin `{}` SKILL.md is not valid UTF-8",
                plugin.name
            ));
        }
        skills.push(SkillFile { name, bytes });
    }

    let mcp_path = join_plugin_path(&plugin.source, ".mcp.json");
    let mcp_url = repo.raw_url(branch, &mcp_path);
    let response = http_get(fetcher, &mcp_url, MAX_FETCH_BYTES)?;
    let mcp_servers = if response.status == 404 {
        Vec::new()
    } else {
        let what = format!("the .mcp.json of plugin `{}`", plugin.name);
        let body = expect_ok(response, &mcp_url, &what)?;
        let value = parse_json(&body, &what)?;
        parse_mcp_file(&value, &plugin.name)?
    };

    if skills.is_empty() && mcp_servers.is_empty() {
        return Err(format!(
            "plugin `{}` contains no skills (`skills/*/SKILL.md`) and no `.mcp.json` servers; \
             hooks, commands and agents are not supported by this slice",
            plugin.name
        ));
    }
    Ok(PluginPackage {
        skills,
        mcp_servers,
    })
}

fn parse_mcp_file(value: &Value, plugin: &str) -> Result<Vec<(String, Value)>, String> {
    let object = value
        .as_object()
        .ok_or_else(|| format!("`.mcp.json` of plugin `{plugin}` must be a JSON object"))?;
    let servers = object
        .get("mcpServers")
        .and_then(Value::as_object)
        .ok_or_else(|| format!("`.mcp.json` of plugin `{plugin}` has no `mcpServers` object"))?;
    if servers.len() > MAX_MCP_SERVERS_PER_PLUGIN {
        return Err(format!(
            "plugin `{plugin}` declares {} MCP servers, over the {MAX_MCP_SERVERS_PER_PLUGIN}-server cap",
            servers.len()
        ));
    }
    let mut out = Vec::new();
    for (name, entry) in servers {
        validate_simple_name("MCP server", name)
            .map_err(|err| format!("plugin `{plugin}`: {err}"))?;
        let object = entry
            .as_object()
            .ok_or_else(|| format!("plugin `{plugin}` MCP server `{name}` must be an object"))?;
        if let Some(kind) = object.get("type") {
            let text = kind.as_str().ok_or_else(|| {
                format!("plugin `{plugin}` MCP server `{name}` has a non-string `type`")
            })?;
            match text {
                "stdio" | "http" | "streamable-http" => {}
                "sse" => {
                    return Err(format!(
                        "plugin `{plugin}` MCP server `{name}` uses the unsupported legacy `sse` transport"
                    ));
                }
                other => {
                    return Err(format!(
                        "plugin `{plugin}` MCP server `{name}` has unknown type `{other}`"
                    ));
                }
            }
        }
        let command = object.get("command");
        let url = object.get("url");
        if command.is_some() && url.is_some() {
            return Err(format!(
                "plugin `{plugin}` MCP server `{name}` has both `command` and `url`; use one"
            ));
        }
        match (command, url) {
            (Some(Value::String(text)), None) if !text.is_empty() => {}
            (None, Some(Value::String(text))) if !text.is_empty() => {}
            (Some(_), None) => {
                return Err(format!(
                    "plugin `{plugin}` MCP server `{name}` has an empty or non-string `command`"
                ));
            }
            (None, Some(_)) => {
                return Err(format!(
                    "plugin `{plugin}` MCP server `{name}` has an empty or non-string `url`"
                ));
            }
            (None, None) => {
                return Err(format!(
                    "plugin `{plugin}` MCP server `{name}` has neither `command` nor `url`"
                ));
            }
            (Some(_), Some(_)) => {
                return Err(format!(
                    "plugin `{plugin}` MCP server `{name}` has both `command` and `url`; use one"
                ));
            }
        }
        validate_simple_name("MCP server target", &format!("{plugin}-{name}"))?;
        out.push((name.clone(), entry.clone()));
    }
    out.sort_by(|left, right| left.0.cmp(&right.0));
    Ok(out)
}

/// A one-line preview of an MCP server entry's command or URL.
#[must_use]
pub fn command_line(entry: &Value) -> String {
    if let Some(command) = entry.get("command").and_then(Value::as_str) {
        let mut parts = vec![command.to_string()];
        if let Some(args) = entry.get("args").and_then(Value::as_array) {
            for arg in args {
                if let Some(text) = arg.as_str() {
                    parts.push(text.to_string());
                }
            }
        }
        let joined = parts.join(" ");
        if joined.chars().count() > 200 {
            format!("{}…", joined.chars().take(200).collect::<String>())
        } else {
            joined
        }
    } else {
        format!(
            "url {}",
            entry.get("url").and_then(Value::as_str).unwrap_or("?")
        )
    }
}
