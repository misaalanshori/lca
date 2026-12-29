//! MCP revision eras (gh #767): the pure rules shared by the HTTP and stdio
//! transports. Legacy is 2025-11-25 and older (the `initialize` handshake);
//! modern is 2026-07-28 (no handshake, `server/discover`, per-request `_meta`
//! and headers, `resultType`, mid-call `requestState`).

use std::time::Duration;

use serde_json::{Value, json};

pub(crate) const MODERN_VERSION: &str = "2026-07-28";
/// How long `server/discover` may take in a process or on a host that has just answered.
pub(crate) const DISCOVER_TIMEOUT: Duration = Duration::from_secs(10);
/// How often one call is repeated because the server asked for it.
pub(crate) const MAX_REPEATS: usize = 8;

/// Which protocol era a session speaks.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Era {
    /// The `initialize` handshake era (2025-11-25 and older).
    #[default]
    Legacy,
    /// The 2026-07-28 era.
    Modern,
}

/// What opening a server found out.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Opened {
    pub version: String,
    pub resources: bool,
}

/// Add the three `_meta` keys the modern era requires to `params`.
pub(crate) fn with_meta(mut params: Value) -> Value {
    if !params.is_object() {
        params = json!({});
    }
    params["_meta"] = json!({
        "io.modelcontextprotocol/protocolVersion": MODERN_VERSION,
        "io.modelcontextprotocol/clientInfo": {
            "name": "lca",
            "version": env!("CARGO_PKG_VERSION"),
        },
        "io.modelcontextprotocol/clientCapabilities": {},
    });
    params
}

/// Encode one header value per the streamable-HTTP value-encoding rule.
pub(crate) fn header_value(text: &str) -> String {
    let plain = text
        .bytes()
        .all(|byte| (0x20..=0x7e).contains(&byte) || byte == b'\t')
        && !text.starts_with([' ', '\t'])
        && !text.ends_with([' ', '\t'])
        && !(text.starts_with("=?base64?") && text.ends_with("?="));
    if plain {
        text.to_string()
    } else {
        format!(
            "=?base64?{}?=",
            lca_protocol::message::base64_encode(text.as_bytes())
        )
    }
}

/// The modern-era headers for one request.
pub(crate) fn request_headers(method: &str, params: &Value) -> Vec<(String, String)> {
    let mut headers = vec![
        (
            "MCP-Protocol-Version".to_string(),
            MODERN_VERSION.to_string(),
        ),
        ("Mcp-Method".to_string(), method.to_string()),
    ];
    let name = match method {
        "tools/call" => params.get("name").and_then(Value::as_str),
        "resources/read" => params.get("uri").and_then(Value::as_str),
        _ => None,
    };
    if let Some(name) = name {
        headers.push(("Mcp-Name".to_string(), header_value(name)));
    }
    headers
}

/// One `x-mcp-header` rule: the argument path and the header name it maps to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ParamHeader {
    pub path: Vec<String>,
    pub name: String,
}

fn token_char(ch: char) -> bool {
    ch.is_ascii_alphanumeric() || "!#$%&'*+-.^_`|~".contains(ch)
}

fn path_label(path: &[String]) -> String {
    if path.is_empty() {
        "root".to_string()
    } else {
        path.join(".")
    }
}

/// Walk a tool's argument schema and find the `x-mcp-header` rules.
pub(crate) fn param_headers(schema: &Value) -> Result<Vec<ParamHeader>, String> {
    let mut rules: Vec<ParamHeader> = Vec::new();
    let mut seen: Vec<String> = Vec::new();
    let Some(root) = schema.as_object() else {
        return Ok(rules);
    };
    if root.contains_key("x-mcp-header") {
        return Err("root: x-mcp-header cannot be on the root".to_string());
    }
    walk_schema(root, &[], true, "root", &mut rules, &mut seen)?;
    Ok(rules)
}

