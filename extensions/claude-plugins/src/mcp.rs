//! Merge/remove MCP server entries in `.lca/mcp.json` while preserving every
//! existing entry and unrelated key byte-for-byte.
//!
//! The file belongs to the user and may carry hand formatting, unknown keys,
//! and other servers. Installing or removing one claude-plugins server splices
//! only its own member text into the existing JSON document; the rest of the
//! bytes are never re-serialized.

use std::collections::BTreeSet;

use serde_json::Value;

fn parse_existing(text: &str) -> Result<Value, String> {
    let value: Value = serde_json::from_str(text)
        .map_err(|err| format!("existing `.lca/mcp.json` is not valid JSON: {err}"))?;
    let object = value
        .as_object()
        .ok_or_else(|| "existing `.lca/mcp.json` must be a JSON object".to_string())?;
    if let Some(servers) = object.get("mcpServers")
        && !servers.is_object()
    {
        return Err("existing `.lca/mcp.json` has a non-object `mcpServers`".to_string());
    }
    Ok(value)
}

/// The server names already configured in `.lca/mcp.json`.
pub fn server_names(existing: Option<&str>) -> Result<BTreeSet<String>, String> {
    let Some(text) = existing else {
        return Ok(BTreeSet::new());
    };
    let value = parse_existing(text)?;
    let mut names = BTreeSet::new();
    if let Some(servers) = value.get("mcpServers").and_then(Value::as_object) {
        names.extend(servers.keys().cloned());
    }
    Ok(names)
}

/// Insert server entries into an existing (or new) `.lca/mcp.json` text.
///
/// Returns the new text; every byte outside the inserted members is unchanged.
pub fn merge(existing: Option<&str>, additions: &[(String, Value)]) -> Result<String, String> {
    if additions.is_empty() {
        return Ok(existing
            .unwrap_or("{\n  \"mcpServers\": {}\n}\n")
            .to_string());
    }
    let Some(text) = existing.filter(|text| !text.trim().is_empty()) else {
        let servers: serde_json::Map<String, Value> = additions
            .iter()
            .map(|(name, value)| (name.clone(), value.clone()))
            .collect();
        let mut root = serde_json::Map::new();
        root.insert("mcpServers".to_string(), Value::Object(servers));
        let mut out = to_string_with_indent(&Value::Object(root), "  ")?;
        out.push('\n');
        return Ok(out);
    };
    let _ = parse_existing(text)?;
    let bytes = text.as_bytes();
    let top = skip_ws(bytes, 0);
    if bytes.get(top) != Some(&b'{') {
        return Err("existing `.lca/mcp.json` must start with a JSON object".to_string());
    }
    let (members, _close) = parse_object(bytes, top)?;
    if let Some(servers) = members.iter().find(|member| member.key == "mcpServers") {
        let value_start = skip_ws(bytes, servers.value_start);
        if bytes.get(value_start) != Some(&b'{') {
            return Err("existing `.lca/mcp.json` has a non-object `mcpServers`".to_string());
        }
        let base_indent = line_indent(text, servers.key_start);
        let merged = insert_members(text, value_start, additions, &base_indent)?;
        let _ = parse_existing(&merged)?;
        return Ok(merged);
    }
    let servers: serde_json::Map<String, Value> = additions
        .iter()
        .map(|(name, value)| (name.clone(), value.clone()))
        .collect();
    let base_indent = line_indent(text, top);
    let merged = insert_members(
        text,
        top,
        &[("mcpServers".to_string(), Value::Object(servers))],
        &base_indent,
    )?;
    let _ = parse_existing(&merged)?;
    Ok(merged)
}

