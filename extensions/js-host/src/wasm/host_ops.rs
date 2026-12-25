//! Shared host-import wrappers for the P3 dynamic `.js` loader: component-level
//! imports reached through the tool world's generated bindings, so the
//! tool-catalog, command and hooks worlds share one implementation.

fn fs_error(err: super::lca::host::fs::Error) -> String {
    match err {
        super::lca::host::fs::Error::Permission(detail) => format!("permission denied: {detail}"),
        super::lca::host::fs::Error::NotGranted(detail) => format!("not granted: {detail}"),
        super::lca::host::fs::Error::NotFound(detail) => format!("not found: {detail}"),
        super::lca::host::fs::Error::Io(detail) => format!("i/o error: {detail}"),
        super::lca::host::fs::Error::Invalid(detail) => format!("invalid argument: {detail}"),
    }
}

fn net_error(err: super::lca::host::net::Error) -> String {
    match err {
        super::lca::host::net::Error::Permission(detail) => format!("permission denied: {detail}"),
        super::lca::host::net::Error::NotGranted(detail) => format!("not granted: {detail}"),
        super::lca::host::net::Error::Dns(detail) => format!("dns error: {detail}"),
        super::lca::host::net::Error::Tls(detail) => format!("tls error: {detail}"),
        super::lca::host::net::Error::Io(detail) => format!("i/o error: {detail}"),
        super::lca::host::net::Error::Invalid(detail) => format!("invalid request: {detail}"),
    }
}

pub(crate) fn host_project_trusted() -> bool {
    super::lca::host::trust::project_trusted()
}

pub(crate) fn host_notify_once(key: &str, message: &str) {
    super::lca::host::trust::notify_once(key, message);
}

pub(crate) fn host_log(level: &str, message: &str) {
    match level {
        "error" => super::lca::host::log::error(message),
        "warn" => super::lca::host::log::warn(message),
        "debug" => super::lca::host::log::debug(message),
        "trace" => super::lca::host::log::trace(message),
        _ => super::lca::host::log::info(message),
    }
}

pub(crate) fn host_fs_read(scope: &str, path: &str) -> Result<Option<Vec<u8>>, String> {
    match super::lca::host::fs::read(scope, path) {
        Ok(bytes) => Ok(Some(bytes)),
        Err(super::lca::host::fs::Error::NotFound(_)) => Ok(None),
        Err(err) => Err(fs_error(err)),
    }
}

pub(crate) fn host_fs_write(scope: &str, path: &str, bytes: &[u8]) -> Result<(), String> {
    super::lca::host::fs::write(scope, path, bytes).map_err(fs_error)
}

pub(crate) fn host_fs_delete(scope: &str, path: &str) -> Result<(), String> {
    match super::lca::host::fs::delete(scope, path) {
        Ok(()) | Err(super::lca::host::fs::Error::NotFound(_)) => Ok(()),
        Err(err) => Err(fs_error(err)),
    }
}

pub(crate) fn host_fs_list(scope: &str, path: &str) -> Result<Vec<String>, String> {
    match super::lca::host::fs::list_entries(scope, path) {
        Ok(entries) => Ok(entries),
        Err(super::lca::host::fs::Error::NotFound(_)) => Ok(Vec::new()),
        Err(err) => Err(fs_error(err)),
    }
}

pub(crate) fn host_fs_stat(scope: &str, path: &str) -> Result<Option<(bool, u64)>, String> {
    match super::lca::host::fs::stat(scope, path) {
        Ok(info) => Ok(Some((info.is_dir, info.len))),
        Err(super::lca::host::fs::Error::NotFound(_)) => Ok(None),
        Err(err) => Err(fs_error(err)),
    }
}

pub(crate) fn host_ui_confirm(title: &str, message: &str) -> Result<bool, String> {
    super::lca::host::ui_dialogs::confirm(title, message)
}

pub(crate) fn host_ui_select(title: &str, options: &[String]) -> Result<Option<String>, String> {
    super::lca::host::ui_dialogs::select(title, options)
}

pub(crate) fn host_ui_input(
    label: &str,
    placeholder: Option<&str>,
) -> Result<Option<String>, String> {
    super::lca::host::ui_dialogs::input(label, placeholder)
}

pub(crate) fn host_ui_editor(title: &str, prefill: Option<&str>) -> Result<Option<String>, String> {
    super::lca::host::ui_dialogs::editor(title, prefill)
}

pub(crate) fn host_ui_notify(message: &str, level: &str) {
    super::lca::host::ui_dialogs::notify(message, level);
}

/// One bounded GET through the tool world's `net` import for JS `lca.net.get`.
pub(crate) fn host_net_get(
    url: &str,
    headers: &[(String, String)],
) -> Result<(u16, Vec<u8>), String> {
    const MAX_FETCH_BYTES: usize = 1_048_576;
    let handle = super::lca::host::net::request("GET", url, headers, None)
        .map_err(|err| format!("{url}: {}", net_error(err)))?;
    let outcome = (|| {
        let status = super::lca::host::net::response_status(handle)
            .map_err(|err| format!("{url}: {}", net_error(err)))?;
        let mut body = Vec::new();
        loop {
            let remaining = MAX_FETCH_BYTES.saturating_sub(body.len());
            let max = if remaining == 0 {
                1
            } else {
                remaining.min(64 * 1024)
            } as u64;
            match super::lca::host::net::read_body(handle, max)
                .map_err(|err| format!("{url}: {}", net_error(err)))?
            {
                Some(chunk) => {
                    if chunk.is_empty() {
                        break;
                    }
                    body.extend_from_slice(&chunk);
                    if body.len() > MAX_FETCH_BYTES {
                        return Err(format!(
                            "the response from {url} exceeds the {MAX_FETCH_BYTES}-byte fetch cap"
                        ));
                    }
                }
                None => break,
            }
        }
        Ok((status, body))
    })();
    let _ = super::lca::host::net::close_response(handle);
    outcome
}