fn walk_schema(
    node: &serde_json::Map<String, Value>,
    path: &[String],
    reachable: bool,
    where_path: &str,
    rules: &mut Vec<ParamHeader>,
    seen: &mut Vec<String>,
) -> Result<(), String> {
    if let Some(rule) = node.get("x-mcp-header") {
        if !reachable || path.is_empty() {
            return Err(format!(
                "{where_path}: x-mcp-header cannot be on the root or an unreachable keyword"
            ));
        }
        let Some(raw) = rule.as_str() else {
            return Err(format!("{where_path}: x-mcp-header must be a string"));
        };
        if raw.is_empty() || !raw.chars().all(token_char) {
            return Err(format!(
                "{where_path}: x-mcp-header {raw:?} is not a non-empty token"
            ));
        }
        let ty = node.get("type").and_then(Value::as_str);
        if !matches!(ty, Some("string" | "integer" | "boolean")) {
            return Err(format!(
                "{where_path}: x-mcp-header needs type string, integer or boolean"
            ));
        }
        let name = format!("Mcp-Param-{raw}");
        if seen
            .iter()
            .any(|existing| existing.eq_ignore_ascii_case(&name))
        {
            return Err(format!(
                "{where_path}: x-mcp-header {raw:?} repeats another rule's name"
            ));
        }
        seen.push(name.clone());
        rules.push(ParamHeader {
            path: path.to_vec(),
            name,
        });
    }
    if let Some(properties) = node.get("properties").and_then(Value::as_object) {
        for (name, child) in properties {
            if let Some(child) = child.as_object() {
                let mut next = path.to_vec();
                next.push(name.clone());
                let child_path = format!("{where_path}.{name}");
                walk_schema(child, &next, reachable, &child_path, rules, seen)?;
            }
        }
    }
    let keywords = [
        "items",
        "prefixItems",
        "contains",
        "additionalProperties",
        "unevaluatedProperties",
        "unevaluatedItems",
        "propertyNames",
        "oneOf",
        "anyOf",
        "allOf",
        "not",
        "if",
        "then",
        "else",
    ];
    for keyword in keywords {
        if let Some(value) = node.get(keyword) {
            walk_unreachable(value, path, keyword, where_path, rules, seen)?;
        }
    }
    for keyword in [
        "patternProperties",
        "dependentSchemas",
        "$defs",
        "definitions",
    ] {
        if let Some(map) = node.get(keyword).and_then(Value::as_object) {
            for (key, value) in map {
                walk_unreachable(
                    value,
                    path,
                    &format!("{keyword}.{key}"),
                    where_path,
                    rules,
                    seen,
                )?;
            }
        }
    }
    Ok(())
}

fn walk_unreachable(
    value: &Value,
    path: &[String],
    location: &str,
    where_path: &str,
    rules: &mut Vec<ParamHeader>,
    seen: &mut Vec<String>,
) -> Result<(), String> {
    let child_path = format!("{where_path} (under {location})");
    match value {
        Value::Object(object) => walk_schema(object, path, false, &child_path, rules, seen),
        Value::Array(items) => {
            for item in items {
                if let Some(object) = item.as_object() {
                    walk_schema(object, path, false, &child_path, rules, seen)?;
                }
            }
            Ok(())
        }
        _ => Ok(()),
    }
}

/// Read the argument values that the rules repeat into headers.
pub(crate) fn param_values(rules: &[ParamHeader], arguments: &Value) -> Vec<(String, String)> {
    let mut values = Vec::new();
    for rule in rules {
        let mut node = arguments;
        let mut found = true;
        for segment in &rule.path {
            match node.get(segment) {
                Some(next) => node = next,
                None => {
                    found = false;
                    break;
                }
            }
        }
        if !found {
            continue;
        }
        let text = match node {
            Value::String(text) => Some(text.clone()),
            Value::Number(number) => Some(number.to_string()),
            Value::Bool(flag) => Some(flag.to_string()),
            _ => None,
        };
        if let Some(text) = text {
            values.push((rule.name.clone(), header_value(&text)));
        }
    }
    values
}

/// Trim a version/method list for the user-facing sentence: at most five
/// entries of at most 32 characters.
fn shown_list(items: &[String]) -> String {
    items
        .iter()
        .take(5)
        .map(|item| item.chars().take(32).collect::<String>())
        .collect::<Vec<_>>()
        .join(", ")
}

fn unsupported_sentence(versions: &[String]) -> String {
    format!(
        "MCP server speaks {}; this LCA speaks {MODERN_VERSION}, and 2025-11-25 and older",
        shown_list(versions)
    )
}