/// Remove the named server entries from `.lca/mcp.json`, preserving every
/// other byte. Returns `None` when there is no file; `Some(original)` when the
/// file holds none of the names.
pub fn remove(existing: Option<&str>, names: &BTreeSet<String>) -> Result<Option<String>, String> {
    let Some(original) = existing else {
        return Ok(None);
    };
    if names.is_empty() {
        return Ok(Some(original.to_string()));
    }
    let _ = parse_existing(original)?;
    let bytes = original.as_bytes();
    let top = skip_ws(bytes, 0);
    if bytes.get(top) != Some(&b'{') {
        return Err("existing `.lca/mcp.json` must start with a JSON object".to_string());
    }
    let (members, _) = parse_object(bytes, top)?;
    let Some(servers) = members.iter().find(|member| member.key == "mcpServers") else {
        return Ok(Some(original.to_string()));
    };
    let object_start = skip_ws(bytes, servers.value_start);
    if bytes.get(object_start) != Some(&b'{') {
        return Err("existing `.lca/mcp.json` has a non-object `mcpServers`".to_string());
    }
    let mut text = original.to_string();
    // Removing one member changes byte offsets, so re-parse after each edit.
    loop {
        let bytes = text.as_bytes();
        let (current, close_end) = parse_object(bytes, object_start)?;
        let Some(index) = current
            .iter()
            .position(|member| names.contains(&member.key))
        else {
            break;
        };
        let open = object_start;
        let next_text = if current.len() == 1 {
            format!("{}{}", &text[..=open], &text[close_end - 1..])
        } else if index == 0 {
            let start = current[0].key_start;
            let end = current[1].key_start;
            format!("{}{}", &text[..start], &text[end..])
        } else {
            let start = current[index - 1].value_end;
            let end = current[index].value_end;
            format!("{}{}", &text[..start], &text[end..])
        };
        let _ = parse_existing(&next_text)?;
        text = next_text;
    }
    Ok(Some(text))
}

fn to_string_with_indent(value: &Value, indent: &str) -> Result<String, String> {
    let mut buffer = Vec::new();
    let formatter = serde_json::ser::PrettyFormatter::with_indent(indent.as_bytes());
    let mut serializer = serde_json::Serializer::with_formatter(&mut buffer, formatter);
    serde::Serialize::serialize(value, &mut serializer)
        .map_err(|err| format!("cannot encode JSON: {err}"))?;
    String::from_utf8(buffer).map_err(|err| format!("cannot encode JSON: {err}"))
}

fn indent_unit(text: &str) -> String {
    for line in text.lines() {
        let trimmed = line.trim_start();
        if trimmed.is_empty() || trimmed.len() == line.len() {
            continue;
        }
        let indent = &line[..line.len() - trimmed.len()];
        return if indent.contains('\t') {
            "\t".to_string()
        } else {
            indent.to_string()
        };
    }
    "  ".to_string()
}

fn line_indent(text: &str, pos: usize) -> String {
    let pos = pos.min(text.len());
    let line_start = text[..pos].rfind('\n').map_or(0, |index| index + 1);
    let before = &text[line_start..pos];
    if before.chars().all(|c| c == ' ' || c == '\t') {
        before.to_string()
    } else {
        String::new()
    }
}

#[derive(Debug, Clone)]
struct Member {
    key: String,
    /// Byte offset of the opening quote of the key.
    key_start: usize,
    /// Byte offset of the value's first byte.
    value_start: usize,
    /// Byte offset one past the value's last byte.
    value_end: usize,
}

fn skip_ws(bytes: &[u8], mut index: usize) -> usize {
    while index < bytes.len() && matches!(bytes[index], b' ' | b'\t' | b'\n' | b'\r') {
        index += 1;
    }
    index
}

fn skip_string(bytes: &[u8], index: usize) -> Result<usize, String> {
    if bytes.get(index) != Some(&b'"') {
        return Err("expected a JSON string".to_string());
    }
    let mut i = index + 1;
    while i < bytes.len() {
        match bytes[i] {
            b'\\' => i += 2,
            b'"' => return Ok(i + 1),
            _ => i += 1,
        }
    }
    Err("unterminated JSON string".to_string())
}

fn skip_value(bytes: &[u8], index: usize) -> Result<usize, String> {
    let i = skip_ws(bytes, index);
    match bytes.get(i) {
        Some(b'"') => skip_string(bytes, i),
        Some(b'{') => Ok(parse_object(bytes, i)?.1),
        Some(b'[') => {
            let mut j = skip_ws(bytes, i + 1);
            if bytes.get(j) == Some(&b']') {
                return Ok(j + 1);
            }
            loop {
                j = skip_value(bytes, j)?;
                j = skip_ws(bytes, j);
                match bytes.get(j) {
                    Some(b',') => j = skip_ws(bytes, j + 1),
                    Some(b']') => return Ok(j + 1),
                    _ => return Err("invalid array in JSON text".to_string()),
                }
            }
        }
        Some(_) => {
            let mut j = i;
            while j < bytes.len()
                && !matches!(bytes[j], b',' | b'}' | b']' | b' ' | b'\t' | b'\n' | b'\r')
            {
                j += 1;
            }
            if j == i {
                Err("unexpected JSON value".to_string())
            } else {
                Ok(j)
            }
        }
        None => Err("unexpected end of JSON text".to_string()),
    }
}

