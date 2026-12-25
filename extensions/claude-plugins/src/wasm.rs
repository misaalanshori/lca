//! The `wasm32-wasip2` delivery: the command world's two exports over the
//! host's `ui-dialogs`, `fs` and `net` capability imports.

wit_bindgen::generate!({
    path: "../../wit",
    world: "command",
    export_macro_name: "export_claude_plugins_command",
    with: {
        "lca:host/ui-dialogs@0.7.0": generate,
        "lca:host/session-turns@0.7.0": generate,
        "lca:host/types@0.7.0": generate,
        "lca:host/completion@0.7.0": generate,
        "lca:host/fs@0.7.0": generate,
        "lca:host/state@0.7.0": generate,
        "lca:host/session-control@0.7.0": generate,
        "lca:host/net@0.7.0": generate,
        // Gh #168 slice 3: the command world's additive credentials import.
        "lca:host/credentials@0.7.0": generate,
        "lca:host/trust@0.7.0": generate,
        "lca:host/log@0.7.0": generate,
    },
});

use exports::lca::ext::command_spec::{Completion, Guest as SpecGuest, Spec};
use exports::lca::ext::invoke::{Effect, Guest as InvokeGuest};
use lca::ext::types::ExtraPair;
use lca::host::{fs, net, ui_dialogs};

use crate::{Dialogs, FetchResponse, Fetcher, FileStore};

fn fs_error(err: fs::Error) -> String {
    match err {
        fs::Error::Permission(detail) => format!("permission denied: {detail}"),
        fs::Error::NotGranted(detail) => format!("not granted: {detail}"),
        fs::Error::NotFound(detail) => format!("not found: {detail}"),
        fs::Error::Io(detail) => format!("i/o error: {detail}"),
        fs::Error::Invalid(detail) => format!("invalid argument: {detail}"),
    }
}

fn net_error(err: net::Error) -> String {
    match err {
        net::Error::Permission(detail) => format!("permission denied: {detail}"),
        net::Error::NotGranted(detail) => format!("not granted: {detail}"),
        net::Error::Dns(detail) => format!("dns error: {detail}"),
        net::Error::Tls(detail) => format!("tls error: {detail}"),
        net::Error::Io(detail) => format!("i/o error: {detail}"),
        net::Error::Invalid(detail) => format!("invalid request: {detail}"),
    }
}

struct WasmFs;

impl FileStore for WasmFs {
    fn read(&mut self, scope: &str, path: &str) -> Result<Option<Vec<u8>>, String> {
        match fs::read(scope, path) {
            Ok(bytes) => Ok(Some(bytes)),
            Err(fs::Error::NotFound(_)) => Ok(None),
            Err(err) => Err(fs_error(err)),
        }
    }

    fn write(&mut self, scope: &str, path: &str, bytes: &[u8]) -> Result<(), String> {
        fs::write(scope, path, bytes).map_err(fs_error)
    }

    fn delete(&mut self, scope: &str, path: &str) -> Result<(), String> {
        match fs::delete(scope, path) {
            Ok(()) | Err(fs::Error::NotFound(_)) => Ok(()),
            Err(err) => Err(fs_error(err)),
        }
    }
}

struct WasmNet;

impl Fetcher for WasmNet {
    fn get(&mut self, url: &str, headers: &[(String, String)]) -> Result<FetchResponse, String> {
        let handle = net::request("GET", url, headers, None)
            .map_err(|err| format!("{url}: {}", net_error(err)))?;
        let outcome = (|| {
            let status =
                net::response_status(handle).map_err(|err| format!("{url}: {}", net_error(err)))?;
            let headers = net::response_headers(handle)
                .map_err(|err| format!("{url}: {}", net_error(err)))?;
            let mut body = Vec::new();
            loop {
                let remaining = crate::MAX_FETCH_BYTES.saturating_sub(body.len());
                let max = if remaining == 0 {
                    1
                } else {
                    remaining.min(64 * 1024)
                } as u64;
                match net::read_body(handle, max)
                    .map_err(|err| format!("{url}: {}", net_error(err)))?
                {
                    Some(chunk) => {
                        if chunk.is_empty() {
                            break;
                        }
                        body.extend_from_slice(&chunk);
                        if body.len() > crate::MAX_FETCH_BYTES {
                            return Err(format!(
                                "the response from {url} exceeds the {}-byte fetch cap",
                                crate::MAX_FETCH_BYTES
                            ));
                        }
                    }
                    None => break,
                }
            }
            Ok(FetchResponse {
                status,
                headers,
                body,
            })
        })();
        let _ = net::close_response(handle);
        outcome
    }
}

struct WasmDialogs;

impl Dialogs for WasmDialogs {
    fn confirm(&mut self, title: &str, message: &str) -> bool {
        ui_dialogs::confirm(title, message).unwrap_or(false)
    }
}

/// The command world's exports.
struct ClaudePluginsCommand;

impl SpecGuest for ClaudePluginsCommand {
    fn get_spec() -> Spec {
        Spec {
            name: crate::COMMAND_NAME.to_string(),
            hint: crate::COMMAND_HINT.to_string(),
            completion: Completion::Candidates(
                crate::COMMAND_CANDIDATES
                    .iter()
                    .map(|value| (*value).to_string())
                    .collect(),
            ),
            extras: vec![ExtraPair {
                key: "dialogs".to_string(),
                value: "true".to_string(),
            }],
        }
    }
}

impl InvokeGuest for ClaudePluginsCommand {
    fn run(argument: String) -> Vec<Effect> {
        let mut fs = WasmFs;
        let mut net = WasmNet;
        let mut dialogs = WasmDialogs;
        let message = crate::run(&mut fs, &mut net, &mut dialogs, &argument);
        vec![Effect::ShowWidget(message)]
    }
}

export_claude_plugins_command!(ClaudePluginsCommand);