/// Read the `server/discover` result.
pub(crate) fn opened(discovered: &Value) -> Result<Opened, String> {
    let Some(versions) = discovered
        .get("supportedVersions")
        .and_then(Value::as_array)
    else {
        return Err("MCP server answered server/discover without its versions".to_string());
    };
    let versions: Vec<String> = versions
        .iter()
        .filter_map(Value::as_str)
        .map(str::to_string)
        .collect();
    if !versions.iter().any(|version| version == MODERN_VERSION) {
        return Err(unsupported_sentence(&versions));
    }
    let resources = discovered
        .get("capabilities")
        .and_then(|capabilities| capabilities.get("resources"))
        .is_some();
    Ok(Opened {
        version: MODERN_VERSION.to_string(),
        resources,
    })
}

/// The digest of one modern result: finished, repeat, or an explicit error.
pub(crate) enum Step {
    Done(Value),
    /// The server asked for the same call again, with this `requestState`.
    Repeat(Option<Value>),
}

/// Read `resultType` and `inputRequests` from one modern result.
pub(crate) fn next_step(result: Value) -> Result<Step, String> {
    match result.get("resultType").and_then(Value::as_str) {
        None | Some("complete") => Ok(Step::Done(result)),
        Some("input_required") => {
            let requests = result.get("inputRequests");
            let empty = match requests {
                None | Some(Value::Null) => true,
                Some(Value::Array(items)) => items.is_empty(),
                Some(Value::Object(map)) => map.is_empty(),
                Some(_) => false,
            };
            if empty {
                let state = result.get("requestState").cloned().filter(|v| !v.is_null());
                return Ok(Step::Repeat(state));
            }
            let mut methods = Vec::new();
            match requests {
                Some(Value::Array(items)) => {
                    for item in items {
                        if let Some(method) = item.get("method").and_then(Value::as_str) {
                            methods.push(method.to_string());
                        }
                    }
                }
                Some(Value::Object(map)) => {
                    for item in map.values() {
                        if let Some(method) = item.get("method").and_then(Value::as_str) {
                            methods.push(method.to_string());
                        }
                    }
                }
                _ => {}
            }
            methods.sort();
            methods.dedup();
            if methods.is_empty() {
                methods.push("unknown".to_string());
            }
            Err(format!(
                "MCP server asked for input that LCA cannot give: {}",
                shown_list(&methods)
            ))
        }
        Some(other) => Err(format!(
            "MCP server answered with the unknown result type {other:?}"
        )),
    }
}

/// The three modern JSON-RPC error conditions.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ModernError {
    HeaderMismatch,
    MissingCapability(Vec<String>),
    Unsupported(Vec<String>),
}

/// Recognise a modern error inside either transport's fixed error text.
pub(crate) fn modern_error(text: &str) -> Option<ModernError> {
    let start = text.find('{')?;
    let parsed: Value = serde_json::from_str(&text[start..]).ok()?;
    let error = parsed.get("error").unwrap_or(&parsed);
    let code = error.get("code").and_then(Value::as_i64)?;
    match code {
        -32020 => Some(ModernError::HeaderMismatch),
        -32021 => {
            let keys = error
                .get("data")
                .and_then(|data| data.get("requiredCapabilities"))
                .and_then(Value::as_object)
                .map(|map| map.keys().cloned().collect())
                .unwrap_or_default();
            Some(ModernError::MissingCapability(keys))
        }
        -32022 => {
            let supported = error
                .get("data")
                .and_then(|data| data.get("supported"))
                .and_then(Value::as_array)
                .map(|items| {
                    items
                        .iter()
                        .filter_map(Value::as_str)
                        .map(str::to_string)
                        .collect()
                })
                .unwrap_or_default();
            Some(ModernError::Unsupported(supported))
        }
        _ => None,
    }
}

/// Whether a text is an `initialize` refusal that should lead to discovery.
pub(crate) fn refused(text: &str) -> bool {
    [
        "MCP server errored: ",
        "MCP server answered 400: ",
        "MCP server answered 404: ",
        "MCP server answered 405: ",
    ]
    .iter()
    .any(|prefix| text.starts_with(prefix))
}

