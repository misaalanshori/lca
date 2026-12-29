//! Resource rendering and staging helpers, split from `native/mod.rs` for
//! gate 11's file ceiling (gh #767).

/// One `list_mcp_resources` row (pi's shape, plus the server).
pub(crate) fn resource_row(server: &str, resource: &crate::McpResource) -> serde_json::Value {
    let mut row = serde_json::json!({
        "server": server,
        "uri": resource.uri,
        "name": resource.name,
    });
    if let Some(title) = &resource.title {
        row["title"] = title.clone().into();
    }
    if let Some(description) = &resource.description {
        row["description"] = description.clone().into();
    }
    if let Some(mime) = &resource.mime_type {
        row["mimeType"] = mime.clone().into();
    }
    row
}

/// Map read contents to one result: text stays text, images ride the image
/// lane, other bytes stage into the session's temp scope and the model
/// receives that path (pi's rule).
///
/// Gh #344: staging used to write `<system tmp>/lca-mcp-resources/
/// {server}-{counter}-{safe}` with a raw `std::fs::write`. That directory is
/// shared and world-writable, the counter restarts at 0 every process, and
/// `fs::write` follows symlinks - so a local attacker could pre-plant a link
/// at a predictable name and have the user's own process write through it.
/// It also bypassed the capability scopes entirely and never cleaned up.
///
/// Staging now goes through [`Capabilities::fs_write_new`] on the `temp`
/// scope: one private directory per session (`<data>/tmp/<session>`, removed
/// at exit by the session-temp guard), created with `create_new` so a
/// planted entry is an error rather than a target, owner-only `0600`.
pub(crate) fn read_result(
    caps: &lca_tools::Capabilities,
    call_id: &str,
    server: &str,
    contents: Vec<crate::ResourceContent>,
) -> Result<lca_protocol::ToolResult, String> {
    static COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let mut text = String::new();
    let mut images = Vec::new();
    for content in contents {
        match content {
            crate::ResourceContent::Text { text: part, .. } => text.push_str(&part),
            crate::ResourceContent::Blob {
                uri,
                mime_type,
                bytes,
            } => {
                let image = mime_type
                    .as_deref()
                    .is_some_and(|mime| mime.starts_with("image/"));
                if image {
                    images.push(lca_protocol::ImageContent {
                        media_type: mime_type.unwrap_or_else(|| "image/png".to_string()),
                        bytes,
                    });
                    continue;
                }
                let staged = stage_blob(caps, server, &uri, &bytes, &COUNTER)
                    .map_err(|err| format!("cannot stage the resource: {err}"))?;
                text.push_str(&staged.to_string_lossy());
            }
        }
    }
    let mut result = lca_protocol::ToolResult::ok(call_id.to_string(), text);
    result.images = images;
    Ok(result)
}

/// Write one binary resource into the session temp scope and return its
/// absolute path, for the model to read.
///
/// The scope resolves the relative name against `<data>/tmp/<session>`, so
/// the directory is per-session and private; the name only has to be unique
/// *within* it, which the counter plus the server name gives. The write is
/// `create_new`, and a collision retries with the next counter value rather
/// than clobbering whatever is there.
fn stage_blob(
    caps: &lca_tools::Capabilities,
    server: &str,
    uri: &str,
    bytes: &[u8],
    counter: &std::sync::atomic::AtomicU64,
) -> Result<std::path::PathBuf, String> {
    let leaf = uri.rsplit('/').next().unwrap_or("resource");
    let safe: String = leaf
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '.' || c == '_' || c == '-' {
                c
            } else {
                '_'
            }
        })
        .collect();
    let server_part: String = server
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
        .collect();
    // The scope check runs inside `fs_write_new`; a refusal is reported as
    // the staging failure (the denial is recorded by the capability layer).
    let mut last = String::new();
    for _ in 0..8 {
        let id = counter.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let name = format!("{server_part}-{id}-{safe}");
        match caps.fs_write_new("temp", &name, bytes) {
            Ok(()) => {
                // The path the model must read: the slot the scope resolved,
                // not the system temp dir.
                let base = caps.scope_root("temp").ok_or_else(|| {
                    "the temp scope is not available to this extension".to_string()
                })?;
                return Ok(base.join(&name));
            }
            Err(err) => {
                last = err.to_string();
                // A name collision (another server used this slot) retries;
                // any other refusal is final.
                if !last.contains("exists") {
                    break;
                }
            }
        }
    }
    Err(last)
}
