//! The modern-era HTTP session methods (gh #767), split from `remote/mod.rs`
//! for gate 11's file ceiling. The inherent impl partitions across files; every
//! path a caller names is unchanged.

use super::*;

/// Headers the modern era owns from the body; a configured value would differ
/// from the body and the server must reject it (gh #767).
fn is_modern_owned_header(name: &str) -> bool {
    name.eq_ignore_ascii_case("mcp-protocol-version")
        || name.eq_ignore_ascii_case("mcp-method")
        || name.eq_ignore_ascii_case("mcp-name")
        || name.eq_ignore_ascii_case("mcp-session-id")
        || name.to_ascii_lowercase().starts_with("mcp-param-")
}

/// The user-facing note for tools left out because their header rule is
/// unusable (gh #767).
pub(crate) fn left_out_note(left_out: &[(String, String)]) -> Vec<String> {
    if left_out.is_empty() {
        return Vec::new();
    }
    let count = left_out.len();
    let listed: Vec<String> = left_out
        .iter()
        .take(3)
        .map(|(name, reason)| format!("{name} ({reason})"))
        .collect();
    let more = count.saturating_sub(3);
    let tail = if more > 0 {
        format!(" and {more} more")
    } else {
        String::new()
    };
    let noun = if count == 1 { "tool" } else { "tools" };
    vec![format!(
        "left out {count} {noun}: {}{tail}",
        listed.join(", ")
    )]
}

impl HttpSession {
    pub(super) fn headers(
        &mut self,
        method: &str,
        params: &serde_json::Value,
    ) -> Result<Vec<(String, String)>, String> {
        let mut headers = vec![
            ("Content-Type".to_string(), "application/json".to_string()),
            (
                "Accept".to_string(),
                "application/json, text/event-stream".to_string(),
            ),
        ];
        let configured: Vec<(String, String)> = match self.era {
            Era::Legacy => self
                .server
                .headers
                .iter()
                .map(|(name, value)| (name.clone(), value.clone()))
                .collect(),
            Era::Modern => self
                .server
                .headers
                .iter()
                .filter(|(name, _)| !is_modern_owned_header(name))
                .map(|(name, value)| (name.clone(), value.clone()))
                .collect(),
        };
        headers.extend(configured);
        if let Some(token) = self.token()?
            && !self.server.has_static_auth()
        {
            headers.push(("Authorization".to_string(), format!("Bearer {token}")));
        }
        match self.era {
            Era::Legacy => {
                if let Some(session) = &self.session_id {
                    headers.push(("Mcp-Session-Id".to_string(), session.clone()));
                }
                if let Some(protocol) = &self.protocol
                    && !self
                        .server
                        .headers
                        .keys()
                        .any(|name| name.eq_ignore_ascii_case("mcp-protocol-version"))
                {
                    headers.push(("MCP-Protocol-Version".to_string(), protocol.clone()));
                }
            }
            Era::Modern => {
                headers.extend(era::request_headers(method, params));
                if method == "tools/call"
                    && let Some(name) = params.get("name").and_then(serde_json::Value::as_str)
                    && let Some(rules) = self.param_headers.get(name)
                {
                    let arguments = params
                        .get("arguments")
                        .cloned()
                        .unwrap_or_else(|| serde_json::json!({}));
                    headers.extend(era::param_values(rules, &arguments));
                }
            }
        }
        Ok(headers)
    }

    /// Open the server in the era it speaks (gh #767): `initialize` first,
    /// and only on its refusal `server/discover`.
    pub fn open(&mut self) -> Result<era::Opened, String> {
        (self.era, self.protocol, self.session_id) = (Era::Legacy, None, None);
        self.param_headers.clear();
        let refusal = match self.initialize() {
            Err(err) if era::refused(&err) => err,
            outcome => return outcome,
        };
        (self.era, self.protocol) = (Era::Modern, Some(MODERN_VERSION.to_string()));
        let outcome = match self.post("server/discover", serde_json::json!({}), true) {
            Ok(result) => era::opened(&result),
            Err(second) => Err(era::pick_error(refusal, second)),
        };
        if outcome.is_err() {
            (self.era, self.protocol) = (Era::Legacy, None);
        }
        outcome
    }