/// Which error to show when both the handshake and discovery failed.
pub(crate) fn pick_error(refusal: String, second: String) -> String {
    if modern_error(&second).is_some()
        || modern_error(&refusal).is_some()
        || second.contains(crate::remote::NEEDS_AUTH_MARKER)
    {
        explain(second)
    } else {
        refusal
    }
}

/// Turn a modern error text into the sentence the user sees.
pub(crate) fn explain(text: String) -> String {
    match modern_error(&text) {
        Some(ModernError::HeaderMismatch) => text,
        Some(ModernError::MissingCapability(caps)) => format!(
            "MCP server needs a client feature that LCA does not have: {}",
            shown_list(&caps)
        ),
        Some(ModernError::Unsupported(versions)) => unsupported_sentence(&versions),
        None => text,
    }
}

/// Whether a 400/404/405 answer means the server's era changed under us.
pub(crate) fn era_lost(era: Era, status: u16, body: &[u8]) -> bool {
    if !matches!(status, 400 | 404 | 405) {
        return false;
    }
    let code = serde_json::from_slice::<Value>(body)
        .ok()
        .and_then(|value| {
            value
                .get("error")
                .and_then(|error| error.get("code"))
                .and_then(Value::as_i64)
        });
    let modern_new = matches!(code, Some(-32020 | -32021 | -32022));
    match era {
        Era::Legacy => modern_new,
        Era::Modern => match code {
            None => true,
            Some(code) => !modern_new && code != -32700 && !(-32603..=-32600).contains(&code),
        },
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
    use super::*;

    // Verifies: gh #767 - the specification's five value-encoding examples.
    #[test]
    fn header_values_follow_the_specifications_table() {
        assert_eq!(header_value("São Paulo"), "=?base64?U8OjbyBQYXVsbw==?=");
        assert_eq!(header_value("plain"), "plain");
        assert_eq!(header_value("with space"), "with space");
        assert_eq!(header_value(" leading"), "=?base64?IGxlYWRpbmc=?=");
        assert_eq!(
            header_value("=?base64?abc?="),
            "=?base64?PT9iYXNlNjQ/YWJjPz0=?="
        );
    }

    // Verifies: gh #767 - unusable rules name the path and the fault.
    #[test]
    fn an_unusable_header_rule_is_named() {
        let root = json!({"type": "object", "x-mcp-header": "Bad"});
        let err = param_headers(&root).expect_err("root rule refused");
        assert!(err.starts_with("root:"), "{err}");

        let under_items = json!({
            "type": "object",
            "properties": {"items": {"type": "array", "items": {"x-mcp-header": "Bad", "type": "string"}}}
        });
        let err = param_headers(&under_items).expect_err("unreachable rule refused");
        assert!(err.contains("items"), "{err}");

        let wrong_type = json!({
            "type": "object",
            "properties": {"count": {"x-mcp-header": "Count", "type": "number"}}
        });
        let err = param_headers(&wrong_type).expect_err("type refused");
        assert!(err.contains("count"), "{err}");

        let bad_name = json!({
            "type": "object",
            "properties": {"region": {"x-mcp-header": "Bad Name", "type": "string"}}
        });
        let err = param_headers(&bad_name).expect_err("token refused");
        assert!(err.contains("region"), "{err}");

        let repeated = json!({
            "type": "object",
            "properties": {
                "a": {"x-mcp-header": "Region", "type": "string"},
                "b": {"x-mcp-header": "region", "type": "string"}
            }
        });
        let err = param_headers(&repeated).expect_err("repeat refused");
        assert!(err.contains("repeat"), "{err}");
    }

    // Verifies: gh #767 - only the initialize refusals lead to discovery.
    #[test]
    fn only_a_refusal_leads_to_discovery() {
        for yes in [
            "MCP server errored: {\"error\":{}}",
            "MCP server answered 400: {\"error\":{}}",
            "MCP server answered 404: not found",
            "MCP server answered 405: nope",
        ] {
            assert!(refused(yes), "{yes}");
        }
        for no in [
            "MCP server answered 401: needs auth",
            "MCP server answered 503: busy",
            "MCP server answered 429: slow down",
            "MCP tools/call timed out after 5s",
            "request failed: permission denied",
        ] {
            assert!(!refused(no), "{no}");
        }
    }

    // Verifies: gh #767 - a broken old server keeps its own error when the
    // second attempt adds nothing modern.
    #[test]
    fn a_broken_old_server_keeps_its_own_error() {
        let refusal = "MCP server errored: {\"error\":{\"code\":-32601,\"message\":\"nope\"}}";
        let second = "MCP server answered 405: Method Not Allowed";
        assert_eq!(pick_error(refusal.to_string(), second.to_string()), refusal);
    }

    // Verifies: gh #767 - `_meta`, request headers, discovery, steps and errors.
    #[test]
    fn modern_wire_shapes_hold() {
        let params = with_meta(json!({"name": "tool", "uri": "file:///x"}));
        assert_eq!(
            params["_meta"]["io.modelcontextprotocol/protocolVersion"],
            MODERN_VERSION
        );
        assert_eq!(
            params["_meta"]["io.modelcontextprotocol/clientInfo"]["name"],
            "lca"
        );
        let headers = request_headers("tools/call", &json!({"name": "echo"}));
        assert!(headers.contains(&("Mcp-Name".to_string(), "echo".to_string())));
        let rules = param_headers(&json!({
            "type": "object",
            "properties": {
                "region": {"type": "string", "x-mcp-header": "Region"}
            }
        }))
        .expect("valid rule");
        let values = param_values(&rules, &json!({"region": "São Paulo"}));
        assert_eq!(
            values,
            vec![(
                "Mcp-Param-Region".to_string(),
                "=?base64?U8OjbyBQYXVsbw==?=".to_string()
            )]
        );
        let opened_value = opened(&json!({
            "supportedVersions": [MODERN_VERSION],
            "capabilities": {"resources": {}}
        }))
        .expect("modern server");
        assert_eq!(opened_value.version, MODERN_VERSION);
        assert!(opened_value.resources);
        assert!(opened_value_errors());
        assert!(matches!(
            next_step(json!({"resultType": "complete"})).unwrap(),
            Step::Done(_)
        ));
        match next_step(json!({"resultType": "input_required", "requestState": "s1"})).unwrap() {
            Step::Repeat(Some(state)) => assert_eq!(state, json!("s1")),
            _ => panic!("expected repeat with state"),
        }
        let err = next_step(json!({
            "resultType": "input_required",
            "inputRequests": [{"method": "elicitation/create"}, {"method": "roots/list"}, {"method": "elicitation/create"}]
        }))
        .err()
        .expect("input refused");
        assert_eq!(
            err,
            "MCP server asked for input that LCA cannot give: elicitation/create, roots/list"
        );
        let err = next_step(json!({"resultType": "task"}))
            .err()
            .expect("unknown type");
        assert_eq!(
            err,
            "MCP server answered with the unknown result type \"task\""
        );
        assert_eq!(
            explain("MCP server errored: {\"error\":{\"code\":-32021,\"data\":{\"requiredCapabilities\":{\"elicitation\":{}}}}}".to_string()),
            "MCP server needs a client feature that LCA does not have: elicitation"
        );
        assert_eq!(
            explain("MCP server answered 400: {\"error\":{\"code\":-32022,\"data\":{\"supported\":[\"2027-01-01\"]}}}".to_string()),
            "MCP server speaks 2027-01-01; this LCA speaks 2026-07-28, and 2025-11-25 and older"
        );
        assert!(era_lost(Era::Legacy, 400, br#"{"error":{"code":-32022}}"#));
        assert!(!era_lost(Era::Legacy, 400, br#"{"error":{"code":-32601}}"#));
        assert!(!era_lost(Era::Modern, 400, br#"{"error":{"code":-32022}}"#));
        assert!(era_lost(Era::Modern, 400, b"plain text"));
        assert!(!era_lost(Era::Modern, 404, br#"{"error":{"code":-32603}}"#));
        assert!(era_lost(Era::Modern, 404, br#"{"error":{"code":-32000}}"#));
        assert!(!era_lost(Era::Modern, 400, br#"{"error":{"code":-32021}}"#));
    }

    fn opened_value_errors() -> bool {
        opened(&json!({"supportedVersions": ["2027-01-01"]})).is_err()
            && opened(&json!({})).err().as_deref()
                == Some("MCP server answered server/discover without its versions")
    }
}