fn parse_object(bytes: &[u8], start: usize) -> Result<(Vec<Member>, usize), String> {
    let open = skip_ws(bytes, start);
    if bytes.get(open) != Some(&b'{') {
        return Err("expected a JSON object".to_string());
    }
    let mut members = Vec::new();
    let mut i = skip_ws(bytes, open + 1);
    if bytes.get(i) == Some(&b'}') {
        return Ok((members, i + 1));
    }
    loop {
        i = skip_ws(bytes, i);
        let key_start = i;
        let key_end = skip_string(bytes, key_start)?;
        let key: String = serde_json::from_slice(&bytes[key_start..key_end])
            .map_err(|err| format!("invalid JSON object key: {err}"))?;
        i = skip_ws(bytes, key_end);
        if bytes.get(i) != Some(&b':') {
            return Err("expected `:` in JSON object".to_string());
        }
        i = skip_ws(bytes, i + 1);
        let value_start = i;
        let value_end = skip_value(bytes, i)?;
        members.push(Member {
            key,
            key_start,
            value_start,
            value_end,
        });
        i = skip_ws(bytes, value_end);
        match bytes.get(i) {
            Some(b',') => i += 1,
            Some(b'}') => return Ok((members, i + 1)),
            _ => return Err("invalid JSON object".to_string()),
        }
    }
}

fn insert_members(
    text: &str,
    object_start: usize,
    entries: &[(String, Value)],
    base_indent: &str,
) -> Result<String, String> {
    let bytes = text.as_bytes();
    let open = skip_ws(bytes, object_start);
    let (members, close_end) = parse_object(bytes, open)?;
    let pretty = text.contains('\n');
    let unit = indent_unit(text);
    let member_indent = if pretty {
        if let Some(first) = members.first() {
            let indent = line_indent(text, first.key_start);
            if indent.is_empty() {
                format!("{base_indent}{unit}")
            } else {
                indent
            }
        } else {
            format!("{base_indent}{unit}")
        }
    } else {
        String::new()
    };
    let mut rendered = Vec::new();
    for (key, value) in entries {
        let key_json = serde_json::to_string(key)
            .map_err(|err| format!("cannot encode MCP server name: {err}"))?;
        if pretty {
            let raw = to_string_with_indent(value, &unit)?;
            let indented = raw.replace('\n', &format!("\n{member_indent}"));
            rendered.push(format!("{member_indent}{key_json}: {indented}"));
        } else {
            let raw = serde_json::to_string(value)
                .map_err(|err| format!("cannot encode MCP server entry: {err}"))?;
            rendered.push(format!("{key_json}:{raw}"));
        }
    }
    let joined = rendered.join(if pretty { ",\n" } else { "," });
    if members.is_empty() {
        let inner = if pretty {
            format!("\n{joined}\n{base_indent}")
        } else {
            joined
        };
        let mut out = String::with_capacity(text.len() + inner.len());
        out.push_str(&text[..=open]);
        out.push_str(&inner);
        out.push_str(&text[close_end - 1..]);
        return Ok(out);
    }
    let inner_start = open + 1;
    let inner_end = close_end - 1;
    let last = bytes[inner_start..inner_end]
        .iter()
        .rposition(|byte| !matches!(byte, b' ' | b'\t' | b'\n' | b'\r'))
        .map_or(inner_start, |offset| inner_start + offset + 1);
    let sep = if pretty { ",\n" } else { "," };
    let mut out = String::with_capacity(text.len() + joined.len() + sep.len());
    out.push_str(&text[..last]);
    out.push_str(sep);
    out.push_str(&joined);
    out.push_str(&text[last..]);
    Ok(out)
}