    /// Wrap `post` for the modern repeat loop (gh #767).
    pub(super) fn ask(
        &mut self,
        method: &str,
        mut params: serde_json::Value,
        idempotent: bool,
    ) -> Result<serde_json::Value, String> {
        let mut repeats = 0usize;
        loop {
            let result = match self.post(method, params.clone(), idempotent) {
                Ok(result) => result,
                Err(err) if self.era == Era::Modern => return Err(era::explain(err)),
                Err(err) => return Err(err),
            };
            if self.era == Era::Legacy {
                return Ok(result);
            }
            match era::next_step(result)? {
                era::Step::Done(result) => return Ok(result),
                era::Step::Repeat(state) => {
                    if repeats >= era::MAX_REPEATS {
                        return Err(format!(
                            "MCP server asked for the same call {} times without finishing it",
                            era::MAX_REPEATS
                        ));
                    }
                    repeats += 1;
                    match state {
                        Some(state) => params["requestState"] = state,
                        None => {
                            if let Some(object) = params.as_object_mut() {
                                object.remove("requestState");
                            }
                        }
                    }
                }
            }
        }
    }

    /// List one page of resources plus the next cursor.
    pub fn resource_list(
        &mut self,
        cursor: Option<&str>,
    ) -> Result<(Vec<crate::McpResource>, Option<String>), String> {
        let mut params = serde_json::json!({});
        if let Some(cursor) = cursor {
            params["cursor"] = cursor.into();
        }
        let result = self.ask("resources/list", params, true)?;
        Ok(crate::resources_from_list(&result))
    }

    /// Read one resource by URI.
    pub fn resource_read(&mut self, uri: &str) -> Result<Vec<crate::ResourceContent>, String> {
        let result = self.ask("resources/read", serde_json::json!({"uri": uri}), true)?;
        crate::contents_from_read(&result)
    }

    /// List the server's tools, qualified for `server`, with finished notes.
    pub fn tools(&mut self, server: &str) -> Result<(Vec<crate::ServerTool>, Vec<String>), String> {
        let pages = crate::wire::read_pages(self.era == Era::Legacy, |cursor| {
            let mut params = serde_json::json!({});
            if let Some(cursor) = cursor {
                params["cursor"] = cursor.into();
            }
            self.ask("tools/list", params, true)
        })?;
        let mut tools = Vec::new();
        for page in &pages.pages {
            tools.extend(tools_from_list(server, page)?);
        }
        let mut notes = Vec::new();
        if let Some(cut) = pages.cut {
            notes.push(format!("list cut short: {cut}"));
        }
        if self.era == Era::Modern {
            let mut kept = Vec::new();
            let mut left_out = Vec::new();
            let mut rebuilt = BTreeMap::new();
            for tool in tools {
                match era::param_headers(&tool.parameters) {
                    Ok(rules) => {
                        if !rules.is_empty() {
                            rebuilt.insert(tool.name.clone(), rules);
                        }
                        kept.push(tool);
                    }
                    Err(reason) => left_out.push((tool.name.clone(), reason)),
                }
            }
            self.param_headers = rebuilt;
            notes.extend(left_out_note(&left_out));
            tools = kept;
        }
        Ok((tools, notes))
    }

    /// Call one server tool by its server-side name (never retried).
    pub fn call(
        &mut self,
        name: &str,
        arguments: &serde_json::Value,
    ) -> Result<crate::ToolOutcome, String> {
        let params = serde_json::json!({"name": name, "arguments": arguments});
        let result = match self.ask("tools/call", params.clone(), false) {
            Ok(result) => result,
            Err(err)
                if self.era == Era::Modern
                    && era::modern_error(&err) == Some(era::ModernError::HeaderMismatch) =>
            {
                let server = self.server.name.clone();
                self.tools(&server)?;
                self.ask("tools/call", params, false)?
            }
            Err(err) => return Err(err),
        };
        Ok(outcome_from_result(&result))
    }
}
